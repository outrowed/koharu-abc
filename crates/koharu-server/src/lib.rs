//! Koharu's processing server: the desktop app sends it a run's pages and
//! request, it runs them with its own models, and it answers with the run's
//! events and edits, which the app replays on its project. One run at a time,
//! as the models share one GPU; a run whose app hangs up stops.
//!
//! The wire is `koharu_pipeline::remote`'s.

mod inference;

use std::sync::Arc;

use axum::{
    Router,
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use koharu_pipeline::{
    Event, Pipeline,
    remote::{self, Message, RemoteRun},
};
use koharu_scene::Session;
use parking_lot::Mutex;
use tokio::sync::mpsc;

/// The server's routes, running on `pipeline`; `token`, when there's one,
/// is what every request must bring as its bearer token.
pub fn router(pipeline: Pipeline, token: Option<String>) -> Router {
    router_with(pipeline, token, Arc::new(tokio::sync::Mutex::new(())))
}

/// The routes on `busy`, the GPU lane a run and each inference call share.
fn router_with(
    pipeline: Pipeline,
    token: Option<String>,
    busy: Arc<tokio::sync::Mutex<()>>,
) -> Router {
    // One lane for everything on the GPU: a run holds it while it goes
    // on, and a per-stage inference call holds it while it runs.
    let server = Arc::new(Server {
        pipeline,
        token,
        busy,
    });
    Router::new()
        .route("/v1/health", get(|| async { "ok" }))
        .route("/v1/runs", post(run))
        .merge(inference::router())
        // A run's pages are as large as their scans. The inference
        // routes carry their own limit, applied inside their router.
        .layer(DefaultBodyLimit::disable())
        .with_state(server)
}

struct Server {
    pipeline: Pipeline,
    token: Option<String>,
    /// Held while a run goes on.
    busy: Arc<tokio::sync::Mutex<()>>,
}

async fn run(State(server): State<Arc<Server>>, headers: HeaderMap, body: Bytes) -> Response {
    if let Some(token) = &server.token {
        let bearer = headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "));
        if bearer != Some(token.as_str()) {
            return (StatusCode::UNAUTHORIZED, "a token is needed").into_response();
        }
    }
    let Ok(held) = Arc::clone(&server.busy).try_lock_owned() else {
        return (StatusCode::CONFLICT, "another run is going on").into_response();
    };
    let started = tokio::task::spawn_blocking(move || prepare(&body)).await;
    let (folder, session, request) = match started {
        Ok(Ok(started)) => started,
        Ok(Err(error)) => {
            return (StatusCode::BAD_REQUEST, format!("{error:#}")).into_response();
        }
        Err(error) => {
            return (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response();
        }
    };
    let session = Arc::new(Mutex::new(session));
    let mut events = server.pipeline.events();
    let id = match server.pipeline.run(Arc::clone(&session), request) {
        Ok(id) => id,
        Err(error) => return (StatusCode::BAD_REQUEST, error.to_string()).into_response(),
    };
    let (frames, answer) = mpsc::channel::<Result<Vec<u8>, std::io::Error>>(16);
    tokio::spawn(async move {
        // Kept until the run ends: the lock, and the project's folder.
        let _held = held;
        let _folder = folder;
        let project = session.lock().id();
        loop {
            let event = tokio::select! {
                event = events.recv() => event,
                () = frames.closed() => {
                    tracing::info!("the app hung up; stopping the run");
                    server.pipeline.stop();
                    break;
                }
            };
            let event = match event {
                Ok(event) => event,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            };
            let (Event::Queued { run, .. }
            | Event::Started { run, .. }
            | Event::Finished { run, .. }
            | Event::Failed { run, .. }
            | Event::Ended { run, .. }) = &event;
            if *run != id {
                continue;
            }
            // The edits made so far go before what's told of them.
            let ended = matches!(event, Event::Ended { .. });
            let mut messages: Vec<Message> = session
                .lock()
                .recorded()
                .into_iter()
                .map(|applied| Message::Applied { applied })
                .collect();
            messages.push(Message::Event { event });
            for message in messages {
                let frame = remote::frame(&message).map_err(std::io::Error::other);
                if frames.send(frame).await.is_err() {
                    server.pipeline.stop();
                    break;
                }
            }
            if ended {
                break;
            }
        }
        server.pipeline.close(project);
    });
    Body::from_stream(tokio_stream::wrappers::ReceiverStream::new(answer)).into_response()
}

/// A run's pages in a new project in its own folder, recording from then on,
/// and its request to run there.
fn prepare(body: &[u8]) -> anyhow::Result<(tempfile::TempDir, Session, koharu_pipeline::Request)> {
    let RemoteRun {
        meta,
        pages,
        mut request,
    } = remote::decode(body)?;
    let folder = tempfile::tempdir()?;
    let mut session = Session::create(folder.path().join("run.khr"), meta)?;
    for page in pages {
        session.replay(page)?;
    }
    session.record();
    // A server runs what it's sent itself.
    if let Some(config) = &mut request.config {
        config.remote = None;
        // Per-stage remote endpoints name other servers; a server runs
        // its own stages on its own models, as it does the whole run.
        config.detector.remote = None;
        config.recognizer.remote = None;
        config.inpainter.remote = None;
    }
    Ok((folder, session, request))
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeSet,
        io::Cursor,
        net::SocketAddr,
        sync::Arc,
    };

    use image::{DynamicImage, GrayImage, ImageFormat};
    use koharu_pipeline::{PipelineConfig, Request, Stage, Target};
    use koharu_scene::Meta;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    use super::*;

    async fn serve(pipeline: Pipeline, busy: Arc<tokio::sync::Mutex<()>>) -> SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a port");
        let address = listener.local_addr().expect("an address");
        let app = router_with(pipeline, None, busy);
        tokio::spawn(async move { axum::serve(listener, app).await });
        address
    }

    async fn ask(address: SocketAddr, request: &[u8]) -> (u16, String) {
        let mut stream = tokio::net::TcpStream::connect(address)
            .await
            .expect("connect");
        stream.write_all(request).await.expect("send");
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).await.expect("read");
        let text = String::from_utf8_lossy(&answer).into_owned();
        let status: u16 = text
            .split_whitespace()
            .nth(1)
            .and_then(|status| status.parse().ok())
            .expect("a status");
        let body = text.split("\r\n\r\n").nth(1).unwrap_or_default().to_owned();
        (status, body)
    }

    #[test]
    fn prepare_strips_whole_run_and_per_stage_remote_configs() {
        let config: PipelineConfig = serde_json::from_value(serde_json::json!({
            "remote": {"url": "http://whole.example:47823"},
            "detector": {"remote": {"base_url": "http://detect.example:8000/v1"}},
            "recognizer": {"remote": {"base_url": "http://ocr.example:8000/v1"}},
            "inpainter": {"remote": {"base_url": "http://inpaint.example:8000/v1"}},
        }))
        .expect("a config");
        let run = RemoteRun {
            meta: Meta::default(),
            pages: Vec::new(),
            request: Request {
                target: Target::Project,
                stages: BTreeSet::from([Stage::Detect]),
                config: Some(config),
            },
        };
        let body = remote::encode(&run).expect("an encoded run");
        let (_folder, _session, request) = prepare(&body).expect("a prepared run");
        let config = request.config.expect("the request keeps its config");
        assert!(config.remote.is_none());
        assert!(config.detector.remote.is_none());
        assert!(config.recognizer.remote.is_none());
        assert!(config.inpainter.remote.is_none());
    }

    #[test]
    fn prepare_keeps_a_request_without_config_unconfigured() {
        let run = RemoteRun {
            meta: Meta::default(),
            pages: Vec::new(),
            request: Request {
                target: Target::Project,
                stages: BTreeSet::from([Stage::Detect]),
                config: None,
            },
        };
        let body = remote::encode(&run).expect("an encoded run");
        let (_folder, _session, request) = prepare(&body).expect("a prepared run");
        assert!(request.config.is_none());
    }

    #[tokio::test]
    async fn a_second_run_while_the_lane_is_held_is_refused() {
        let busy = Arc::new(tokio::sync::Mutex::new(()));
        let held = Arc::clone(&busy).try_lock_owned().expect("a free lane");
        let address = serve(Pipeline::new(PipelineConfig::default()), Arc::clone(&busy)).await;

        let (status, body) = ask(
            address,
            b"POST /v1/runs HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert_eq!(status, 409, "{body}");
        assert!(body.contains("another run is going on"), "{body}");
        drop(held);
    }

    #[tokio::test]
    async fn inference_while_the_lane_is_held_is_refused() {
        let busy = Arc::new(tokio::sync::Mutex::new(()));
        let held = Arc::clone(&busy).try_lock_owned().expect("a free lane");
        let address = serve(Pipeline::new(PipelineConfig::default()), Arc::clone(&busy)).await;

        let mut bytes = Vec::new();
        DynamicImage::ImageLuma8(GrayImage::new(4, 4))
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .expect("a png");
        let boundary = "----koharu-test-boundary";
        let mut body = Vec::new();
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(
            b"Content-Disposition: form-data; name=\"image\"\r\n\r\n",
        );
        body.extend_from_slice(&bytes);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let mut request = format!(
            "POST /v1/detect HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: multipart/form-data; boundary={boundary}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        request.extend_from_slice(&body);

        let (status, body) = ask(address, &request).await;
        assert_eq!(status, 409, "{body}");
        assert!(body.contains("another call is going on"), "{body}");
        drop(held);
    }
}
