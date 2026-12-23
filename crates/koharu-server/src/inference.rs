//! Per-stage inference: detection, OCR, and inpainting on images sent
//! directly, for a client that runs its stages elsewhere and asks this
//! server's models for one stage at a time. The wire is the one the
//! client's remote stages speak, as `specs/remote-service-openapi.json`
//! describes it; each call runs on the pipeline's GPU thread through the
//! pipeline's single-stage entry points, so it shares that thread's
//! models and device with a run and never runs beside one.
//!
//! A call's model is named by the `model` field, as the pipeline's own
//! settings name it in kebab case or by its display name; omitted, the
//! pipeline's configured model is used. Anything else is refused, naming
//! what this server offers. Generation overrides a model does not take
//! (`steps`, `strength`, `guidance_scale`, `seed`, `negative_prompt`)
//! are accepted and ignored, as an OpenAI-compatible edits request may
//! carry them to a promptless model. `response_format=url` is refused
//! (400): this server holds no bytes to serve later, so `b64_json` is
//! the answer, by default and as asked.

use std::{collections::HashSet, io::Cursor, sync::Arc};

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Multipart, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{
    DynamicImage, ExtendedColorType, GenericImageView as _, GrayImage, ImageEncoder as _,
    ImageReader, Limits, Luma,
    codecs::png::{CompressionType, FilterType, PngEncoder},
    imageops,
};
use koharu_pipeline::{
    Detector, DetectorConfig, Inpainter, InpainterConfig, Kind, Layout, Mask, Recognizer,
    RecognizerConfig, Thresholds,
};
use serde::Serialize;
use strum::VariantArray as _;

/// The most a whole request carries, images included, while streaming.
const MAX_REQUEST: usize = 64 * 1024 * 1024;
/// The most one image decodes to, in pixels, and on a side, with the
/// decoder's working set bounded beside it.
const MAX_PIXELS: u64 = 64 * 1024 * 1024;
const MAX_SIDE: u32 = 8192;
const MAX_DECODE_ALLOC: u64 = 512 * 1024 * 1024;
/// The most crops one OCR call reads, and the most a text field holds.
const MAX_CROPS: usize = 256;
const MAX_TEXT_FIELD: usize = 64 * 1024;
/// A prompt the default instructs, as the pipeline's inpainting section
/// holds it; an edit call brings none for a promptless model.
const REMOVE_TEXT: &str = "Remove all the text, including dialogue, sound effects, and handwritten notes. Leave speech bubbles empty and keep everything else exactly the same.";

/// The inference routes, under the same token as a run: `busy` is held
/// while a run or an inference call goes on, so the one GPU serves one
/// at a time and a call arriving to a busy server is refused (409), as
/// a second run is.
pub(crate) fn router() -> Router<Arc<crate::Server>> {
    Router::new()
        .route("/v1/models", get(models))
        .route("/v1/detect", post(detect))
        .route("/v1/ocr", post(ocr))
        .route("/v1/images/edits", post(inpaint))
        .layer(DefaultBodyLimit::max(MAX_REQUEST))
}

/// What a call failed with, as its status: a client's own mistake 400,
/// a busy server 409 (as a run's is), a model the server cannot run 500.
/// The body names it in JSON, as the wire's callers read errors so.
#[derive(Debug)]
struct Rejected(StatusCode, String);

impl Rejected {
    fn bad(message: impl std::fmt::Display) -> Self {
        Self(StatusCode::BAD_REQUEST, message.to_string())
    }

    fn failed(error: anyhow::Error) -> Self {
        tracing::warn!(error = %error, "inference call failed");
        Self(StatusCode::INTERNAL_SERVER_ERROR, format!("{error:#}"))
    }
}

impl IntoResponse for Rejected {
    fn into_response(self) -> Response {
        (
            self.0,
            Json(serde_json::json!({"error": self.1})).into_response(),
        )
            .into_response()
    }
}

type Call<T> = Result<T, Rejected>;

/// The token check a run makes, before anything is read beyond
/// headers: with a token set, every request brings it as its bearer.
fn authorized(token: &Option<String>, headers: &HeaderMap) -> Result<(), Rejected> {
    if let Some(token) = token {
        let bearer = headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "));
        if bearer != Some(token.as_str()) {
            return Err(Rejected(
                StatusCode::UNAUTHORIZED,
                "a token is needed".to_owned(),
            ));
        }
    }
    Ok(())
}

/// Holds the server's one GPU lane for one call, or says it is busy.
fn lane(state: &Arc<crate::Server>) -> Call<tokio::sync::OwnedMutexGuard<()>> {
    state
        .busy
        .clone()
        .try_lock_owned()
        .map_err(|_| Rejected(StatusCode::CONFLICT, "another call is going on".to_owned()))
}

/// One uploaded request, read with every field counted against the
/// request limit while it streams, so a body over it is refused before
/// it is held whole.
#[derive(Default)]
struct Upload {
    fields: std::collections::HashMap<String, String>,
    image: Option<Vec<u8>>,
    mask: Option<Vec<u8>>,
    images: Vec<Vec<u8>>,
}

impl Upload {
    async fn read(mut multipart: Multipart) -> Call<Self> {
        let mut upload = Self::default();
        let mut total = 0usize;
        while let Some(mut field) = multipart
            .next_field()
            .await
            .map_err(|error| Rejected::bad(format!("invalid multipart body: {error}")))?
        {
            let name = field
                .name()
                .ok_or_else(|| Rejected::bad("multipart field has no name"))?
                .to_owned();
            let mut bytes = Vec::new();
            while let Some(chunk) = field.chunk().await.map_err(|error| {
                Rejected::bad(format!("failed reading multipart field: {error}"))
            })? {
                add_to_total(&mut total, chunk.len())?;
                bytes.extend_from_slice(&chunk);
            }
            match name.as_str() {
                "image" => {
                    if upload.image.is_some() {
                        return Err(Rejected::bad("duplicate image field"));
                    }
                    upload.image = Some(bytes);
                }
                "mask" => {
                    if upload.mask.is_some() {
                        return Err(Rejected::bad("duplicate mask field"));
                    }
                    upload.mask = Some(bytes);
                }
                "images" => {
                    if upload.images.len() >= MAX_CROPS {
                        return Err(Rejected::bad("too many OCR crops"));
                    }
                    upload.images.push(bytes);
                }
                _ => {
                    if bytes.len() > MAX_TEXT_FIELD {
                        return Err(Rejected::bad("text field exceeds the limit"));
                    }
                    let value = String::from_utf8(bytes)
                        .map_err(|_| Rejected::bad("multipart text is not UTF-8"))?;
                    if upload.fields.insert(name.clone(), value).is_some() {
                        return Err(Rejected::bad("duplicate form field"));
                    }
                }
            }
        }
        Ok(upload)
    }

    fn model(&self) -> Option<String> {
        self.fields
            .get("model")
            .map(|model| model.trim().to_owned())
            .filter(|model| !model.is_empty())
    }

    fn text<'a>(&'a self, field: &str) -> Option<&'a str> {
        self.fields
            .get(field)
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
    }

    fn parse<T: std::str::FromStr>(&self, field: &str) -> Call<Option<T>>
    where
        T::Err: std::fmt::Display,
    {
        self.text(field)
            .map(|value| {
                value
                    .parse()
                    .map_err(|error| Rejected::bad(format!("invalid {field}: {error}")))
            })
            .transpose()
    }
}

/// Counts `bytes` against the request limit, failing once the total passes
/// it.
fn add_to_total(total: &mut usize, bytes: usize) -> Call<()> {
    *total = total
        .checked_add(bytes)
        .ok_or_else(|| Rejected::bad("request size overflow"))?;
    if *total > MAX_REQUEST {
        return Err(Rejected::bad(format!(
            "request exceeds the {MAX_REQUEST}-byte limit"
        )));
    }
    Ok(())
}

/// Counts a crop's pixels against the batch limit, failing once the total
/// passes it.
fn add_pixels(pixels: &mut u64, width: u32, height: u32) -> Call<()> {
    *pixels += u64::from(width) * u64::from(height);
    if *pixels > MAX_PIXELS {
        return Err(Rejected::bad("OCR crop batch exceeds the pixel limit"));
    }
    Ok(())
}

/// An uploaded image decoded within the pixel and side limits, before
/// its bytes are held as pixels.
fn decode(bytes: &[u8], label: &str) -> Call<DynamicImage> {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| Rejected::bad(format!("invalid {label} image: {error}")))?;
    reader.limits(limits);
    let image = reader
        .decode()
        .map_err(|error| Rejected::bad(format!("invalid {label} image: {error}")))?;
    if u64::from(image.width()) * u64::from(image.height()) > MAX_PIXELS {
        return Err(Rejected::bad(format!(
            "{label} image is {}x{} pixels, over the {MAX_PIXELS}-pixel limit",
            image.width(),
            image.height()
        )));
    }
    Ok(image)
}

/// The OpenAI edits mask as the pipeline's own: pixels the alpha marks
/// for inpainting (transparent) set, the rest clear. An opaque mask has
/// no alpha to read, so its light pixels are the region, as a plain
/// grayscale mask means in this app.
fn edit_mask(bytes: &[u8], width: u32, height: u32) -> Call<GrayImage> {
    let image = decode(bytes, "mask")?;
    if image.dimensions() != (width, height) {
        return Err(Rejected::bad(format!(
            "mask dimensions {}x{} do not match image {width}x{height}",
            image.width(),
            image.height()
        )));
    }
    let rgba = image.to_rgba8();
    let has_alpha = image.color().has_alpha();
    let mut mask = GrayImage::new(width, height);
    for (x, y, pixel) in rgba.enumerate_pixels() {
        let redraw = if has_alpha {
            pixel[3] < 128
        } else {
            pixel[0] >= 127 || pixel[1] >= 127 || pixel[2] >= 127
        };
        mask.put_pixel(x, y, Luma([if redraw { 255 } else { 0 }]));
    }
    Ok(mask)
}

/// A model id as this server names it in its catalog, per stage.
fn catalog() -> serde_json::Value {
    let mut data = Vec::new();
    for model in Detector::VARIANTS {
        data.push(entry(&model.to_string()));
    }
    for model in Recognizer::VARIANTS {
        data.push(entry(&model.to_string()));
    }
    for model in Inpainter::VARIANTS {
        data.push(entry(&model.to_string()));
    }
    serde_json::json!({"object": "list", "data": data})
}

fn entry(id: &str) -> serde_json::Value {
    serde_json::json!({"id": id, "object": "model", "owned_by": "koharu"})
}

async fn models(
    State(state): State<Arc<crate::Server>>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, Rejected> {
    authorized(&state.token, &headers)?;
    Ok(Json(catalog()))
}

/// The detector `requested` names, or the pipeline's own when it names
/// none; an unknown name is refused, naming what is offered, Display
/// names and the client's checkpoint name included.
fn detector(requested: Option<&str>) -> Call<Detector> {
    match requested {
        None => Ok(Detector::default()),
        Some(name) => Detector::VARIANTS
            .iter()
            .find(|model| {
                model.to_string() == name
                    || kebab(model) == name
                    || name == "koharu-layout-rfdetr-seg-2xl"
            })
            .copied()
            .ok_or_else(|| {
                Rejected::bad(format!(
                    "unsupported detector model '{name}'; offered: {}",
                    Detector::VARIANTS
                        .iter()
                        .map(|model| model.to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                ))
            }),
    }
}

/// The recognizer `requested` names, as above; the client's
/// `manga-ocr` is upstream's manga-ocr-ar checkpoint.
fn recognizer(requested: Option<&str>) -> Call<Recognizer> {
    match requested {
        None => Ok(Recognizer::default()),
        Some(name) => Recognizer::VARIANTS
            .iter()
            .find(|model| {
                model.to_string() == name
                    || kebab(model) == name
                    || (name == "manga-ocr" && **model == Recognizer::MangaOcrAr)
                    || (name == "paddle-ocr-vl" && **model == Recognizer::PaddleOcrVl)
                    || (name == "paddleocr-vl-1.6" && **model == Recognizer::PaddleOcrVl)
                    || (name == "paddleocr-vl-1.6-manga-lora" && **model == Recognizer::PaddleOcrVl)
            })
            .copied()
            .ok_or_else(|| {
                Rejected::bad(format!(
                    "unsupported OCR model '{name}'; offered: {}",
                    Recognizer::VARIANTS
                        .iter()
                        .map(|model| model.to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                ))
            }),
    }
}

/// The inpainter `requested` names, as above; the client's
/// `flux2-klein` is upstream's FLUX.3 Klein checkpoint.
fn inpainter(requested: Option<&str>) -> Call<Inpainter> {
    match requested {
        None => Ok(Inpainter::default()),
        Some(name) => Inpainter::VARIANTS
            .iter()
            .find(|model| {
                model.to_string() == name
                    || kebab(model) == name
                    || (name == "flux3-klein" && **model == Inpainter::Flux3Klein)
                    || (name == "flux2-klein" && **model == Inpainter::Flux3Klein)
                    || (name == "qwen-image" && **model == Inpainter::QwenImage)
                    || (name == "qwen-image-uncensored"
                        && **model == Inpainter::QwenImageUncensored)
                    || (name == "ideogram-4.6" && **model == Inpainter::Ideogram46)
                    || (name == "manga-inpaintor" && **model == Inpainter::MangaInpainting)
            })
            .copied()
            .ok_or_else(|| {
                Rejected::bad(format!(
                    "unsupported inpainting model '{name}'; offered: {}",
                    Inpainter::VARIANTS
                        .iter()
                        .map(|model| model.to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                ))
            }),
    }
}

/// A variant's kebab id, as its settings spell it: its Display name
/// lowercased, non-alphanumerics collapsed, as serde's kebab-case does
/// for the single-word and multi-word names alike here.
fn kebab<M: std::fmt::Display>(model: &M) -> String {
    let mut id = String::new();
    let mut dashed = false;
    for ch in model.to_string().chars() {
        if ch.is_alphanumeric() {
            id.push(ch.to_ascii_lowercase());
            dashed = false;
        } else if !dashed && !id.is_empty() {
            id.push('-');
            dashed = true;
        }
    }
    while id.ends_with('-') {
        id.pop();
    }
    id
}

#[derive(Serialize)]
struct Detections {
    image_width: u32,
    image_height: u32,
    detections: Vec<Detection>,
}

#[derive(Serialize)]
struct Detection {
    label_id: usize,
    label: String,
    score: f32,
    bbox: [f32; 4],
    area: u32,
    mask: WireMask,
}

#[derive(Serialize)]
struct WireMask {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    pixels_b64: String,
}

/// The layout as the wire carries it: lettering, bubbles, then panels,
/// each score finite, each box inside the page, each mask's area the
/// count of its set pixels, as the client checks them.
fn wire(layout: &Layout) -> Detections {
    let (width, height) = (layout.width, layout.height);
    let clamp = |value: f32, max: u32| value.clamp(0.0, max as f32).max(0.0);
    let mut detections = Vec::new();
    let mut push = |label_id: usize, label: &str, score: f32, bbox: [f32; 4], mask: &Mask| {
        let area = mask.pixels.iter().filter(|&&pixel| pixel != 0).count() as u32;
        let score = if score.is_finite() {
            score.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let [left, top, right, bottom] = bbox;
        let (left, right) = (clamp(left, width), clamp(right, width));
        let (top, bottom) = (clamp(top, height), clamp(bottom, height));
        let bbox = [
            left.min(right),
            top.min(bottom),
            right.max(left),
            bottom.max(top),
        ];
        detections.push(Detection {
            label_id,
            label: label.to_owned(),
            score,
            bbox,
            area,
            mask: WireMask {
                x: mask.x,
                y: mask.y,
                width: mask.width,
                height: mask.height,
                pixels_b64: STANDARD.encode(&mask.pixels),
            },
        });
    };
    for lettering in &layout.lettering {
        let (id, label) = match lettering.kind {
            Kind::Text => (0, "text"),
            Kind::Onomatopoeia => (1, "onomatopoeia"),
        };
        push(id, label, lettering.score, lettering.bbox, &lettering.mask);
    }
    for bubble in &layout.bubbles {
        push(2, "bubble", bubble.score, bubble.bbox, &bubble.mask);
    }
    for panel in &layout.panels {
        push(3, "panel", panel.score, panel.bbox, &panel.mask);
    }
    Detections {
        image_width: width,
        image_height: height,
        detections,
    }
}

async fn detect(
    State(state): State<Arc<crate::Server>>,
    headers: HeaderMap,
    multipart: Multipart,
) -> Result<Json<Detections>, Rejected> {
    authorized(&state.token, &headers)?;
    let upload = Upload::read(multipart).await?;
    let bytes = upload
        .image
        .as_deref()
        .ok_or_else(|| Rejected::bad("image is required"))?;
    let image = decode(bytes, "detection")?;
    let text: Option<f32> = upload.parse("text_threshold")?;
    let bubble: Option<f32> = upload.parse("bubble_threshold")?;
    let panel: Option<f32> = upload.parse("panel_threshold")?;
    // The client sends the onomatopoeia threshold itself: its config
    // value, or 1 when onomatopoeia are off, as local `Options` does.
    let onomatopoeia: Option<f32> = upload.parse("onomatopoeia_threshold")?;
    for (name, value) in [
        ("text_threshold", text),
        ("bubble_threshold", bubble),
        ("panel_threshold", panel),
        ("onomatopoeia_threshold", onomatopoeia),
    ] {
        if let Some(value) = value
            && !(value.is_finite() && (0.0..=1.0).contains(&value))
        {
            return Err(Rejected::bad(format!("{name} must be between 0 and 1")));
        }
    }
    let config = DetectorConfig {
        model: detector(upload.model().as_deref())?,
        onomatopoeia: true,
        style: false,
        dilation: None,
        thresholds: Thresholds { text, onomatopoeia },
        remote: None,
    };
    let _lane = lane(&state)?;
    let layout = state
        .pipeline
        .detect(config, &image, text, bubble, panel)
        .await
        .map_err(Rejected::failed)?;
    Ok(Json(wire(&layout)))
}

#[derive(Serialize)]
struct OcrResult {
    id: String,
    text: String,
}

#[derive(Serialize)]
struct Ocr {
    results: Vec<OcrResult>,
}

/// The ids a batch names, once each, as many as its crops.
fn ids(upload: &Upload) -> Call<Vec<String>> {
    let raw = upload
        .text("ids")
        .ok_or_else(|| Rejected::bad("OCR ids are required"))?;
    let ids: Vec<String> = serde_json::from_str(raw)
        .map_err(|error| Rejected::bad(format!("invalid OCR ids: {error}")))?;
    if ids.len() != upload.images.len() {
        return Err(Rejected::bad("OCR id count does not match image count"));
    }
    let mut seen = HashSet::new();
    for id in &ids {
        if id.is_empty() || id.len() > 256 || !seen.insert(id.clone()) {
            return Err(Rejected::bad("OCR ids must be nonempty and unique"));
        }
    }
    Ok(ids)
}

async fn ocr(
    State(state): State<Arc<crate::Server>>,
    headers: HeaderMap,
    multipart: Multipart,
) -> Result<Json<Ocr>, Rejected> {
    authorized(&state.token, &headers)?;
    let upload = Upload::read(multipart).await?;
    if upload.images.is_empty() {
        return Err(Rejected::bad("OCR images are required"));
    }
    let ids = ids(&upload)?;
    let mut crops = Vec::with_capacity(upload.images.len());
    let mut pixels = 0u64;
    for bytes in &upload.images {
        let image = decode(bytes, "OCR crop")?;
        add_pixels(&mut pixels, image.width(), image.height())?;
        crops.push(image);
    }
    let config = RecognizerConfig {
        model: recognizer(upload.model().as_deref())?,
        remote: None,
    };
    let _lane = lane(&state)?;
    let texts = state
        .pipeline
        .recognize(config, &crops)
        .await
        .map_err(Rejected::failed)?;
    if texts.len() != ids.len() {
        return Err(Rejected::bad(format!(
            "OCR returned {} texts for {} crops",
            texts.len(),
            ids.len()
        )));
    }
    Ok(Json(Ocr {
        results: ids
            .into_iter()
            .zip(texts)
            .map(|(id, text)| OcrResult { id, text })
            .collect(),
    }))
}

#[derive(Serialize)]
struct Edits {
    data: Vec<Edit>,
}

#[derive(Serialize)]
struct Edit {
    b64_json: String,
}

/// An RGB PNG's bytes, as the edits client accepts them.
fn png(image: &DynamicImage) -> Vec<u8> {
    let rgb = image.to_rgb8();
    let mut bytes = Vec::new();
    let _ = PngEncoder::new_with_quality(
        &mut Cursor::new(&mut bytes),
        CompressionType::Fast,
        FilterType::NoFilter,
    )
    .write_image(
        rgb.as_raw(),
        rgb.width(),
        rgb.height(),
        ExtendedColorType::Rgb8,
    );
    bytes
}

async fn inpaint(
    State(state): State<Arc<crate::Server>>,
    headers: HeaderMap,
    multipart: Multipart,
) -> Result<Response, Rejected> {
    authorized(&state.token, &headers)?;
    let upload = Upload::read(multipart).await?;
    let image = decode(
        upload
            .image
            .as_deref()
            .ok_or_else(|| Rejected::bad("image is required"))?,
        "inpainting",
    )?;
    let mask = edit_mask(
        upload
            .mask
            .as_deref()
            .ok_or_else(|| Rejected::bad("mask is required"))?,
        image.width(),
        image.height(),
    )?;
    if let Some(n) = upload.parse::<u32>("n")?
        && n != 1
    {
        return Err(Rejected::bad("only one output image is supported"));
    }
    // Accepted, and ignored: a promptless model takes none of them, and
    // the edit models here take their options with their prompt, which
    // this call carries whole.
    let _ = upload.parse::<u32>("steps")?;
    let _ = upload.parse::<f64>("strength")?;
    let _ = upload.parse::<f32>("guidance_scale")?;
    let _ = upload.parse::<i64>("seed")?;
    match upload.text("response_format") {
        None | Some("b64_json") => {}
        Some("url") => {
            return Err(Rejected::bad(
                "response_format=url is not supported; b64_json is returned",
            ));
        }
        Some(other) => {
            return Err(Rejected::bad(format!(
                "unsupported response_format '{other}'"
            )));
        }
    }
    let model = inpainter(upload.model().as_deref())?;
    let prompt = upload
        .text("prompt")
        .map(str::to_owned)
        // The pipeline's own instruction, as a run asks it of an edit
        // model when its request brings no prompt.
        .unwrap_or_else(|| REMOVE_TEXT.to_owned());
    let config = InpainterConfig {
        model,
        ..InpainterConfig::default()
    };
    let rgb = image.to_rgb8();
    let _lane = lane(&state)?;
    let drawn = state
        .pipeline
        .inpaint(config, &rgb, &mask, &prompt)
        .await
        .map_err(Rejected::failed)?;
    // Fitted back to the image's size here as well, as a run fits a
    // drawing to its window: the wire promises the input's dimensions.
    let fitted = match drawn.dimensions() {
        (width, height) if (width, height) == rgb.dimensions() => drawn,
        _ => imageops::resize(
            &drawn,
            rgb.width(),
            rgb.height(),
            imageops::FilterType::Lanczos3,
        ),
    };
    Ok(Json(Edits {
        data: vec![Edit {
            b64_json: STANDARD.encode(png(&DynamicImage::ImageRgb8(fitted))),
        }],
    })
    .into_response())
}

#[cfg(test)]
mod tests {
    use image::{GenericImageView as _, ImageFormat, RgbaImage};

    use super::*;
    use koharu_pipeline::{Bubble, Lettering, Mask as PipelineMask, Panel};

    #[test]
    fn an_alpha_mask_marks_transparent_pixels_for_redraw() {
        // alpha 0 redraws, 255 keeps, 64 redraws (under a half), 200 keeps.
        let mut rgba = RgbaImage::new(4, 1);
        rgba.put_pixel(0, 0, image::Rgba([255, 255, 255, 0]));
        rgba.put_pixel(1, 0, image::Rgba([0, 0, 0, 255]));
        rgba.put_pixel(2, 0, image::Rgba([255, 255, 255, 64]));
        rgba.put_pixel(3, 0, image::Rgba([0, 0, 0, 200]));
        let mut bytes = Vec::new();
        DynamicImage::ImageRgba8(rgba)
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .expect("a png");
        let mask = edit_mask(&bytes, 4, 1).expect("a mask");
        let pixels: Vec<u8> = mask.pixels().map(|pixel| pixel[0]).collect();
        assert_eq!(pixels, vec![255, 0, 255, 0]);
    }

    #[test]
    fn an_opaque_mask_marks_its_light_pixels_for_redraw() {
        let mut gray = GrayImage::new(2, 1);
        gray.put_pixel(0, 0, Luma([200]));
        gray.put_pixel(1, 0, Luma([10]));
        let mut bytes = Vec::new();
        DynamicImage::ImageLuma8(gray)
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .expect("a png");
        let mask = edit_mask(&bytes, 2, 1).expect("a mask");
        assert_eq!(mask.get_pixel(0, 0)[0], 255);
        assert_eq!(mask.get_pixel(1, 0)[0], 0);
    }

    #[test]
    fn a_mask_of_the_wrong_size_is_refused() {
        let mut gray = GrayImage::new(3, 1);
        let mut bytes = Vec::new();
        DynamicImage::ImageLuma8(gray)
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .expect("a png");
        assert!(edit_mask(&bytes, 2, 1).is_err());
    }

    #[test]
    fn a_layout_wires_with_its_mask_areas_and_boxes_inside_the_page() {
        let mask = |x, y, width, height, pixels| PipelineMask {
            x,
            y,
            width,
            height,
            pixels,
        };
        let layout = Layout {
            width: 100,
            height: 80,
            lettering: vec![Lettering {
                kind: Kind::Text,
                score: 0.9,
                bbox: [-5.0, 10.0, 150.0, 70.0],
                mask: mask(1, 2, 2, 2, vec![255, 0, 7, 0]),
                bubble: None,
                panel: None,
                room: None,
            }],
            bubbles: vec![Bubble {
                score: 0.8,
                bbox: [5.0, 5.0, 50.0, 60.0],
                mask: mask(5, 5, 1, 1, vec![1]),
                outline: kurbo::BezPath::new(),
                lettering: vec![],
                panel: None,
            }],
            panels: vec![Panel {
                score: 0.7,
                bbox: [0.0, 0.0, 100.0, 80.0],
                mask: mask(0, 0, 0, 0, vec![]),
            }],
        };
        let wired = wire(&layout);
        assert_eq!(wired.image_width, 100);
        assert_eq!(wired.detections.len(), 3);
        let text = &wired.detections[0];
        assert_eq!(text.label, "text");
        assert_eq!(text.label_id, 0);
        assert_eq!(text.area, 2);
        assert_eq!(text.bbox, [0.0, 10.0, 100.0, 70.0]);
        assert_eq!(text.mask.pixels_b64, STANDARD.encode([255_u8, 0, 7, 0]));
        assert_eq!(wired.detections[1].label, "bubble");
        assert_eq!(wired.detections[2].label, "panel");
        assert_eq!(wired.detections[2].area, 0);
        let value = serde_json::to_value(&wired).expect("wire json");
        assert_eq!(value["detections"][0]["area"], 2);
        assert_eq!(value["detections"][0]["mask"]["width"], 2);
    }

    #[test]
    fn ocr_ids_must_match_the_crops_and_be_unique() {
        let mut upload = Upload {
            fields: [("ids".to_owned(), "[\"a\",\"b\"]".to_owned())]
                .into_iter()
                .collect(),
            images: vec![vec![1], vec![2]],
            ..Upload::default()
        };
        assert_eq!(ids(&upload).expect("ids"), vec!["a", "b"]);
        upload.images.pop();
        assert!(ids(&upload).is_err());
        upload
            .fields
            .insert("ids".to_owned(), "[\"a\",\"a\"]".to_owned());
        upload.images.push(vec![2]);
        assert!(ids(&upload).is_err());
        upload.fields.remove("ids");
        assert!(ids(&upload).is_err());
    }

    #[test]
    fn model_names_resolve_by_id_display_and_client_alias() {
        assert_eq!(detector(None).expect("default"), Detector::default());
        assert_eq!(
            detector(Some("koharu-layout-highres")).expect("kebab"),
            Detector::KoharuLayoutHighres
        );
        assert_eq!(
            detector(Some("Koharu Layout HighRes")).expect("display"),
            Detector::KoharuLayoutHighres
        );
        assert_eq!(
            detector(Some("koharu-layout-rfdetr-seg-2xl")).expect("client"),
            Detector::KoharuLayoutHighres
        );
        assert!(detector(Some("nope")).is_err());
        assert_eq!(
            recognizer(Some("hayai-ocr")).expect("kebab"),
            Recognizer::HayaiOcr
        );
        assert_eq!(
            recognizer(Some("manga-ocr")).expect("alias"),
            Recognizer::MangaOcrAr
        );
        assert_eq!(
            recognizer(Some("PaddleOCR-VL")).expect("display"),
            Recognizer::PaddleOcrVl
        );
        assert_eq!(
            recognizer(Some("paddle-ocr-vl")).expect("serde id"),
            Recognizer::PaddleOcrVl
        );
        assert!(recognizer(Some("whisper")).is_err());
        assert_eq!(inpainter(Some("lama")).expect("kebab"), Inpainter::Lama);
        assert_eq!(
            inpainter(Some("flux3-klein")).expect("serde id"),
            Inpainter::Flux3Klein
        );
        assert_eq!(
            inpainter(Some("flux2-klein")).expect("alias"),
            Inpainter::Flux3Klein
        );
        assert_eq!(
            inpainter(Some("qwen-image")).expect("serde id"),
            Inpainter::QwenImage
        );
        assert_eq!(
            inpainter(Some("ideogram-4.6")).expect("serde id"),
            Inpainter::Ideogram46
        );
        assert_eq!(
            inpainter(Some("FLUX.3 Klein")).expect("display"),
            Inpainter::Flux3Klein
        );
        assert!(inpainter(Some("sd-xl")).is_err());
    }

    #[test]
    fn the_catalog_lists_the_display_names() {
        let value = catalog();
        let ids: Vec<&str> = value["data"]
            .as_array()
            .expect("a list")
            .iter()
            .map(|item| item["id"].as_str().expect("an id"))
            .collect();
        assert!(ids.contains(&"Koharu Layout HighRes"));
        assert!(ids.contains(&"Hayai OCR"));
        assert!(ids.contains(&"LaMa"));
        assert!(ids.contains(&"FLUX.3 Klein"));
    }

    #[test]
    fn ocr_batch_pixels_are_capped() {
        let mut pixels = 0;
        add_pixels(&mut pixels, 8192, 4096).expect("half the cap");
        add_pixels(&mut pixels, 8192, 4096).expect("at the cap");
        let Rejected(status, message) =
            add_pixels(&mut pixels, 8192, 4097).expect_err("over the cap");
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(message.contains("pixel limit"), "{message}");
    }

    #[test]
    fn request_bytes_are_capped_at_the_limit() {
        let mut total = MAX_REQUEST - 1;
        add_to_total(&mut total, 1).expect("at the limit");
        let Rejected(status, message) = add_to_total(&mut total, 1).expect_err("over the limit");
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(message.contains("byte limit"), "{message}");

        let mut total = usize::MAX;
        assert!(add_to_total(&mut total, 1).is_err());
    }
}
