//! Detection: the page's panels, balloons, and blocks in reading order, in
//! place of the ones there, whoever made them. A block gets its source's
//! frame, tilt, and direction, and its mask.

mod layers;
pub(crate) mod model;
mod tree;

use std::collections::BTreeMap;

use koharu_ml::koharu_layout_highres::{Layout, Options, Typography};
use koharu_ml::yuzumarker_font_detection::Kernel;
use koharu_scene::{Content, Layer, Op, PageId, Project, locked_inside};
use kurbo::Rect;
use rayon::prelude::*;
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};

pub use self::model::Detector;
use super::{Failed, Task};
use crate::{
    PipelineConfig, Stage,
    gpu::Key,
    stage_remote::{self, RemoteEndpointConfig},
};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[derive(specta::Type)]
pub struct DetectorConfig {
    pub model: Detector,
    /// Whether onomatopoeia get blocks, as text does.
    pub onomatopoeia: bool,
    /// Whether YuzuMarker.FontDetection reads each lettering's style, which
    /// placement letters its translation in; antique without it.
    pub style: bool,
    /// How far a block's mask reaches past its glyphs, in pixels, or a few.
    pub dilation: Option<u8>,
    pub thresholds: Thresholds,
    /// Where detection runs remotely, when set; the pipeline runs it
    /// here otherwise, and this setting does nothing in a whole-run
    /// remote run, which runs its own stages on its models.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<RemoteEndpointConfig>,
}

/// Each lettering class's lowest confidence a detection keeps, from 0 to 1,
/// or the model's own. Balloons and panels keep the model's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[derive(specta::Type)]
pub struct Thresholds {
    #[serde(deserialize_with = "threshold")]
    #[specta(type = Option<f32>)]
    pub text: Option<f32>,
    #[serde(deserialize_with = "threshold")]
    #[specta(type = Option<f32>)]
    pub onomatopoeia: Option<f32>,
}

fn threshold<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<f32>, D::Error> {
    let threshold = Option::<f32>::deserialize(deserializer)?;
    match threshold {
        Some(value) if !(0.0..=1.0).contains(&value) => Err(D::Error::custom(format!(
            "a detection threshold of {value} isn't between 0 and 1"
        ))),
        _ => Ok(threshold),
    }
}

/// What detection records of a layer in its `koharu` namespace: its score,
/// and how likely each kernel is to be its face and its glyph stroke over
/// its size, which placement picks its style by. A block found before
/// kernels were read has neither, and one found without the font model no
/// kernels.
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Detection {
    pub(crate) score: f32,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) kernels: BTreeMap<Kernel, f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) stroke: Option<f64>,
}

/// The detector's id as the remote service names its model.
fn model_name(model: Detector) -> String {
    match model {
        Detector::KoharuLayoutHighres => "koharu-layout-highres".to_owned(),
    }
}

pub(crate) async fn detect(task: &Task, config: &PipelineConfig) -> anyhow::Result<()> {
    let member = &task.members[0];
    let read = member.clone();
    let scan = tokio::task::spawn_blocking(move || {
        let _span =
            tracing::info_span!("read", stage = %Stage::Detect, page = read.index + 1).entered();
        read.scan()
    })
    .await??;
    let Some((_, scan)) = scan else {
        return Ok(());
    };
    let config = config.detector.clone();
    let page = member.page;
    let name = config.model.to_string();
    // What both paths produce: the scan, the detections, and whether the
    // local font model reads them. A remote endpoint has no font model,
    // so its lettering's kernels stay empty, as a local run without
    // `style`.
    let detected = match &config.remote {
        Some(remote) => {
            // No GPU turn: the scheduler admits a stage with no local
            // model straight away, like a hosted translation.
            task.started(&[member]);
            let endpoint = remote.clone();
            let image = (*scan).clone();
            let detected = stage_remote::detect(
                &endpoint,
                &image,
                &model_name(config.model),
                config.thresholds.text,
                config.onomatopoeia,
                config.thresholds.onomatopoeia,
            )
            .await;
            match detected {
                Ok(detected) => Ok((scan, detected, false)),
                Err(error) => Err(Failed(error)),
            }?
        }
        None => {
            let key = Key {
                stage: Stage::Detect,
                name: match config.style {
                    true => format!("{} reading styles", config.model),
                    false => config.model.to_string(),
                },
            };
            let options = Options {
                text: config.thresholds.text,
                // The model keeps scores above a threshold, and none is above 1.
                onomatopoeia: match config.onomatopoeia {
                    true => config.thresholds.onomatopoeia,
                    false => Some(1.0),
                },
                ..Options::default()
            };
            let loading = key.clone();
            let style = config.style;
            let model = config.model;
            let (scan, detected) = task
                .inference(&[member], move |models| {
                    let (detector, _) =
                        models.get(&loading, |device| model::load(model, style, device))?;
                    let detected = detector.inference(&scan, &options)?;
                    Ok((scan, detected))
                })
                .await?;
            (scan, detected, style)
        }
    };
    let (scan, detected, style) = detected;
    let dilation = config.dilation;
    let (layout, typography, masks, crops) = tokio::task::spawn_blocking(move || {
        let pixels = scan.to_rgb8();
        let layout = {
            let _span = tracing::info_span!("layout").entered();
            detected.layout(&pixels)
        };
        let _span = tracing::info_span!("typography").entered();
        let typography: Vec<Option<Typography>> = layout
            .lettering
            .par_iter()
            .map(|lettering| lettering.typography(&pixels))
            .collect();
        let masks = layers::masks(&layout, &typography, dilation);
        let crops = style.then(|| layers::crops(&layout, &pixels));
        (layout, typography, masks, crops)
    })
    .await?;
    let letterings = layout.lettering.len();
    let kernels = match crops {
        None => vec![None; letterings],
        Some(crops) => {
            let key = Key {
                stage: Stage::Detect,
                name: match config.style {
                    true => format!("{} reading styles", config.model),
                    false => config.model.to_string(),
                },
            };
            let model = config.model;
            let style = config.style;
            task.inference(&[member], move |models| {
                let (_, fonts) = models.get(&key, |device| model::load(model, style, device))?;
                let fonts = fonts.as_ref().expect("reading fonts loads the font model");
                let (at, crops): (Vec<usize>, Vec<_>) = crops.into_iter().unzip();
                let _span = tracing::info_span!("fonts", crops = crops.len()).entered();
                // Each lettering's readings, one a crop, averaged.
                let mut sums: Vec<Option<(layers::Kernels, f32)>> = vec![None; letterings];
                for (at, read) in at.into_iter().zip(fonts.inference(&crops)?) {
                    let (sum, count) = sums[at].get_or_insert_with(Default::default);
                    for (kernel, probability) in read {
                        *sum.entry(kernel).or_default() += probability;
                    }
                    *count += 1.0;
                }
                Ok(sums
                    .into_iter()
                    .map(|sum| {
                        sum.map(|(sum, count)| {
                            sum.into_iter()
                                .map(|(kernel, total)| (kernel, total / count))
                                .collect()
                        })
                    })
                    .collect::<Vec<_>>())
            })
            .await?
        }
    };
    member
        .apply(Stage::Detect, move |session| {
            let project = session.project();
            ops(&project, page, &layout, &typography, &kernels, masks, &name)
        })
        .await
}

/// The ops putting the layout's parts in place of the page's, but the blocks
/// kept, whose lettering takes no second one. They go where the page's first
/// part is, over what lay under its texts, or on a page with none, over its
/// bottom raster, which repairs to the scan are painted on.
fn ops(
    project: &Project,
    page: PageId,
    layout: &Layout,
    typography: &[Option<Typography>],
    kernels: &[Option<layers::Kernels>],
    masks: Vec<Option<layers::Grown>>,
    model: &str,
) -> anyhow::Result<Vec<Op>> {
    let Ok(found) = project.page(page) else {
        return Ok(Vec::new());
    };
    let mut ops = Vec::new();
    removals(&found.layers, &mut ops);
    let kept = kept(project, page);
    let at = (found.layers.iter().position(is_part))
        .unwrap_or_else(|| usize::from(found.bottom_raster().is_some()));
    ops.extend(layers::additions(
        layout,
        typography,
        kernels,
        masks,
        &kept,
        (page, at),
        model,
    )?);
    Ok(ops)
}

/// The boxes of the blocks `removals` leaves on the page: the locked ones and
/// those in a locked layer.
fn kept(project: &Project, page: PageId) -> Vec<Rect> {
    project
        .blocks(page)
        .unwrap_or_default()
        .into_iter()
        .filter(|(id, _)| project.locked_at(*id).is_some())
        .filter_map(|(_, block)| block.source.bounds())
        .collect()
}

/// Removes the page's panels, balloons, and blocks, each with what's inside
/// it, but a locked one, which the user keeps. One holding a locked layer
/// stays, as the scene removes no layer with a lock inside, and the panels,
/// balloons, and blocks in it go.
fn removals(layers: &[Layer], ops: &mut Vec<Op>) {
    for layer in layers.iter().filter(|layer| !layer.locked) {
        if is_part(layer) && locked_inside(layer).is_none() {
            ops.push(Op::RemoveLayer {
                layer: layer.id.into(),
            });
        } else {
            removals(&layer.children, ops);
        }
    }
}

/// Whether `layer` is a part of the page as detection finds them.
fn is_part(layer: &Layer) -> bool {
    matches!(
        layer.content,
        Content::Panel(_) | Content::Balloon(_) | Content::Block(_)
    )
}

#[cfg(test)]
mod tests {
    use std::{io::Cursor, sync::Arc};

    use anyhow::{Context as _, Result, bail};
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use image::{ImageFormat, Rgb, RgbImage};
    use koharu_ml::koharu_layout_highres::{Kind, Lettering, Mask};
    use koharu_scene::{Edit, Hash, LayerId, Op, Session};
    use parking_lot::Mutex;
    use petgraph::stable_graph::NodeIndex;
    use serde_json::json;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::{
        Event, RunId,
        event::Events,
        gpu::Gpu,
        scheduler::{Mode, Priority},
        stages::Member,
    };

    /// The new parts go over the bottom raster, where the old ones were.
    #[test]
    fn detecting_again_keeps_a_locked_block_and_adds_no_second() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut session =
            Session::create(dir.path().join("test.khr"), koharu_scene::Meta::default())?;
        let outline = "M0 0 L200 0 L200 160 L0 160 Z";
        let block = |x: f64, locked: bool| {
            json!({"kind": "block", "locked": locked, "source": {"frame": {"box": {
                "bounds": {"x": x, "y": 20.0, "width": 40.0, "height": 120.0},
            }}}})
        };
        session.apply(Edit {
            label: "test".to_owned(),
            ops: serde_json::from_value(json!([
                {"op": "add_page", "id": "$p", "index": 0, "size": {"width": 400, "height": 400}},
                {"op": "add_layer", "page": "$p", "index": 0, "layer": {"kind": "raster"}},
                {"op": "add_layer", "id": "$panel", "page": "$p", "index": 1,
                    "layer": {"kind": "panel", "outline": outline}},
                {"op": "add_layer", "id": "$balloon", "page": "$p", "parent": "$panel", "index": 0,
                    "layer": {"kind": "balloon", "outline": outline}},
                {"op": "add_layer", "page": "$p", "parent": "$balloon", "index": 0,
                    "layer": block(20.0, true)},
                {"op": "add_layer", "page": "$p", "parent": "$balloon", "index": 1,
                    "layer": block(80.0, false)},
            ]))?,
        })?;
        let blocks = |project: &Project, page| -> Result<Vec<LayerId>> {
            let blocks = project.blocks(page)?;
            Ok(blocks.into_iter().map(|(id, _)| id).collect())
        };
        let project = session.project();
        let page = project.pages().next().context("a page")?.id;
        let &[kept, beside] = &blocks(&project, page)?[..] else {
            bail!("two blocks");
        };
        // Both letterings, found again where they were.
        let lettering = |x: f32| Lettering {
            kind: Kind::Text,
            score: 0.9,
            bbox: [x, 20.0, x + 40.0, 140.0],
            mask: Mask {
                x: 0,
                y: 0,
                width: 0,
                height: 0,
                pixels: Vec::new(),
            },
            bubble: None,
            panel: None,
            room: None,
        };
        let layout = Layout {
            width: 400,
            height: 400,
            lettering: vec![lettering(20.0), lettering(80.0)],
            bubbles: Vec::new(),
            panels: Vec::new(),
        };
        let masks = layers::masks(&layout, &[None, None], None);
        let ops = ops(
            &project,
            page,
            &layout,
            &[None, None],
            &[None, None],
            masks,
            "test",
        )?;
        session.apply(Edit {
            label: "detect".to_owned(),
            ops,
        })?;
        let found = blocks(&session.project(), page)?;
        assert_eq!(found.len(), 2);
        assert!(found.contains(&kept) && !found.contains(&beside));
        assert!(session.project().page(page)?.bottom_raster().is_some());
        Ok(())
    }

    fn form_field(body: &[u8], name: &str) -> Option<String> {
        let text = String::from_utf8_lossy(body);
        let marker = format!("name=\"{name}\"");
        let start = text.find(marker.as_str())? + marker.len();
        let rest = &text[start..];
        let value = rest.split_once("\r\n\r\n")?.1;
        let end = value.find("\r\n--").unwrap_or(value.len());
        Some(value[..end].to_owned())
    }

    fn decode_chunked(mut raw: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        while let Some(line_end) = raw.windows(2).position(|window| window == b"\r\n") {
            let line = String::from_utf8_lossy(&raw[..line_end]);
            let size =
                usize::from_str_radix(line.trim().split(';').next().unwrap_or(""), 16).unwrap_or(0);
            raw = &raw[line_end + 2..];
            if size == 0 || raw.len() < size {
                break;
            }
            out.extend_from_slice(&raw[..size]);
            raw = &raw[size..];
            if raw.starts_with(b"\r\n") {
                raw = &raw[2..];
            }
        }
        out
    }

    async fn read_request(stream: &mut tokio::net::TcpStream) -> (String, Vec<u8>) {
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 4096];
        let header_end = loop {
            let read = stream.read(&mut chunk).await.expect("a request");
            assert!(read > 0, "the request closed before its headers");
            buffer.extend_from_slice(&chunk[..read]);
            if let Some(at) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                break at;
            }
        };
        let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
        let mut body = buffer[header_end + 4..].to_vec();
        let length = head.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            if name.trim().eq_ignore_ascii_case("content-length") {
                value.trim().parse::<usize>().ok()
            } else {
                None
            }
        });
        match length {
            Some(length) => {
                while body.len() < length {
                    let read = stream.read(&mut chunk).await.expect("a request body");
                    if read == 0 {
                        break;
                    }
                    body.extend_from_slice(&chunk[..read]);
                }
                body.truncate(length);
            }
            None => {
                while !body.ends_with(b"0\r\n\r\n") {
                    let read = stream.read(&mut chunk).await.expect("a request body");
                    if read == 0 {
                        break;
                    }
                    body.extend_from_slice(&chunk[..read]);
                }
                body = decode_chunked(&body);
            }
        }
        (head, body)
    }

    type RecordedRequests = Arc<Mutex<Vec<(String, Vec<u8>)>>>;

    struct MockServer {
        base_url: String,
        requests: RecordedRequests,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for MockServer {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    async fn mock_server(content_type: &'static str, body: Vec<u8>) -> MockServer {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a port");
        let address = listener.local_addr().expect("an address");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let (head, request_body) = read_request(&mut stream).await;
                recorded.lock().push((head, request_body));
                let response_head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(response_head.as_bytes()).await;
                let _ = stream.write_all(&body).await;
                let _ = stream.shutdown().await;
            }
        });
        MockServer {
            base_url: format!("http://{address}"),
            requests,
            task,
        }
    }

    fn scanned_project() -> Result<(tempfile::TempDir, Session, koharu_scene::PageId)> {
        let dir = tempfile::tempdir()?;
        let mut session =
            Session::create(dir.path().join("test.khr"), koharu_scene::Meta::default())?;
        let mut image = RgbImage::from_pixel(64, 64, Rgb([255, 255, 255]));
        for y in 20..36 {
            for x in 20..36 {
                image.put_pixel(x, y, Rgb([0, 0, 0]));
            }
        }
        let mut scan = Vec::new();
        image.write_to(&mut Cursor::new(&mut scan), ImageFormat::Png)?;
        let mut ops = vec![serde_json::from_value::<Op>(json!({
            "op": "add_page",
            "id": "$p",
            "index": 0,
            "background": Hash::of(&scan),
        }))?];
        ops.insert(0, Op::AddFile { bytes: scan });
        let change = session.apply(Edit {
            label: "test".to_owned(),
            ops,
        })?;
        Ok((dir, session, change.pages.added[0]))
    }

    fn stage_task(
        session: Arc<Mutex<Session>>,
        page: koharu_scene::PageId,
        events: Events,
    ) -> Task {
        let run = RunId(0);
        Task {
            stage: Stage::Detect,
            members: vec![Member {
                run,
                job: NodeIndex::new(0),
                page,
                index: 0,
                blocks: None,
                session,
                cancel: CancellationToken::new(),
                started: Default::default(),
            }],
            priority: Priority {
                mode: Mode::Interactive,
                run,
                page: 0,
                stage: Stage::Detect,
            },
            gpu: Gpu::spawn(tokio::runtime::Handle::current()),
            events,
        }
    }

    /// A remote detection leaves the font model out even with `style` on,
    /// keeps the lettering's kernels empty, and tells the app it started.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn remote_detection_skips_local_font_style_and_tells_started() -> Result<()> {
        koharu_config::secrets::from_environment();
        let detection = json!({
            "image_width": 64,
            "image_height": 64,
            "detections": [{
                "label": "text",
                "score": 0.9,
                "bbox": [18.0, 18.0, 38.0, 38.0],
                "mask": {
                    "x": 20,
                    "y": 20,
                    "width": 16,
                    "height": 16,
                    "pixels_b64": STANDARD.encode(vec![255u8; 16 * 16])
                }
            }]
        });
        let server = mock_server("application/json", serde_json::to_vec(&detection)?).await;
        let (_dir, session, page) = scanned_project()?;
        let session = Arc::new(Mutex::new(session));
        let events = Events::new();
        let task = stage_task(Arc::clone(&session), page, events.clone());
        let config = PipelineConfig {
            detector: DetectorConfig {
                style: true,
                onomatopoeia: false,
                thresholds: Thresholds {
                    text: Some(0.4),
                    onomatopoeia: None,
                },
                remote: Some(RemoteEndpointConfig {
                    base_url: server.base_url.clone(),
                    model: None,
                }),
                ..DetectorConfig::default()
            },
            ..PipelineConfig::default()
        };
        assert!(
            crate::stages::key(Stage::Detect, &config).is_none(),
            "a remote detector takes no GPU turn"
        );
        tokio::time::timeout(std::time::Duration::from_secs(20), detect(&task, &config))
            .await
            .context("remote detection timed out")??;

        let requests = server.requests.lock();
        assert_eq!(requests.len(), 1, "one detect request");
        let (head, body) = &requests[0];
        let line = head.lines().next().context("a request line")?;
        assert_eq!(line.split_whitespace().nth(1), Some("/v1/detect"), "{line}");
        assert_eq!(
            form_field(body, "model").as_deref(),
            Some("koharu-layout-highres")
        );
        assert_eq!(form_field(body, "text_threshold").as_deref(), Some("0.4"));
        assert_eq!(
            form_field(body, "onomatopoeia_threshold").as_deref(),
            Some("1")
        );

        let started: Vec<_> = events
            .told()
            .into_iter()
            .filter(|event| {
                matches!(
                    event,
                    Event::Started {
                        stage: Stage::Detect,
                        ..
                    }
                )
            })
            .collect();
        assert_eq!(started.len(), 1, "the remote stage tells started once");
        match &started[0] {
            Event::Started {
                run,
                page: at,
                stage,
            } => {
                assert_eq!(*run, RunId(0));
                assert_eq!(*at, page);
                assert_eq!(*stage, Stage::Detect);
            }
            other => bail!("unexpected event {other:?}"),
        }

        let session = session.lock();
        let project = session.project();
        let blocks = project.blocks(page)?;
        assert_eq!(blocks.len(), 1, "the remote detection makes one block");
        let layer = project.layer(blocks[0].0)?;
        let detection = layer
            .attributes
            .get("koharu")
            .and_then(|attributes| attributes.get("detection"))
            .context("a koharu detection attribute")?;
        assert!(
            detection.get("kernels").is_none(),
            "remote detection leaves kernels empty: {detection}"
        );
        let action = layer
            .attributes
            .get("c2pa")
            .and_then(|attributes| attributes.get("detection"))
            .context("a c2pa detection action")?;
        assert!(
            action.get("parameters").is_none(),
            "the font model didn't run: {action}"
        );
        Ok(())
    }
}
