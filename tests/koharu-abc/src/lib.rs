//! Shared harness for the koharu-abc end-to-end suite.
//!
//! The tests drive the real pipeline and the real processing server over
//! loopback HTTP. A mock inference service answers the per-stage wire, so a
//! run can exercise remote detection, recognition, and inpainting without
//! loading any model weights.

use std::{
    sync::{Arc, OnceLock},
    time::Duration,
};

use anyhow::{Context as _, Result};
use axum::{
    Json, Router,
    extract::{FromRequest, Multipart, Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{ImageFormat, Rgb, RgbImage};
use koharu_pipeline::{
    Event, Pipeline, PipelineConfig, Request as RunRequest, RunId, Stage, Target,
};
use koharu_scene::{Edit, Hash, Meta, Op, PageId, Session};
use parking_lot::Mutex;
use serde_json::{Value, json};
use tempfile::TempDir;

/// The per-stage token the desktop reads from its secret store.
pub const DETECTION_TOKEN: &str = "koharu-abc-e2e-detection";
pub const OCR_TOKEN: &str = "koharu-abc-e2e-ocr";
pub const INPAINTING_TOKEN: &str = "koharu-abc-e2e-inpainting";
/// The token a whole run sends to the processing server.
pub const SERVER_TOKEN: &str = "koharu-abc-e2e-server";

const DETECT_PATH: &str = "/v1/detect";
const OCR_PATH: &str = "/v1/ocr";
const EDITS_PATH: &str = "/v1/images/edits";

/// How long a test waits for a run to tell its outcome.
pub const WAIT: Duration = Duration::from_secs(120);

static INIT: OnceLock<()> = OnceLock::new();

/// Puts the test process in the servers' environment-secret mode with fixed
/// tokens. Tests in one binary share the process; every one calls this first.
pub fn init() {
    INIT.get_or_init(|| {
        // SAFETY: the writes happen once, before any test reads a secret;
        // OnceLock publishes them to every thread that calls init.
        unsafe {
            std::env::set_var("KOHARU_SECRET_PIPELINE_DETECTION", DETECTION_TOKEN);
            std::env::set_var("KOHARU_SECRET_PIPELINE_OCR", OCR_TOKEN);
            std::env::set_var("KOHARU_SECRET_PIPELINE_INPAINTING", INPAINTING_TOKEN);
            std::env::set_var("KOHARU_SECRET_KOHARU_SERVER", SERVER_TOKEN);
        }
        koharu_config::secrets::from_environment();
    });
}

/// A project on disk, its open session, and the page the fixture added.
pub struct Fixture {
    _dir: TempDir,
    pub session: Arc<Mutex<Session>>,
    pub page: PageId,
}

/// The 64 by 64 checkerboard scan the mock inference service expects.
pub fn checker_scan() -> RgbImage {
    RgbImage::from_fn(64, 64, |x, y| {
        if (x + y) % 2 == 0 {
            Rgb([255, 255, 255])
        } else {
            Rgb([0, 0, 0])
        }
    })
}

pub fn png_bytes(image: &RgbImage) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    image.write_to(&mut std::io::Cursor::new(&mut bytes), ImageFormat::Png)?;
    Ok(bytes)
}

fn fixture(ops: Vec<Op>) -> Result<Fixture> {
    let dir = tempfile::tempdir()?;
    let mut session = Session::create(dir.path().join("test.khr"), Meta::default())?;
    let change = session.apply(Edit {
        label: "test".to_owned(),
        ops,
    })?;
    let page = change.pages.added[0];
    Ok(Fixture {
        _dir: dir,
        session: Arc::new(Mutex::new(session)),
        page,
    })
}

/// A project of one blank 100 by 100 page, with no scan.
pub fn blank_project() -> Result<Fixture> {
    fixture(vec![serde_json::from_value(json!({
        "op": "add_page", "index": 0, "size": {"width": 100, "height": 100},
    }))?])
}

/// A project of one page showing `scan`.
pub fn scanned_project(scan: &RgbImage) -> Result<Fixture> {
    let bytes = png_bytes(scan)?;
    let mut ops: Vec<Op> = vec![Op::AddFile {
        bytes: bytes.clone(),
    }];
    let page: Vec<Op> = serde_json::from_value(json!([
        {"op": "add_page", "id": "$p", "index": 0, "background": Hash::of(&bytes)},
    ]))?;
    ops.extend(page);
    fixture(ops)
}

/// A project with `scan` under one block whose mask is a 16 by 16 square at
/// (20, 20). `source_frame` gives the block a source box that recognition can
/// crop.
pub fn project_with_block(scan: &RgbImage, source_frame: bool) -> Result<Fixture> {
    let bytes = png_bytes(scan)?;
    let source = match source_frame {
        true => json!({
            "frame": {"box": {"bounds": {"x": 20.0, "y": 20.0, "width": 16.0, "height": 16.0}}},
        }),
        false => json!({}),
    };
    let mut ops: Vec<Op> = vec![Op::AddFile {
        bytes: bytes.clone(),
    }];
    let page: Vec<Op> = serde_json::from_value(json!([
        {"op": "add_page", "id": "$p", "index": 0, "background": Hash::of(&bytes)},
        {"op": "add_layer", "id": "$b", "page": "$p", "index": 0,
         "layer": {"kind": "block", "source": source}},
        {"op": "write_pixels", "layer": "$b.mask",
         "rect": {"x": 20, "y": 20, "width": 16, "height": 16},
         "pixels": vec![255u8; 16 * 16]},
    ]))?;
    ops.extend(page);
    fixture(ops)
}

pub fn pipeline_config(section: Value) -> Result<PipelineConfig> {
    serde_json::from_value(section).context("a pipeline config")
}

/// A project-wide request for `stages` with the pipeline's own settings.
pub fn request(stages: impl IntoIterator<Item = Stage>) -> RunRequest {
    RunRequest {
        target: Target::Project,
        stages: stages.into_iter().collect(),
        config: None,
    }
}

/// Runs `request` and waits until its history ends or `WAIT` passes.
pub async fn execute(
    pipeline: &Pipeline,
    session: Arc<Mutex<Session>>,
    request: RunRequest,
) -> Result<(RunId, Vec<Event>)> {
    let run = pipeline.run(session, request)?;
    let events = pipeline.history(run, WAIT).await?;
    Ok((run, events))
}

/// The first page-level failure a run told, if any.
pub fn stage_failure(events: &[Event]) -> Option<(PageId, Stage, &str)> {
    events.iter().find_map(|event| match event {
        Event::Failed {
            page,
            stage,
            reason,
            ..
        } => Some((*page, *stage, reason.as_str())),
        _ => None,
    })
}

/// The local run id an event carries.
pub fn event_run(event: &Event) -> RunId {
    match event {
        Event::Queued { run, .. }
        | Event::Started { run, .. }
        | Event::Finished { run, .. }
        | Event::Failed { run, .. }
        | Event::Ended { run, .. } => *run,
    }
}

/// One part of a multipart request the mock service received.
#[derive(Clone, Debug)]
pub struct Part {
    pub name: String,
    pub filename: Option<String>,
    pub content_type: Option<String>,
    pub bytes: Vec<u8>,
}

/// A per-stage inference request the mock service received.
#[derive(Clone, Debug)]
pub struct RecordedRequest {
    pub path: String,
    pub authorization: Option<String>,
    pub parts: Vec<Part>,
}

impl RecordedRequest {
    pub fn part(&self, name: &str) -> Option<&Part> {
        self.parts.iter().find(|part| part.name == name)
    }

    pub fn parts_named(&self, name: &str) -> Vec<&Part> {
        self.parts.iter().filter(|part| part.name == name).collect()
    }

    /// A text form field's value.
    pub fn field(&self, name: &str) -> Option<String> {
        self.part(name)
            .filter(|part| part.filename.is_none())
            .map(|part| String::from_utf8_lossy(&part.bytes).into_owned())
    }
}

struct MockOptions {
    detect_body: Value,
    ocr_text: String,
    edits_png: Vec<u8>,
    failure: Option<(String, u16, String)>,
}

impl Default for MockOptions {
    fn default() -> Self {
        Self {
            detect_body: detection_body(),
            ocr_text: "こんにちは".to_owned(),
            edits_png: png_bytes(&checker_scan()).expect("checker png"),
            failure: None,
        }
    }
}

fn detection_body() -> Value {
    json!({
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
                "pixels_b64": STANDARD.encode(vec![255u8; 16 * 16]),
            },
        }],
    })
}

struct MockState {
    options: MockOptions,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
}

/// An inference service on a loopback port that speaks `/v1/detect`,
/// `/v1/ocr`, and `/v1/images/edits` and records what it received.
pub struct MockInference {
    pub url: String,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for MockInference {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl MockInference {
    pub async fn start() -> Result<Self> {
        Self::start_with(MockOptions::default()).await
    }

    /// A service whose `path` answers `status` with `message`; other paths
    /// answer normally.
    pub async fn failing(path: &str, status: u16, message: &str) -> Result<Self> {
        Self::start_with(MockOptions {
            failure: Some((path.to_owned(), status, message.to_owned())),
            ..MockOptions::default()
        })
        .await
    }

    async fn start_with(options: MockOptions) -> Result<Self> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let requests = Arc::new(Mutex::new(Vec::new()));
        let state = Arc::new(MockState {
            options,
            requests: Arc::clone(&requests),
        });
        let app = Router::new().fallback(mock_handler).with_state(state);
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self {
            url: format!("http://{address}"),
            requests,
            task,
        })
    }

    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.requests.lock().clone()
    }

    pub fn requests_to(&self, path: &str) -> Vec<RecordedRequest> {
        self.requests
            .lock()
            .iter()
            .filter(|request| request.path == path)
            .cloned()
            .collect()
    }
}

async fn mock_handler(State(state): State<Arc<MockState>>, request: Request) -> Response {
    let path = request.uri().path().to_owned();
    let authorization = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let mut multipart = match Multipart::from_request(request, &state).await {
        Ok(multipart) => multipart,
        Err(error) => return (StatusCode::BAD_REQUEST, error.to_string()).into_response(),
    };
    let mut parts = Vec::new();
    loop {
        match multipart.next_field().await {
            Ok(Some(field)) => {
                let name = field.name().unwrap_or_default().to_owned();
                let filename = field.file_name().map(str::to_owned);
                let content_type = field.content_type().map(str::to_owned);
                let bytes = match field.bytes().await {
                    Ok(bytes) => bytes.to_vec(),
                    Err(error) => {
                        return (StatusCode::BAD_REQUEST, error.to_string()).into_response();
                    }
                };
                parts.push(Part {
                    name,
                    filename,
                    content_type,
                    bytes,
                });
            }
            Ok(None) => break,
            Err(error) => return (StatusCode::BAD_REQUEST, error.to_string()).into_response(),
        }
    }
    let recorded = RecordedRequest {
        path: path.clone(),
        authorization,
        parts,
    };
    state.requests.lock().push(recorded.clone());

    if let Some((failed_path, status, message)) = &state.options.failure
        && failed_path == &path
    {
        let status = StatusCode::from_u16(*status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        return (status, message.clone()).into_response();
    }

    match path.as_str() {
        DETECT_PATH => Json(state.options.detect_body.clone()).into_response(),
        OCR_PATH => {
            let Some(ids) = recorded.field("ids") else {
                return (StatusCode::BAD_REQUEST, "OCR ids are required").into_response();
            };
            let ids: Vec<String> = match serde_json::from_str(&ids) {
                Ok(ids) => ids,
                Err(error) => {
                    return (StatusCode::BAD_REQUEST, format!("invalid OCR ids: {error}"))
                        .into_response();
                }
            };
            let results: Vec<Value> = ids
                .iter()
                .map(|id| json!({"id": id, "text": state.options.ocr_text.as_str()}))
                .collect();
            Json(json!({"results": results})).into_response()
        }
        EDITS_PATH => {
            Json(json!({"data": [{"b64_json": STANDARD.encode(&state.options.edits_png)}]}))
                .into_response()
        }
        _ => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

/// A real `koharu-server` router on a loopback port, and the pipeline it runs
/// on so a test can inspect what the server told.
pub struct ServedServer {
    pub url: String,
    pub pipeline: Pipeline,
}

pub async fn serve(token: Option<&str>) -> Result<ServedServer> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let pipeline = Pipeline::new(PipelineConfig::default());
    let router = koharu_server::router(pipeline.clone(), token.map(str::to_owned));
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Ok(ServedServer {
        url: format!("http://{address}"),
        pipeline,
    })
}
