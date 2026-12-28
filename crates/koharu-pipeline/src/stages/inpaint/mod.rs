//! Inpainting: each block's clean-up, the scan redrawn without its
//! lettering under its mask, and a painted area's new raster layer. The fill
//! tiers rebuild what they can; the inpainting model redraws the rest in
//! windows. LaMa's redraw is kept under the mask. An edit model redraws its
//! whole window, and the clean-up or raster keeps it all, shown through the
//! mask, as Photoshop keeps a Generative Fill result whole under its layer
//! mask, so painting or hiding the mask shows more of it.

mod align;
mod flat;
pub(crate) mod model;
mod read;
mod redraw;
mod telea;
mod tone;
mod windows;
mod write;

use std::sync::Arc;

use anyhow::Result;
use image::{GrayImage, RgbImage};
use indoc::indoc;
use koharu_scene::{LayerId, Rect, Tiles};
use serde::{Deserialize, Serialize};
use tokio::runtime::Handle;
use tokio_util::task::AbortOnDropHandle;

pub use self::model::Inpainter;
use self::{
    flat::Fill,
    windows::{Region, Window},
};
use super::{Task, action, key};
use crate::{Area, Onto, PipelineConfig, Stage, stage_remote::RemoteEndpointConfig};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[derive(specta::Type)]
pub struct InpainterConfig {
    /// What cleans pages and the Remove brush's areas.
    pub model: Inpainter,
    /// What Generative Fill's bar picks and keeps for the next fill, as
    /// Photoshop's Generative Fill keeps its own model; a fill brings the one
    /// its bar shows, in `model`'s place for its run.
    pub fill: Inpainter,
    /// What the model is asked when a run brings no prompt of its own, as an
    /// area's can; LaMa, which takes none, ignores it.
    pub prompt: String,
    /// Where redrawing runs remotely, when set, for clean-ups and
    /// Generative Fill's areas alike; the pipeline runs it here
    /// otherwise, and this setting does nothing in a whole-run remote
    /// run, which runs its own stages on its models.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<RemoteEndpointConfig>,
}

impl Default for InpainterConfig {
    fn default() -> Self {
        Self {
            model: Inpainter::default(),
            // A fill draws what its prompt asks, which LaMa, the clean-up's
            // default, can't.
            fill: Inpainter::Flux3Klein,
            // An instruction, which Qwen-Image's edits read best. FLUX.3's
            // edits removed as much lettering with it as with a caption of the
            // result on seven page windows, and one sound effect less of seven
            // over busy art.
            prompt: indoc! {"
                Remove all the text, including dialogue, sound effects, and handwritten notes.
                Leave speech bubbles empty and keep everything else exactly the same."}
            .to_owned(),
            remote: None,
        }
    }
}

/// A painted area to inpaint, its own prompt, and where its result goes.
pub(crate) struct AreaWork {
    pub(crate) area: Area,
    pub(crate) prompt: Option<String>,
    pub(crate) onto: Onto,
}

/// The prompt a run asks and the layer name an area takes: the area's own
/// prompt when it carries one, else the section's prompt and an empty name.
fn wording(own: Option<String>, configured: &str) -> (String, String) {
    let name = own.clone().unwrap_or_default();
    let prompt = own.unwrap_or_else(|| configured.to_owned());
    (name, prompt)
}

/// A page's scan as it's being filled, and what the model redraws in it.
struct Work {
    image: RgbImage,
    /// What the model redraws, with the letterings the run leaves, over the
    /// page.
    mask: GrayImage,
    regions: Vec<Region>,
    target: Target,
    /// Each window an edit model redrew, whole, as it drew it.
    windows: Vec<(Window, RgbImage)>,
}

enum Target {
    Blocks(Vec<Cleanup>),
    /// The area's rectangle and its mask over it.
    Area {
        rect: Rect,
        mask: GrayImage,
    },
}

/// A block's clean-up: its grown mask over `rect`, the clean-up's tiles now,
/// and whether the model redraws it.
struct Cleanup {
    block: LayerId,
    cleanup: LayerId,
    old: Tiles,
    rect: Rect,
    mask: GrayImage,
    /// The tier that filled it, or `None` when the model redraws any of it.
    fill: Option<Fill>,
    /// Its region, when the model redraws any of it.
    region: Option<usize>,
}

/// Reads what the run inpaints, redraws it on the GPU, and writes the
/// clean-ups or the area's layer.
pub(crate) async fn inpaint(
    task: &Task,
    config: &PipelineConfig,
    area: Option<Arc<AreaWork>>,
) -> Result<()> {
    let member = &task.members[0];
    let (reader, painted) = (member.clone(), area.clone());
    let work = tokio::task::spawn_blocking(move || {
        let _span =
            tracing::info_span!("read", stage = %Stage::Inpaint, page = reader.index + 1).entered();
        match &painted {
            Some(area) => read::area(&reader, &area.area),
            None => read::blocks(&reader),
        }
    })
    .await??;
    let Some(work) = work else {
        return Ok(());
    };
    let model = config.inpainter.model;
    // An area's own prompt names its layer, as Photoshop names a Generative
    // Fill's layer after its prompt.
    let onto = area.as_ref().map_or(Onto::New, |area| area.onto);
    let own = area.and_then(|area| area.prompt.clone());
    let (name, prompt) = wording(own, &config.inpainter.prompt);
    let asked = prompt.clone();
    // A remote inpainter redraws window by window at its endpoint, for
    // Generative Fill's areas as for clean-ups alike, whose model this
    // endpoint also serves — on a blocking thread, as `read` runs here,
    // with no GPU turn. Like the local path, it needs no model when the
    // fill tiers rebuilt all of.
    let work = match &config.inpainter.remote {
        Some(remote) if !work.regions.is_empty() => {
            task.started(&[member]);
            let painted = model::Painted::new(remote.clone(), model);
            let cancel = member.cancel.clone();
            tokio::task::spawn_blocking(move || redraw::windows(work, &painted, &asked, &cancel))
                .await??
        }
        Some(_) => work,
        None => {
            let key = key(Stage::Inpaint, config).expect("an inpainter is Koharu's");
            let (cancel, runtime) = (member.cancel.clone(), Handle::current());
            task.inference(&[member], move |models| {
                // What the fill tiers rebuilt all of needs no model.
                if work.regions.is_empty() {
                    return Ok(work);
                }
                let inpainter = models.get(&key, |device| model::load(model, device))?;
                // Stop ends the redraw under way as well as the windows after it.
                let _stop = inpainter.canceller().map(|canceller| {
                    let cancel = cancel.clone();
                    AbortOnDropHandle::new(runtime.spawn(async move {
                        cancel.cancelled().await;
                        canceller.cancel();
                    }))
                });
                redraw::windows(work, inpainter.as_ref(), &asked, &cancel)
            })
            .await?
        }
    };
    let page = member.page;
    let parameters = (!prompt.trim().is_empty()).then(|| serde_json::json!({"prompt": prompt}));
    let made = action("c2pa.created", &model.to_string(), parameters);
    member
        .apply(Stage::Inpaint, move |session| {
            write::ops(session, page, work, onto, &made, &name)
        })
        .await
}

/// The page pixels `mask`, over `rect`, sets.
fn masked(rect: Rect, mask: &GrayImage) -> impl Iterator<Item = (u32, u32)> + '_ {
    let (x0, y0) = (rect.x as u32, rect.y as u32);
    mask.enumerate_pixels()
        .filter(|(_, _, pixel)| pixel.0[0] != 0)
        .map(move |(x, y, _)| (x0 + x, y0 + y))
}

/// Whether the page pixel at `x`, `y` is in `rect`.
fn inside(rect: Rect, x: u32, y: u32) -> bool {
    let (x, y) = (i64::from(x), i64::from(y));
    (i64::from(rect.x)..i64::from(rect.x) + i64::from(rect.width)).contains(&x)
        && (i64::from(rect.y)..i64::from(rect.y) + i64::from(rect.height)).contains(&y)
}

#[cfg(test)]
mod tests {
    use std::{io::Cursor, sync::Arc};

    use anyhow::{Context as _, Result};
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use image::{ImageFormat, Rgb};
    use koharu_scene::{Edit, Hash, Op, PageId, Session};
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

    fn png(image: &RgbImage) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        image.write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)?;
        Ok(bytes)
    }

    fn project(
        scan: &RgbImage,
        mask: Rect,
        pixels: &[u8],
    ) -> Result<(tempfile::TempDir, Session, PageId)> {
        let dir = tempfile::tempdir()?;
        let mut session =
            Session::create(dir.path().join("test.khr"), koharu_scene::Meta::default())?;
        let scan = png(scan)?;
        let mut ops: Vec<Op> = vec![Op::AddFile {
            bytes: scan.clone(),
        }];
        let mut page_ops: Vec<Op> = serde_json::from_value(json!([
            {
                "op": "add_page",
                "id": "$p",
                "index": 0,
                "background": Hash::of(&scan),
            },
            {
                "op": "add_layer",
                "id": "$b",
                "page": "$p",
                "index": 0,
                "layer": {"kind": "block", "source": {}},
            },
            {
                "op": "write_pixels",
                "layer": "$b.mask",
                "rect": mask,
                "pixels": pixels,
            },
        ]))?;
        ops.append(&mut page_ops);
        let change = session.apply(Edit {
            label: "test".to_owned(),
            ops,
        })?;
        Ok((dir, session, change.pages.added[0]))
    }

    fn checker_scan() -> RgbImage {
        RgbImage::from_fn(64, 64, |x, y| {
            if (x + y) % 2 == 0 {
                Rgb([255, 255, 255])
            } else {
                Rgb([0, 0, 0])
            }
        })
    }

    fn stage_task(session: Arc<Mutex<Session>>, page: PageId, events: Events) -> Task {
        let run = RunId(0);
        Task {
            stage: Stage::Inpaint,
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
                stage: Stage::Inpaint,
            },
            gpu: Gpu::spawn(tokio::runtime::Handle::current()),
            events,
        }
    }

    #[test]
    fn an_areas_prompt_takes_precedence_over_the_sections() {
        assert_eq!(
            wording(Some("own prompt".to_owned()), "section prompt"),
            ("own prompt".to_owned(), "own prompt".to_owned())
        );
        assert_eq!(
            wording(None, "section prompt"),
            (String::new(), "section prompt".to_owned())
        );
        assert_eq!(
            wording(Some(String::new()), "section prompt"),
            (String::new(), String::new())
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn remote_inpaint_redraws_through_the_edits_endpoint_with_prompt() -> Result<()> {
        koharu_config::secrets::from_environment();
        let scan = checker_scan();
        let scan_png = png(&scan)?;
        let reply = json!({
            "data": [{"b64_json": STANDARD.encode(&scan_png)}]
        });
        let server = mock_server("application/json", serde_json::to_vec(&reply)?).await;
        let rect = Rect {
            x: 20,
            y: 20,
            width: 16,
            height: 16,
        };
        let pixels = vec![255u8; 16 * 16];
        let (_dir, session, page) = project(&scan, rect, &pixels)?;
        let session = Arc::new(Mutex::new(session));
        let events = Events::new();
        let task = stage_task(Arc::clone(&session), page, events.clone());
        let config = PipelineConfig {
            inpainter: InpainterConfig {
                model: Inpainter::Flux3Klein,
                prompt: "configured prompt".to_owned(),
                remote: Some(RemoteEndpointConfig {
                    base_url: server.base_url.clone(),
                    model: None,
                }),
                ..InpainterConfig::default()
            },
            ..PipelineConfig::default()
        };
        assert!(
            key(Stage::Inpaint, &config).is_none(),
            "a remote inpainter takes no GPU turn"
        );
        tokio::time::timeout(
            std::time::Duration::from_secs(20),
            inpaint(&task, &config, None),
        )
        .await
        .context("remote inpaint timed out")??;

        let requests = server.requests.lock();
        assert_eq!(requests.len(), 1, "one edits request");
        let (head, body) = &requests[0];
        let line = head.lines().next().context("a request line")?;
        assert_eq!(
            line.split_whitespace().nth(1),
            Some("/v1/images/edits"),
            "{line}"
        );
        assert_eq!(form_field(body, "model").as_deref(), Some("flux3-klein"));
        assert_eq!(
            form_field(body, "prompt").as_deref(),
            Some("configured prompt")
        );
        assert_eq!(form_field(body, "n").as_deref(), Some("1"));
        assert_eq!(form_field(body, "size").as_deref(), Some("64x64"));

        let started = events
            .told()
            .into_iter()
            .filter(|event| {
                matches!(
                    event,
                    Event::Started {
                        stage: Stage::Inpaint,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(started, 1, "remote inpaint tells started once");

        let session = session.lock();
        let project = session.project();
        let blocks = project.blocks(page)?;
        let layer = project.layer(blocks[0].0)?;
        let action = layer
            .attributes
            .get("c2pa")
            .and_then(|namespace| namespace.get("inpainting"))
            .context("an inpainting action")?;
        assert_eq!(
            action["softwareAgent"]["name"].as_str(),
            Some("FLUX.3 Klein")
        );
        assert_eq!(
            action["parameters"]["prompt"].as_str(),
            Some("configured prompt")
        );
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn remote_inpaint_omits_the_prompt_for_a_promptless_model() -> Result<()> {
        koharu_config::secrets::from_environment();
        let scan = checker_scan();
        let scan_png = png(&scan)?;
        let reply = json!({
            "data": [{"b64_json": STANDARD.encode(&scan_png)}]
        });
        let server = mock_server("application/json", serde_json::to_vec(&reply)?).await;
        let rect = Rect {
            x: 20,
            y: 20,
            width: 16,
            height: 16,
        };
        let pixels = vec![255u8; 16 * 16];
        let (_dir, session, page) = project(&scan, rect, &pixels)?;
        let session = Arc::new(Mutex::new(session));
        let events = Events::new();
        let task = stage_task(Arc::clone(&session), page, events);
        let config = PipelineConfig {
            inpainter: InpainterConfig {
                model: Inpainter::Lama,
                prompt: "configured prompt".to_owned(),
                remote: Some(RemoteEndpointConfig {
                    base_url: server.base_url.clone(),
                    model: None,
                }),
                ..InpainterConfig::default()
            },
            ..PipelineConfig::default()
        };
        tokio::time::timeout(
            std::time::Duration::from_secs(20),
            inpaint(&task, &config, None),
        )
        .await
        .context("remote inpaint timed out")??;

        let requests = server.requests.lock();
        assert_eq!(requests.len(), 1, "one edits request");
        let (head, body) = &requests[0];
        let line = head.lines().next().context("a request line")?;
        assert_eq!(
            line.split_whitespace().nth(1),
            Some("/v1/images/edits"),
            "{line}"
        );
        assert_eq!(form_field(body, "model").as_deref(), Some("lama"));
        assert_eq!(form_field(body, "prompt"), None, "LaMa takes no prompt");
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn remote_inpaint_skips_the_endpoint_when_fill_tiers_rebuilt_the_block() -> Result<()> {
        koharu_config::secrets::from_environment();
        let scan = RgbImage::from_pixel(64, 64, Rgb([255, 255, 255]));
        let scan_png = png(&scan)?;
        let reply = json!({
            "data": [{"b64_json": STANDARD.encode(&scan_png)}]
        });
        let server = mock_server("application/json", serde_json::to_vec(&reply)?).await;
        let rect = Rect {
            x: 20,
            y: 20,
            width: 16,
            height: 16,
        };
        let pixels = vec![255u8; 16 * 16];
        let (_dir, session, page) = project(&scan, rect, &pixels)?;
        let session = Arc::new(Mutex::new(session));
        let events = Events::new();
        let task = stage_task(Arc::clone(&session), page, events);
        let config = PipelineConfig {
            inpainter: InpainterConfig {
                model: Inpainter::Flux3Klein,
                remote: Some(RemoteEndpointConfig {
                    base_url: server.base_url.clone(),
                    model: None,
                }),
                ..InpainterConfig::default()
            },
            ..PipelineConfig::default()
        };
        assert!(key(Stage::Inpaint, &config).is_none());
        tokio::time::timeout(
            std::time::Duration::from_secs(20),
            inpaint(&task, &config, None),
        )
        .await
        .context("remote inpaint timed out")??;

        assert!(
            server.requests.lock().is_empty(),
            "a filled block must not call the endpoint"
        );
        let session = session.lock();
        let project = session.project();
        let blocks = project.blocks(page)?;
        let layer = project.layer(blocks[0].0)?;
        let action = layer
            .attributes
            .get("c2pa")
            .and_then(|namespace| namespace.get("inpainting"))
            .context("a fill action")?;
        assert_eq!(
            action["parameters"]["fill"].as_str(),
            Some("color"),
            "{action}"
        );
        Ok(())
    }
}
