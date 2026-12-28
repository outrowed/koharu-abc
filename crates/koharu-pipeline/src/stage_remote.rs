//! Per-stage remote inference: a stage's endpoint, its wire validation, and
//! its calls. The wire shapes are the service contract the worker
//! implements: `POST /v1/detect`, `POST /v1/ocr`, and the OpenAI-compatible
//! `POST /v1/images/edits`, each multipart, each with the stage's bearer
//! token when one is stored.
//!
//! Secrets live under the upstream names `pipeline-detection`,
//! `pipeline-ocr`, and `pipeline-inpainting`, read through
//! `koharu_config::secrets`. The names this supersedes are the environment
//! variables `KOHARU_DETECTION_API_KEY`, `KOHARU_OCR_API_KEY`, and
//! `KOHARU_INPAINTING_API_KEY`; a processing server reading its secrets
//! from the environment finds these at `KOHARU_SECRET_PIPELINE_DETECTION`,
//! `KOHARU_SECRET_PIPELINE_OCR`, and `KOHARU_SECRET_PIPELINE_INPAINTING`.

use std::{io::Cursor, time::Duration};

use anyhow::{Context as _, anyhow, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{
    DynamicImage, ExtendedColorType, GrayImage, ImageEncoder as _, ImageFormat, ImageReader,
    Limits, Rgba, RgbaImage,
    codecs::png::{CompressionType, FilterType, PngEncoder},
};
use koharu_config::secrets::{ExposeSecret as _, SecretString};
use koharu_ml::koharu_layout_highres::{Detected, Mask};
use reqwest::{
    Client, Response,
    header::CONTENT_TYPE,
    multipart::{Form, Part},
    redirect::Policy,
};
use serde::{Deserialize, Serialize};
use url::Url;

/// The secret holding the detection service's token.
pub const DETECTION_SECRET: &str = "pipeline-detection";
/// The secret holding the OCR service's token.
pub const OCR_SECRET: &str = "pipeline-ocr";
/// The secret holding the inpainting service's token.
pub const INPAINTING_SECRET: &str = "pipeline-inpainting";

/// A page image is a few megabytes as PNG or JPEG, so 64 MiB is generous.
/// The bound is enforced while streaming, before any decoding, so a broken
/// or hostile endpoint cannot grow memory until the process dies.
const MAX_IMAGE_BYTES: u64 = 64 * 1024 * 1024;
/// Decoded image bounds. 8192x8192 already covers scanned spreads; the pixel
/// cap also stops a narrow-but-tall decompression bomb whose encoded form
/// stays small, and the allocation cap bounds the decoder's working set.
const MAX_IMAGE_WIDTH: u32 = 8192;
const MAX_IMAGE_HEIGHT: u32 = 8192;
const MAX_IMAGE_PIXELS: u64 = 64 * 1024 * 1024;
const MAX_IMAGE_DECODE_ALLOC: u64 = 512 * 1024 * 1024;
/// JSON bodies from the detection and OCR contracts. Masks cross as raw
/// bytes or base64; a whole page of detections stays far below this.
const MAX_JSON_BYTES: u64 = 64 * 1024 * 1024;
/// The edits envelope: a base64 image is its largest part.
const MAX_EDIT_JSON_BYTES: u64 = 96 * 1024 * 1024;
/// Detection count and per-mask pixel caps. A page has tens of regions; a
/// mask can cover at most one page, so its pixels share the image cap.
const MAX_DETECTIONS: usize = 4096;
const MAX_MASK_PIXELS: u64 = MAX_IMAGE_PIXELS;
/// Per-request total timeouts. Generative inpainting legitimately runs for
/// minutes on a diffusion backend; detection and OCR are single passes.
const INPAINT_TIMEOUT: Duration = Duration::from_secs(600);
const DETECT_TIMEOUT: Duration = Duration::from_secs(120);
const OCR_TIMEOUT: Duration = Duration::from_secs(120);

/// Where one stage's inference runs remotely. `base_url` follows the
/// whole-run `RemoteConfig`'s idiom, an address as a string that is
/// parsed at use; it may name the service root, its `/v1`, or the full
/// endpoint path. `model` overrides the model name sent, or the stage's
/// configured model when it is blank.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[derive(specta::Type)]
pub struct RemoteEndpointConfig {
    pub base_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

impl RemoteEndpointConfig {
    /// The endpoint as a URL, failing closed on an unparseable or invalid
    /// base: not http/https, embedded credentials, a query, or a fragment.
    pub fn url(&self, stage: &str) -> anyhow::Result<Url> {
        let url = Url::parse(&self.base_url)
            .with_context(|| format!("{stage} remote base URL isn't a URL: {}", self.base_url))?;
        self.validate(&url, stage)?;
        Ok(url)
    }

    fn validate(&self, url: &Url, stage: &str) -> anyhow::Result<()> {
        ensure!(
            matches!(url.scheme(), "http" | "https"),
            "{stage} remote base URL must use http or https"
        );
        ensure!(
            url.username().is_empty() && url.password().is_none(),
            "{stage} remote base URL must not contain embedded credentials"
        );
        ensure!(
            url.query().is_none(),
            "{stage} remote base URL must not contain query parameters"
        );
        ensure!(
            url.fragment().is_none(),
            "{stage} remote base URL must not contain a URL fragment"
        );
        if let Some(model) = &self.model {
            ensure!(!model.contains('\0'), "{stage} remote model contains NUL");
        }
        Ok(())
    }

    /// `model` when set and non-blank, else `fallback`.
    #[must_use]
    pub fn effective_model<'a>(&'a self, fallback: &'a str) -> &'a str {
        self.model
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(fallback)
    }
}

/// Builds an endpoint URL from a configured base and a versioned suffix
/// (`"v1/images/edits"`, `"v1/detect"`, or `"v1/ocr"`): a base already
/// ending in the suffix is used as-is, a base ending in `/v1` takes the
/// suffix without its prefix, and any other base takes the whole suffix.
#[must_use]
pub fn resolve_endpoint(base_url: &Url, suffix: &str) -> String {
    let base = base_url.as_str().trim_end_matches('/');
    let clean_suffix = suffix.trim_start_matches('/');
    let without_v1 = clean_suffix.strip_prefix("v1/").unwrap_or(clean_suffix);
    if base.ends_with(&format!("/{clean_suffix}")) || base.ends_with(&format!("/{without_v1}")) {
        return base.to_owned();
    }
    if base.ends_with("/v1") {
        return format!("{base}/{without_v1}");
    }
    format!("{base}/{clean_suffix}")
}

/// The client these calls share: a connect timeout, and redirects that
/// never downgrade https to http, which would send the same bearer token
/// over plaintext on the same host. Per-call total timeouts ride on each
/// request instead, so one client serves all three stages.
pub fn http_client() -> anyhow::Result<Client> {
    Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .redirect(Policy::custom(|attempt| {
            if is_downgrade(attempt.previous().last(), attempt.url()) {
                attempt.error("refusing https to http redirect downgrade")
            } else {
                Policy::default().redirect(attempt)
            }
        }))
        .build()
        .context("failed to build the remote stage client")
}

fn is_downgrade(previous: Option<&Url>, next: &Url) -> bool {
    previous.is_some_and(|previous| previous.scheme() == "https" && next.scheme() == "http")
}

/// A stage's stored token, when the endpoint asks for one.
async fn token(secret: &str) -> anyhow::Result<Option<SecretString>> {
    koharu_config::secrets::get(secret)
        .await
        .with_context(|| format!("couldn't read the {secret} secret"))
}

/// Reads a response body up to `cap` bytes, failing as soon as the cap
/// would be exceeded instead of buffering an unbounded body first.
async fn read_bounded(response: Response, cap: u64, label: &str) -> anyhow::Result<Vec<u8>> {
    if let Some(length) = response.content_length()
        && length > cap
    {
        bail!("{label} response is {length} bytes, over the {cap}-byte limit");
    }
    let mut response = response;
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if u64::try_from(body.len()).unwrap_or(u64::MAX) + chunk.len() as u64 > cap {
            bail!("{label} response exceeds the {cap}-byte limit");
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn decode_image_bounded(bytes: &[u8], label: &str) -> anyhow::Result<DynamicImage> {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_WIDTH);
    limits.max_image_height = Some(MAX_IMAGE_HEIGHT);
    limits.max_alloc = Some(MAX_IMAGE_DECODE_ALLOC);
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    reader.limits(limits);
    let image = reader.decode()?;
    ensure!(
        u64::from(image.width()) * u64::from(image.height()) <= MAX_IMAGE_PIXELS,
        "{label} image is {}x{} pixels, over the {MAX_IMAGE_PIXELS}-pixel limit",
        image.width(),
        image.height()
    );
    Ok(image)
}

/// Status check, then a bounded read and a bounded decode.
async fn image_from_response(response: Response, label: &str) -> anyhow::Result<DynamicImage> {
    let status = response.status();
    ensure!(status.is_success(), "{label} request failed: {status}");
    let bytes = read_bounded(response, MAX_IMAGE_BYTES, label).await?;
    decode_image_bounded(&bytes, label)
}

fn same_origin(left: &Url, right: &Url) -> bool {
    left.origin() == right.origin()
}

fn truncate_error(text: &str) -> String {
    text.chars().take(2048).collect()
}

/// A failure response's body, bounded, for the message that reports it.
async fn error_body(response: Response, label: &str) -> String {
    let bytes = read_bounded(response, MAX_JSON_BYTES, label)
        .await
        .unwrap_or_default();
    truncate_error(&String::from_utf8_lossy(&bytes))
}

#[derive(Debug)]
struct WireDetection {
    label: String,
    score: f32,
    bbox: [f32; 4],
    mask: Mask,
}

#[derive(Debug, Deserialize)]
struct WireDetectionsResponse {
    #[serde(default)]
    image_width: Option<u32>,
    #[serde(default)]
    image_height: Option<u32>,
    detections: Vec<WireDetectionJson>,
}

#[derive(Debug, Deserialize)]
struct WireDetectionJson {
    // Accepted for wire compatibility but unused: the label string is
    // authoritative when the layout is built.
    #[allow(dead_code)]
    #[serde(default)]
    label_id: Option<usize>,
    label: String,
    score: f32,
    bbox: [f32; 4],
    #[serde(default)]
    area: Option<u32>,
    #[serde(default)]
    mask: Option<WireMask>,
}

#[derive(Debug, Deserialize)]
struct WireMask {
    #[serde(default)]
    x: u32,
    #[serde(default)]
    y: u32,
    width: u32,
    height: u32,
    #[serde(default)]
    pixels: Option<Vec<u8>>,
    #[serde(default)]
    pixels_b64: Option<String>,
    #[serde(default)]
    png_b64: Option<String>,
}

/// The validated detections of a `POST /v1/detect` answer, as the layout
/// pipeline's own product: label, score, box, and mask per detection,
/// after every wire check. Labels the local processor would not emit
/// pass through; `Detected::layout` relates only the classes it knows,
/// as it does for a local page.
async fn detect_remote(
    client: &Client,
    endpoint: &RemoteEndpointConfig,
    image: &DynamicImage,
    default_model: &str,
    text_threshold: Option<f32>,
    onomatopoeia: bool,
    onomatopoeia_threshold: Option<f32>,
) -> anyhow::Result<Detected> {
    let base_url = endpoint.url("detection")?;
    let url = resolve_endpoint(&base_url, "v1/detect");
    let model = endpoint.effective_model(default_model);

    let image_part = Part::bytes(encode_rgb_png(image)?)
        .file_name("image.png")
        .mime_str("image/png")?;
    let mut form = Form::new()
        .part("image", image_part)
        .text("model", model.to_owned());
    // `None` thresholds are omitted, so the service keeps its model's own;
    // bubbles and panels have no config here, as they have none locally.
    if let Some(threshold) = text_threshold {
        form = form.text("text_threshold", threshold.to_string());
    }
    // Off means off: the model's onomatopoeia threshold alone (0.3 at the
    // checkpoint) would keep lettering the local run drops, so its
    // threshold goes as 1 instead, as local `Options` does.
    let onomatopoeia_threshold = match onomatopoeia {
        true => onomatopoeia_threshold,
        false => Some(1.0),
    };
    if let Some(threshold) = onomatopoeia_threshold {
        form = form.text("onomatopoeia_threshold", threshold.to_string());
    }

    let mut request = client.post(&url).timeout(DETECT_TIMEOUT).multipart(form);
    if let Some(token) = token(DETECTION_SECRET).await? {
        request = request.bearer_auth(token.expose_secret());
    }
    let response = request
        .send()
        .await
        .with_context(|| format!("remote detection request to {url} failed"))?;
    let status = response.status();
    if !status.is_success() {
        bail!(
            "remote detection endpoint returned HTTP {}: {}",
            status.as_u16(),
            error_body(response, "remote detection").await
        );
    }
    let bytes = read_bounded(response, MAX_JSON_BYTES, "remote detection")
        .await
        .context("failed to read remote detection response body")?;
    let wire: WireDetectionsResponse =
        serde_json::from_slice(&bytes).context("invalid JSON in remote detection response")?;
    let detections = wire.into_detections(image.width(), image.height())?;
    // The validator has already bounded the page; this is the local
    // `Detected` itself, so `layout` fits, merges, and orders it exactly
    // as a local page's.
    Ok(Detected::from_detections(detections.into_iter().map(
        |detection| {
            (
                detection.label,
                detection.score,
                detection.bbox,
                detection.mask,
            )
        },
    )))
}

impl WireDetectionsResponse {
    fn into_detections(
        self,
        fallback_width: u32,
        fallback_height: u32,
    ) -> anyhow::Result<Vec<WireDetection>> {
        let image_width = self.image_width.unwrap_or(fallback_width);
        let image_height = self.image_height.unwrap_or(fallback_height);
        ensure!(
            image_width > 0 && image_height > 0,
            "detection image dimensions must be non-zero"
        );
        ensure!(
            u64::from(image_width) * u64::from(image_height) <= MAX_IMAGE_PIXELS
                && image_width <= MAX_IMAGE_WIDTH
                && image_height <= MAX_IMAGE_HEIGHT,
            "detection image dimensions {image_width}x{image_height} exceed the supported page size"
        );
        ensure!(
            self.detections.len() <= MAX_DETECTIONS,
            "detection response has {} detections, over the {MAX_DETECTIONS} limit",
            self.detections.len()
        );
        let mut detections = Vec::with_capacity(self.detections.len());
        for (index, item) in self.detections.into_iter().enumerate() {
            ensure!(
                item.score.is_finite() && (0.0..=1.0).contains(&item.score),
                "detection {index} has invalid confidence score {}",
                item.score
            );
            ensure!(
                item.bbox.iter().all(|coord| coord.is_finite()),
                "detection {index} has non-finite bounding box coordinates"
            );
            let [left, top, right, bottom] = item.bbox;
            ensure!(
                right >= left && bottom >= top,
                "detection {index} has inverted bounds [{left}, {top}, {right}, {bottom}]"
            );
            ensure!(
                left >= 0.0
                    && top >= 0.0
                    && right <= image_width as f32
                    && bottom <= image_height as f32,
                "detection {index} bounds [{left}, {top}, {right}, {bottom}] lie outside the {image_width}x{image_height} image"
            );
            let mask = item
                .mask
                .ok_or_else(|| {
                    anyhow!("detection {index} is missing an instance segmentation mask")
                })?
                .into_mask()
                .with_context(|| format!("invalid mask on detection {index}"))?;
            ensure!(
                mask.x <= image_width && mask.y <= image_height,
                "detection {index} mask origin ({}, {}) lies outside the {image_width}x{image_height} image",
                mask.x,
                mask.y
            );
            if mask.width > 0 && mask.height > 0 {
                ensure!(
                    u64::from(mask.x) + u64::from(mask.width) <= u64::from(image_width)
                        && u64::from(mask.y) + u64::from(mask.height) <= u64::from(image_height),
                    "detection {index} mask extends outside the {image_width}x{image_height} image"
                );
            }
            // The local processor derives `area` as the mask's non-zero
            // pixel count, so a reported area that disagrees means the
            // wire mask and its metadata describe different regions.
            let occupied = mask.pixels.iter().filter(|&&value| value != 0).count();
            if let Some(reported) = item.area {
                ensure!(
                    usize::try_from(reported).unwrap_or(usize::MAX) == occupied,
                    "detection {index} reports area {reported} but its mask covers {occupied} pixels"
                );
            }
            detections.push(WireDetection {
                label: item.label,
                score: item.score,
                bbox: item.bbox,
                mask,
            });
        }
        Ok(detections)
    }
}

impl WireMask {
    fn into_mask(self) -> anyhow::Result<Mask> {
        // Verify the requested span fits before any allocation sized by
        // it, so a hostile width/height cannot force a huge allocation.
        ensure!(
            u64::from(self.width) * u64::from(self.height) <= MAX_MASK_PIXELS,
            "mask dimensions {}x{} exceed the {MAX_MASK_PIXELS}-pixel limit",
            self.width,
            self.height
        );
        let expected_len = (self.width as usize)
            .checked_mul(self.height as usize)
            .context("mask dimensions overflow")?;
        if expected_len == 0 {
            return Ok(Mask {
                x: self.x,
                y: self.y,
                width: 0,
                height: 0,
                pixels: Vec::new(),
            });
        }
        let pixels = if let Some(pixels) = self.pixels {
            pixels
        } else if let Some(b64) = self.pixels_b64 {
            decode_base64(&b64).context("failed to decode mask pixels_b64")?
        } else if let Some(png_b64) = self.png_b64 {
            let raw_png = decode_base64(&png_b64).context("failed to decode mask png_b64")?;
            ensure!(
                raw_png.len() as u64 <= MAX_IMAGE_BYTES,
                "mask PNG is {} bytes, over the {MAX_IMAGE_BYTES}-byte limit",
                raw_png.len()
            );
            let decoded = decode_image_bounded(&raw_png, "detection mask")
                .context("failed to decode PNG mask")?
                .to_luma8();
            ensure!(
                decoded.dimensions() == (self.width, self.height),
                "decoded PNG mask dimensions {:?} do not match declared {:?}",
                decoded.dimensions(),
                (self.width, self.height)
            );
            decoded.into_raw()
        } else {
            bail!("mask must provide pixels, pixels_b64, or png_b64");
        };
        ensure!(
            pixels.len() == expected_len,
            "mask pixel count {} does not match {}x{} ({expected_len})",
            pixels.len(),
            self.width,
            self.height
        );
        Ok(Mask {
            x: self.x,
            y: self.y,
            width: self.width,
            height: self.height,
            pixels,
        })
    }
}

/// One cropped region of a `POST /v1/ocr` batch, by the id the answer
/// must carry it back under.
pub struct OcrRegion {
    pub id: String,
    pub image: DynamicImage,
}

/// Reads `regions` at the OCR endpoint and returns their texts in the
/// regions' order, by id when the answer carries ids, positionally when
/// it carries none, and never a guess between the two.
async fn ocr_remote(
    client: &Client,
    endpoint: &RemoteEndpointConfig,
    default_model: &str,
    regions: &[OcrRegion],
) -> anyhow::Result<Vec<String>> {
    if regions.is_empty() {
        return Ok(Vec::new());
    }
    let base_url = endpoint.url("OCR")?;
    let url = resolve_endpoint(&base_url, "v1/ocr");
    let model = endpoint.effective_model(default_model);

    let ids = regions
        .iter()
        .map(|region| region.id.clone())
        .collect::<Vec<_>>();
    let mut form = Form::new()
        .text("model", model.to_owned())
        .text("ids", serde_json::to_string(&ids)?);
    for (index, region) in regions.iter().enumerate() {
        let part = Part::bytes(encode_rgb_png(&region.image)?)
            .file_name(format!("crop_{index}.png"))
            .mime_str("image/png")?;
        form = form.part("images", part);
    }

    let mut request = client.post(&url).timeout(OCR_TIMEOUT).multipart(form);
    if let Some(token) = token(OCR_SECRET).await? {
        request = request.bearer_auth(token.expose_secret());
    }
    let response = request
        .send()
        .await
        .with_context(|| format!("remote OCR request to {url} failed"))?;
    let status = response.status();
    let bytes = read_bounded(response, MAX_JSON_BYTES, "remote OCR")
        .await
        .context("failed to read remote OCR response")?;
    if !status.is_success() {
        bail!(
            "remote OCR endpoint returned HTTP {}: {}",
            status.as_u16(),
            truncate_error(&String::from_utf8_lossy(&bytes))
        );
    }
    let parsed: WireOcrResponse = serde_json::from_slice(&bytes)
        .context("failed to decode JSON response from remote OCR endpoint")?;
    parsed.resolve(&ids)
}

#[derive(Debug, Deserialize)]
struct WireOcrResponse {
    #[serde(default)]
    results: Option<Vec<WireOcrItem>>,
    #[serde(default)]
    texts: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
struct WireOcrItem {
    #[serde(default)]
    id: Option<String>,
    text: String,
}

impl WireOcrResponse {
    fn resolve(self, expected_ids: &[String]) -> anyhow::Result<Vec<String>> {
        if let Some(texts) = self.texts {
            ensure!(
                texts.len() == expected_ids.len(),
                "remote OCR returned {} texts for {} regions",
                texts.len(),
                expected_ids.len()
            );
            return Ok(texts);
        }
        if let Some(items) = self.results {
            ensure!(
                items.len() == expected_ids.len(),
                "remote OCR returned {} results for {} regions",
                items.len(),
                expected_ids.len()
            );
            let identified = items.iter().filter(|item| item.id.is_some()).count();
            if identified == items.len() {
                let mut by_id = std::collections::HashMap::with_capacity(items.len());
                for item in items {
                    let id = item.id.expect("checked Some");
                    if by_id.insert(id.clone(), item.text).is_some() {
                        bail!("remote OCR returned duplicate result id {id}");
                    }
                }
                let mut ordered = Vec::with_capacity(expected_ids.len());
                for id in expected_ids {
                    let text = by_id
                        .remove(id)
                        .with_context(|| format!("remote OCR omitted result for region id {id}"))?;
                    ordered.push(text);
                }
                return Ok(ordered);
            }
            ensure!(
                identified == 0,
                "remote OCR mixed id-bearing and id-less results; refusing to guess the mapping"
            );
            return Ok(items.into_iter().map(|item| item.text).collect());
        }
        bail!("remote OCR response must contain 'results' or 'texts'")
    }
}

/// Calls the OpenAI-compatible `POST /v1/images/edits` endpoint for one
/// redraw window, generative and promptless alike. The mask is an RGBA
/// PNG of the image's size where transparent (`alpha = 0`) marks the
/// region to redraw and opaque marks the region to preserve, as the
/// OpenAI Images Edit specification reads it, with the grayscale mask
/// kept in the RGB channels for servers that inspect luminance. A
/// promptless model sends no `prompt` field.
async fn inpaint_remote(
    client: &Client,
    endpoint: &RemoteEndpointConfig,
    default_model: &str,
    prompt: Option<&str>,
    image: &DynamicImage,
    mask: &GrayImage,
) -> anyhow::Result<DynamicImage> {
    let base_url = endpoint.url("inpainting")?;
    let url = resolve_endpoint(&base_url, "v1/images/edits");
    let model = endpoint.effective_model(default_model);
    let (width, height) = (image.width(), image.height());

    let image_part = Part::bytes(encode_rgba_png(image)?)
        .file_name("image.png")
        .mime_str("image/png")?;
    let mask_part = Part::bytes(encode_openai_edit_mask_png(mask)?)
        .file_name("mask.png")
        .mime_str("image/png")?;
    let mut form = Form::new()
        .part("image", image_part)
        .part("mask", mask_part)
        .text("model", model.to_owned())
        .text("n", "1")
        .text("size", format!("{width}x{height}"))
        .text("response_format", "b64_json");
    if let Some(prompt) = prompt.map(str::trim).filter(|prompt| !prompt.is_empty()) {
        form = form.text("prompt", prompt.to_owned());
    }

    let mut request = client.post(&url).timeout(INPAINT_TIMEOUT).multipart(form);
    if let Some(token) = token(INPAINTING_SECRET).await? {
        request = request.bearer_auth(token.expose_secret());
    }
    let response = request
        .send()
        .await
        .with_context(|| format!("remote inpainting request to {url} failed"))?;
    let status = response.status();
    if !status.is_success() {
        bail!(
            "remote inpainting endpoint returned HTTP {}: {}",
            status.as_u16(),
            error_body(response, "remote inpainting").await
        );
    }
    let content_type = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if content_type.starts_with("image/") {
        return image_from_response(response, "remote inpainting").await;
    }
    let bytes = read_bounded(response, MAX_EDIT_JSON_BYTES, "remote inpainting")
        .await
        .context("failed to read remote inpainting response body")?;
    let parsed: ImagesEditResponse = serde_json::from_slice(&bytes)
        .context("failed to decode JSON response from remote inpainting endpoint")?;
    let item = parsed
        .data
        .into_iter()
        .next()
        .context("remote inpainting response contained no image items")?;
    if let Some(b64) = item.b64_json {
        let raw =
            decode_base64(&b64).context("invalid base64 image in remote inpainting response")?;
        ensure!(
            raw.len() as u64 <= MAX_IMAGE_BYTES,
            "remote inpainting image is {} bytes, over the {MAX_IMAGE_BYTES}-byte limit",
            raw.len()
        );
        return decode_image_bounded(&raw, "remote inpainting");
    }
    if let Some(image_url) = item.url {
        let parsed_url = Url::parse(&image_url).with_context(|| {
            format!("invalid image URL in remote inpainting response: {image_url}")
        })?;
        // The URL comes from the response body. Accepting any scheme
        // would let a compromised endpoint turn this fetch into a local
        // file read or an internal-network probe, and the bearer token
        // crosses only to the endpoint's own origin.
        ensure!(
            matches!(parsed_url.scheme(), "http" | "https"),
            "refusing to fetch remote inpainted image from non-HTTP URL `{image_url}`"
        );
        let same_origin = same_origin(&base_url, &parsed_url);
        let mut fetch = client.get(parsed_url.clone()).timeout(INPAINT_TIMEOUT);
        if same_origin && let Some(token) = token(INPAINTING_SECRET).await? {
            fetch = fetch.bearer_auth(token.expose_secret());
        }
        let fetched = fetch
            .send()
            .await
            .with_context(|| format!("failed to fetch inpainted image from {image_url}"))?;
        return image_from_response(fetched, "remote inpainting").await;
    }
    bail!("remote inpainting response item contained neither b64_json nor url")
}

#[derive(Debug, Deserialize)]
struct ImagesEditResponse {
    data: Vec<ImagesEditItem>,
}

#[derive(Debug, Deserialize)]
struct ImagesEditItem {
    #[serde(default)]
    b64_json: Option<String>,
    #[serde(default)]
    url: Option<String>,
}

fn encode_rgba_png(image: &DynamicImage) -> anyhow::Result<Vec<u8>> {
    let rgba = image.to_rgba8();
    let mut bytes = Cursor::new(Vec::new());
    PngEncoder::new_with_quality(&mut bytes, CompressionType::Fast, FilterType::NoFilter)
        .write_image(
            rgba.as_raw(),
            rgba.width(),
            rgba.height(),
            ExtendedColorType::Rgba8,
        )
        .context("failed to encode RGBA PNG")?;
    Ok(bytes.into_inner())
}

fn encode_rgb_png(image: &DynamicImage) -> anyhow::Result<Vec<u8>> {
    let rgb = image.to_rgb8();
    let mut bytes = Cursor::new(Vec::new());
    PngEncoder::new_with_quality(&mut bytes, CompressionType::Fast, FilterType::NoFilter)
        .write_image(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            ExtendedColorType::Rgb8,
        )
        .context("failed to encode RGB PNG")?;
    Ok(bytes.into_inner())
}

/// A cleanup mask as an edits PNG: pixels to redraw (`>= 127`) are fully
/// transparent white, pixels to preserve opaque black.
pub fn encode_openai_edit_mask_png(mask: &GrayImage) -> anyhow::Result<Vec<u8>> {
    let mut rgba = RgbaImage::new(mask.width(), mask.height());
    for (x, y, pixel) in mask.enumerate_pixels() {
        let target = if pixel[0] >= 127 {
            Rgba([255, 255, 255, 0])
        } else {
            Rgba([0, 0, 0, 255])
        };
        rgba.put_pixel(x, y, target);
    }
    let mut bytes = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(rgba)
        .write_to(&mut bytes, ImageFormat::Png)
        .context("failed to encode OpenAI edit mask PNG")?;
    Ok(bytes.into_inner())
}

fn decode_base64(input: &str) -> anyhow::Result<Vec<u8>> {
    let trimmed = input.trim();
    let payload = trimmed
        .strip_prefix("data:")
        .and_then(|rest| rest.split_once(";base64,"))
        .map_or(trimmed, |(_, data)| data);
    STANDARD.decode(payload).map_err(Into::into)
}

/// Runs one page of remote detection: the endpoint's `Detected`, which
/// `layout` then treats exactly as a local page's.
pub(crate) async fn detect(
    endpoint: &RemoteEndpointConfig,
    image: &DynamicImage,
    default_model: &str,
    text_threshold: Option<f32>,
    onomatopoeia: bool,
    onomatopoeia_threshold: Option<f32>,
) -> anyhow::Result<Detected> {
    let client = http_client()?;
    detect_remote(
        &client,
        endpoint,
        image,
        default_model,
        text_threshold,
        onomatopoeia,
        onomatopoeia_threshold,
    )
    .await
}

/// Reads one page's crops at the OCR endpoint, in their order.
pub(crate) async fn ocr(
    endpoint: &RemoteEndpointConfig,
    default_model: &str,
    regions: &[(String, DynamicImage)],
) -> anyhow::Result<Vec<String>> {
    let client = http_client()?;
    let regions: Vec<OcrRegion> = regions
        .iter()
        .map(|(id, image)| OcrRegion {
            id: id.clone(),
            image: image.clone(),
        })
        .collect();
    ocr_remote(&client, endpoint, default_model, &regions).await
}

/// Redraws one window at the edits endpoint. `prompt` is `None` for a
/// model that takes none, so no `prompt` field is sent.
pub(crate) async fn inpaint(
    endpoint: &RemoteEndpointConfig,
    default_model: &str,
    prompt: Option<&str>,
    image: &DynamicImage,
    mask: &GrayImage,
) -> anyhow::Result<DynamicImage> {
    let client = http_client()?;
    inpaint_remote(&client, endpoint, default_model, prompt, image, mask).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoint(base_url: &str) -> RemoteEndpointConfig {
        RemoteEndpointConfig {
            base_url: base_url.to_owned(),
            model: None,
        }
    }

    #[test]
    fn endpoint_resolution_handles_root_v1_and_full_paths() {
        let root = Url::parse("http://gpu.internal:8000").unwrap();
        let with_v1 = Url::parse("http://gpu.internal:8000/v1/").unwrap();
        let exact = Url::parse("http://gpu.internal:8000/v1/images/edits").unwrap();

        assert_eq!(
            resolve_endpoint(&root, "v1/images/edits"),
            "http://gpu.internal:8000/v1/images/edits"
        );
        assert_eq!(
            resolve_endpoint(&with_v1, "v1/images/edits"),
            "http://gpu.internal:8000/v1/images/edits"
        );
        assert_eq!(
            resolve_endpoint(&exact, "v1/images/edits"),
            "http://gpu.internal:8000/v1/images/edits"
        );
        assert_eq!(
            resolve_endpoint(&with_v1, "v1/detect"),
            "http://gpu.internal:8000/v1/detect"
        );
        assert_eq!(
            resolve_endpoint(&with_v1, "v1/ocr"),
            "http://gpu.internal:8000/v1/ocr"
        );
    }

    #[test]
    fn endpoint_validation_rejects_userinfo_query_fragment_and_ftp() {
        for invalid in [
            "http://user:pass@gpu.example/v1",
            "http://gpu.example/v1?api_key=secret",
            "http://gpu.example/v1#fragment",
            "ftp://gpu.example/v1",
            "gpu.example/v1",
            "",
        ] {
            assert!(
                endpoint(invalid).url("Detection").is_err(),
                "{invalid} must be rejected"
            );
        }
        for valid in [
            "http://gpu.example",
            "http://gpu.example/v1",
            "http://gpu.example/v1/images/edits",
            "https://gpu.example:8443/v1/",
        ] {
            assert!(endpoint(valid).url("Detection").is_ok(), "{valid}");
        }
        let nul = RemoteEndpointConfig {
            base_url: "http://gpu.example".to_owned(),
            model: Some("a\0b".to_owned()),
        };
        assert!(nul.url("Detection").is_err());
    }

    #[test]
    fn edit_mask_marks_redraw_pixels_transparent() {
        let mut mask = GrayImage::new(2, 1);
        mask.put_pixel(0, 0, image::Luma([255]));
        mask.put_pixel(1, 0, image::Luma([0]));

        let encoded = encode_openai_edit_mask_png(&mask).unwrap();
        let decoded = image::load_from_memory(&encoded).unwrap().to_rgba8();

        assert_eq!(decoded.get_pixel(0, 0), &Rgba([255, 255, 255, 0]));
        assert_eq!(decoded.get_pixel(1, 0), &Rgba([0, 0, 0, 255]));
    }

    #[test]
    fn ocr_response_orders_by_id_and_rejects_mismatches() {
        let ids = vec!["r1".to_owned(), "r2".to_owned()];
        let out_of_order: WireOcrResponse = serde_json::from_value(serde_json::json!({
            "results": [
                { "id": "r2", "text": "two" },
                { "id": "r1", "text": "one" }
            ]
        }))
        .unwrap();
        assert_eq!(out_of_order.resolve(&ids).unwrap(), vec!["one", "two"]);

        let missing: WireOcrResponse = serde_json::from_value(serde_json::json!({
            "results": [{ "id": "r1", "text": "one" }]
        }))
        .unwrap();
        assert!(missing.resolve(&ids).is_err());
    }

    #[test]
    fn ocr_response_rejects_mixed_identified_and_unidentified_results() {
        let ids = vec!["r1".to_owned(), "r2".to_owned()];
        let mixed: WireOcrResponse = serde_json::from_value(serde_json::json!({
            "results": [
                { "id": "r1", "text": "one" },
                { "id": null, "text": "two" }
            ]
        }))
        .unwrap();
        let error = mixed.resolve(&ids).unwrap_err().to_string();
        assert!(error.contains("mixed"), "{error}");
    }

    #[test]
    fn ocr_response_accepts_unidentified_results_positionally() {
        let ids = vec!["r1".to_owned(), "r2".to_owned()];
        let positional: WireOcrResponse = serde_json::from_value(serde_json::json!({
            "results": [
                { "text": "one" },
                { "text": "two" }
            ]
        }))
        .unwrap();
        assert_eq!(positional.resolve(&ids).unwrap(), vec!["one", "two"]);
    }

    #[test]
    fn mask_rejects_oversized_and_mismatched_pixels() {
        let oversized: WireMask = serde_json::from_value(serde_json::json!({
            "width": 9000, "height": 9000, "pixels": []
        }))
        .unwrap();
        assert!(oversized.into_mask().is_err());

        let mismatched: WireMask = serde_json::from_value(serde_json::json!({
            "width": 2, "height": 2, "pixels": [1, 2, 3]
        }))
        .unwrap();
        assert!(mismatched.into_mask().is_err());
    }

    fn detection_wire(score: f64, bbox: [f64; 4], area: Option<u32>) -> WireDetectionJson {
        let mut value = serde_json::json!({
            "label": "text",
            "score": score,
            "bbox": bbox,
            "mask": { "x": 0, "y": 0, "width": 2, "height": 1, "pixels": [255, 0] }
        });
        if let Some(area) = area {
            value["area"] = serde_json::json!(area);
        }
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn detections_reject_bad_score_boxes_area_and_missing_mask() {
        let run = |detections: Vec<WireDetectionJson>| {
            WireDetectionsResponse {
                image_width: Some(4),
                image_height: Some(4),
                detections,
            }
            .into_detections(4, 4)
            .unwrap_err()
            .to_string()
        };

        assert!(run(vec![detection_wire(1.5, [0.0, 0.0, 1.0, 1.0], None)]).contains("score"));
        assert!(run(vec![detection_wire(0.5, [2.0, 0.0, 1.0, 1.0], None)]).contains("inverted"));
        assert!(run(vec![detection_wire(0.5, [0.0, 0.0, 5.0, 1.0], None)]).contains("outside"));
        assert!(run(vec![detection_wire(0.5, [0.0, 0.0, 1.0, 1.0], Some(2))]).contains("area"));

        let maskless: WireDetectionJson = serde_json::from_value(serde_json::json!({
            "label": "text", "score": 0.5, "bbox": [0.0, 0.0, 1.0, 1.0]
        }))
        .unwrap();
        assert!(run(vec![maskless]).contains("mask"));
    }

    #[test]
    fn detections_reject_mask_outside_image() {
        let outside: WireDetectionJson = serde_json::from_value(serde_json::json!({
            "label": "text", "score": 0.5, "bbox": [0.0, 0.0, 1.0, 1.0],
            "mask": { "x": 3, "y": 0, "width": 2, "height": 1, "pixels": [255, 0] }
        }))
        .unwrap();
        let error = WireDetectionsResponse {
            image_width: Some(4),
            image_height: Some(4),
            detections: vec![outside],
        }
        .into_detections(4, 4)
        .unwrap_err()
        .to_string();
        assert!(error.contains("outside"), "{error}");
    }

    #[test]
    fn base64_strips_data_prefix_and_rejects_garbage() {
        assert_eq!(decode_base64("aGk=").unwrap(), b"hi");
        assert_eq!(decode_base64("data:image/png;base64,aGk=").unwrap(), b"hi");
        assert!(decode_base64("!!!").is_err());
    }

    // --- transport and wire happy paths ---------------------------------

    use image::GenericImageView as _;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    /// A one-shot HTTP/1.1 server: answers the first connection with
    /// `response` and returns the raw request it read.
    async fn serve_once(response: Vec<u8>) -> (String, tokio::task::JoinHandle<Vec<u8>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let address = listener.local_addr().expect("address");
        let handle = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let mut request = Vec::new();
            let mut buffer = [0u8; 8192];
            loop {
                let read = stream.read(&mut buffer).await.expect("read");
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..read]);
                if let Some(position) = request.windows(4).position(|window| window == b"\r\n\r\n")
                {
                    let header_end = position + 4;
                    let headers =
                        String::from_utf8_lossy(&request[..header_end]).to_ascii_lowercase();
                    let length = headers
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length:"))
                        .and_then(|value| value.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if request.len() >= header_end + length {
                        break;
                    }
                }
            }
            stream.write_all(&response).await.expect("write");
            stream.flush().await.expect("flush");
            request
        });
        (format!("http://{address}"), handle)
    }

    fn json_response(body: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
    }

    fn image_response(body: &[u8]) -> Vec<u8> {
        let mut response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: image/png\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        response.extend_from_slice(body);
        response
    }

    fn rgb_image(width: u32, height: u32) -> DynamicImage {
        DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            width,
            height,
            image::Rgb([200, 200, 200]),
        ))
    }

    fn png_bytes(image: &DynamicImage) -> Vec<u8> {
        encode_rgb_png(image).expect("png")
    }

    #[test]
    fn downgrade_and_origin_helpers_cover_their_boundaries() {
        let https = Url::parse("https://gpu.example/v1").unwrap();
        let http = Url::parse("http://gpu.example/v1").unwrap();
        let port = Url::parse("https://gpu.example:444/v1").unwrap();
        assert!(is_downgrade(Some(&https), &http));
        assert!(!is_downgrade(None, &http));
        assert!(!is_downgrade(Some(&http), &https));
        assert!(!is_downgrade(Some(&https), &https));
        assert!(same_origin(&https, &https));
        assert!(!same_origin(&https, &port));
        assert!(!same_origin(&https, &http));
    }

    #[test]
    fn effective_model_falls_back_only_when_blank() {
        let mut config = endpoint("http://gpu.example");
        assert_eq!(config.effective_model("fallback"), "fallback");
        config.model = Some("   ".to_owned());
        assert_eq!(config.effective_model("fallback"), "fallback");
        config.model = Some(" custom ".to_owned());
        assert_eq!(config.effective_model("fallback"), "custom");
    }

    #[test]
    fn detections_accept_wire_masks_and_default_missing_dimensions() {
        let b64 = |bytes: &[u8]| STANDARD.encode(bytes);
        let mask_png = png_bytes(&DynamicImage::ImageLuma8({
            let mut mask = GrayImage::new(2, 2);
            mask.put_pixel(0, 0, image::Luma([255]));
            mask
        }));
        let wire: WireDetectionsResponse = serde_json::from_value(serde_json::json!({
            "detections": [
                {
                    "label": "text", "score": 0.9, "bbox": [0.0, 0.0, 2.0, 2.0], "area": 1,
                    "mask": {"x": 0, "y": 0, "width": 2, "height": 2,
                             "pixels_b64": b64(&[255, 0, 0, 0])}
                },
                {
                    "label": "bubble", "score": 0.5, "bbox": [0.0, 0.0, 2.0, 2.0],
                    "mask": {"x": 0, "y": 0, "width": 2, "height": 2, "png_b64": b64(&mask_png)}
                }
            ]
        }))
        .unwrap();
        let detections = wire.into_detections(8, 8).unwrap();
        assert_eq!(detections.len(), 2);
        assert_eq!(detections[0].mask.pixels, vec![255, 0, 0, 0]);
        assert_eq!(detections[1].mask.pixels[0], 255);
        assert_eq!(detections[1].mask.pixels.len(), 4);
    }

    #[test]
    fn detections_reject_too_many_zero_sized_and_non_finite() {
        let wire = |width: Option<u32>, height: Option<u32>, detections: Vec<WireDetectionJson>| {
            WireDetectionsResponse {
                image_width: width,
                image_height: height,
                detections,
            }
        };
        assert!(
            wire(Some(0), Some(4), Vec::new())
                .into_detections(4, 4)
                .is_err()
        );
        let many = (0..=MAX_DETECTIONS)
            .map(|_| detection_wire(0.5, [0.0, 0.0, 1.0, 1.0], None))
            .collect::<Vec<_>>();
        let error = wire(Some(4), Some(4), many)
            .into_detections(4, 4)
            .unwrap_err()
            .to_string();
        assert!(error.contains("over the"), "{error}");
        let mut nan = detection_wire(0.5, [0.0, 0.0, 1.0, 1.0], None);
        nan.score = f32::NAN;
        let error = wire(Some(4), Some(4), vec![nan])
            .into_detections(4, 4)
            .unwrap_err()
            .to_string();
        assert!(error.contains("confidence"), "{error}");
    }

    #[test]
    fn png_mask_must_match_its_declared_dimensions() {
        let mask_png = png_bytes(&DynamicImage::ImageLuma8(GrayImage::new(2, 2)));
        let wire: WireMask = serde_json::from_value(serde_json::json!({
            "width": 3, "height": 2, "png_b64": STANDARD.encode(mask_png)
        }))
        .unwrap();
        assert!(wire.into_mask().is_err());
    }

    #[test]
    fn ocr_response_accepts_texts_and_rejects_wrong_counts() {
        let ids = vec!["a".to_owned(), "b".to_owned()];
        let texts: WireOcrResponse =
            serde_json::from_value(serde_json::json!({"texts": ["x", "y"]})).unwrap();
        assert_eq!(texts.resolve(&ids).unwrap(), vec!["x", "y"]);
        let short: WireOcrResponse =
            serde_json::from_value(serde_json::json!({"texts": ["x"]})).unwrap();
        assert!(short.resolve(&ids).is_err());
        let none: WireOcrResponse = serde_json::from_value(serde_json::json!({})).unwrap();
        assert!(none.resolve(&ids).is_err());
    }

    #[tokio::test]
    async fn ocr_returns_early_for_no_regions() {
        let client = http_client().unwrap();
        let texts = ocr_remote(&client, &endpoint("not a url"), "m", &[])
            .await
            .unwrap();
        assert!(texts.is_empty());
    }

    #[tokio::test]
    async fn detect_reads_a_wire_answer_and_sends_the_stage_fields() {
        let mask = STANDARD.encode([255u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        let body = serde_json::json!({
            "image_width": 4,
            "image_height": 4,
            "detections": [{
                "label": "text", "score": 0.9, "bbox": [0.0, 0.0, 4.0, 4.0], "area": 1,
                "mask": {"x": 0, "y": 0, "width": 4, "height": 4, "pixels_b64": mask}
            }]
        })
        .to_string();
        let (url, server) = serve_once(json_response(&body)).await;
        let image = rgb_image(4, 4);
        let client = http_client().unwrap();
        let detected = detect_remote(
            &client,
            &endpoint(&url),
            &image,
            "koharu-layout-highres",
            Some(0.3),
            false,
            None,
        )
        .await
        .unwrap();
        let layout = detected.layout(&image.to_rgb8());
        assert_eq!(layout.lettering.len(), 1);
        let request = String::from_utf8_lossy(&server.await.unwrap()).into_owned();
        assert!(request.contains("name=\"model\""));
        assert!(request.contains("koharu-layout-highres"));
        assert!(request.contains("text_threshold"));
        assert!(request.contains("onomatopoeia_threshold"));
        // onomatopoeia=false sends threshold 1.0
        assert!(request.contains("\r\n\r\n1\r\n"));
    }

    #[tokio::test]
    async fn ocr_reads_results_by_id() {
        let body = serde_json::json!({
            "results": [{"id": "0", "text": "hello"}]
        })
        .to_string();
        let (url, server) = serve_once(json_response(&body)).await;
        let client = http_client().unwrap();
        let regions = vec![OcrRegion {
            id: "0".to_owned(),
            image: rgb_image(4, 4),
        }];
        let texts = ocr_remote(&client, &endpoint(&url), "hayai-ocr", &regions)
            .await
            .unwrap();
        assert_eq!(texts, vec!["hello"]);
        let request = String::from_utf8_lossy(&server.await.unwrap()).into_owned();
        assert!(request.contains("hayai-ocr"));
        assert!(request.contains("ids"));
        assert!(request.contains("crop_0.png"));
    }

    #[tokio::test]
    async fn inpaint_reads_json_and_direct_image_answers() {
        let image = rgb_image(4, 4);
        let mut mask = GrayImage::new(4, 4);
        mask.put_pixel(0, 0, image::Luma([255]));
        let out_png = png_bytes(&image);
        let body = serde_json::json!({
            "data": [{"b64_json": STANDARD.encode(&out_png)}]
        })
        .to_string();
        let (url, server) = serve_once(json_response(&body)).await;
        let client = http_client().unwrap();
        let drawn = inpaint_remote(&client, &endpoint(&url), "lama", None, &image, &mask)
            .await
            .unwrap();
        assert_eq!(drawn.dimensions(), (4, 4));
        let request = String::from_utf8_lossy(&server.await.unwrap()).into_owned();
        assert!(request.contains("name=\"mask\""));
        assert!(request.contains("4x4"));
        assert!(!request.contains("name=\"prompt\""));

        let (url, server) = serve_once(image_response(&out_png)).await;
        let drawn = inpaint_remote(
            &client,
            &endpoint(&url),
            "lama",
            Some("clean"),
            &image,
            &mask,
        )
        .await
        .unwrap();
        assert_eq!(drawn.dimensions(), (4, 4));
        let request = String::from_utf8_lossy(&server.await.unwrap()).into_owned();
        assert!(request.contains("name=\"prompt\""));
    }

    #[tokio::test]
    async fn inpaint_fetches_a_same_wire_image_url_and_refuses_non_http() {
        let image = rgb_image(4, 4);
        let mut mask = GrayImage::new(4, 4);
        mask.put_pixel(0, 0, image::Luma([255]));
        let out_png = png_bytes(&image);
        let (image_url, image_server) = serve_once(image_response(&out_png)).await;
        let body = serde_json::json!({
            "data": [{"url": format!("{image_url}/image.png")}]
        })
        .to_string();
        let (url, server) = serve_once(json_response(&body)).await;
        let client = http_client().unwrap();
        let drawn = inpaint_remote(&client, &endpoint(&url), "lama", None, &image, &mask)
            .await
            .unwrap();
        assert_eq!(drawn.dimensions(), (4, 4));
        let image_request = String::from_utf8_lossy(&image_server.await.unwrap()).into_owned();
        assert!(image_request.starts_with("GET "));
        let _ = server.await.unwrap();

        let body = serde_json::json!({"data": [{"url": "file:///etc/passwd"}]}).to_string();
        let (url, _server) = serve_once(json_response(&body)).await;
        let error = inpaint_remote(&client, &endpoint(&url), "lama", None, &image, &mask)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("non-HTTP"), "{error}");
    }

    #[tokio::test]
    async fn bounded_reads_reject_oversized_bodies() {
        let body = b"0123456789".to_vec();
        let (url, _server) = serve_once(image_response(&body)).await;
        let client = http_client().unwrap();
        let response = client.get(&url).send().await.unwrap();
        let error = read_bounded(response, 4, "test")
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("limit"), "{error}");
        // The server was one-shot; build a second one for the success case.
        let (url, _server) = serve_once(image_response(&body)).await;
        let response = client.get(&url).send().await.unwrap();
        assert_eq!(read_bounded(response, 10, "test").await.unwrap(), body);
    }

    #[tokio::test]
    async fn non_success_image_responses_fail() {
        let response =
            b"HTTP/1.1 500 Internal Server Error\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                .to_vec();
        let (url, _server) = serve_once(response).await;
        let client = http_client().unwrap();
        let result = client.get(&url).send().await.unwrap();
        assert!(image_from_response(result, "test").await.is_err());
    }

    #[test]
    fn bounded_image_decode_rejects_an_oversized_width() {
        let wide = DynamicImage::ImageLuma8(GrayImage::new(8200, 1));
        let bytes = png_bytes(&wide);
        assert!(decode_image_bounded(&bytes, "test").is_err());
    }
}
