use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use image::{DynamicImage, GrayImage, RgbImage};
use koharu_ml::koharu_layout_highres::{Layout, Options as DetectOptions};
use koharu_scene::{ProjectId, Session};
use parking_lot::{Mutex, RwLock};
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;

use crate::{
    DetectorConfig, Error, Event, InpainterConfig, PipelineConfig, RecognizerConfig, Request,
    Result, RunId, Stage,
    event::Events,
    gpu::{Gpu, Turn},
    remote,
    scheduler::{Command, Plan, Priority, Run, Scheduler},
    stages::{
        detect::model as detect_model,
        recognize::{model as recognize_model, paddle_ocr_vl::PaddleOcrVl},
    },
};

/// Runs Koharu's models for the app, its canvas, and the agent alike: a
/// cheap handle to clone. The scheduler and the thread owning the models end
/// when the last handle drops.
#[derive(Clone)]
pub struct Pipeline(Arc<Shared>);

struct Shared {
    config: Arc<RwLock<PipelineConfig>>,
    events: Events,
    commands: mpsc::UnboundedSender<Command>,
    gpu: Gpu,
    next: AtomicU64,
    /// Stops the remote runs going on, and is replaced once it has.
    remote: Mutex<CancellationToken>,
}

impl Pipeline {
    /// Starts the scheduler and the thread owning the models, so it needs a
    /// Tokio runtime. Models load on first use.
    #[must_use]
    pub fn new(config: PipelineConfig) -> Self {
        let config = Arc::new(RwLock::new(config));
        let events = Events::new();
        let (commands, gpu) = Scheduler::spawn(Arc::clone(&config), events.clone());
        Self(Arc::new(Shared {
            config,
            events,
            commands,
            gpu,
            next: AtomicU64::new(0),
            remote: Mutex::new(CancellationToken::new()),
        }))
    }

    /// Follows a changed `[pipeline]`. A model switched away from leaves
    /// memory once the work queued with it ends; runs already asked for keep
    /// the settings they started with.
    pub fn set_config(&self, config: PipelineConfig) {
        *self.0.config.write() = config;
        self.send(Command::Settle);
    }

    /// What every run tells the app from now on.
    #[must_use]
    pub fn events(&self) -> broadcast::Receiver<Event> {
        self.0.events.subscribe()
    }

    /// Queues `request` on the project `session` holds and returns its run.
    pub fn run(&self, session: Arc<Mutex<Session>>, request: Request) -> Result<RunId> {
        let config = request
            .config
            .unwrap_or_else(|| self.0.config.read().clone());
        let project = session.lock().project();
        let plan = Plan::new(&project, &request.target, &request.stages)?;
        let id = RunId(self.0.next.fetch_add(1, Ordering::Relaxed));
        // Told before the scheduler can tell anything of the run.
        self.0.events.send(Event::Queued {
            run: id,
            steps: plan.pages() * request.stages.len(),
        });
        if let Some(remote) = config.remote.clone() {
            let request = Request {
                config: Some(PipelineConfig {
                    remote: None,
                    ..config
                }),
                ..request
            };
            tokio::spawn(remote::run(
                remote,
                session,
                plan.page_ids(),
                request,
                id,
                self.0.events.clone(),
                self.0.remote.lock().child_token(),
            ));
            return Ok(id);
        }
        let run = Run::new(id, session, project.id(), config, plan, &request.stages);
        self.send(Command::Run(run));
        Ok(id)
    }

    /// What `run` told so far, its events in order, once it ended or `wait`
    /// is over, whichever comes first; its last event says how it ended, as
    /// ComfyUI's `/history/{prompt_id}` keeps a prompt's.
    pub async fn history(&self, run: RunId, wait: Duration) -> Result<Vec<Event>> {
        self.0
            .events
            .history(run, wait)
            .await
            .ok_or_else(|| Error::invalid(format!("there is no run {}", run.0)))
    }

    /// What every run told so far, run by run, for a listener that came
    /// late, such as an interface that reloaded.
    #[must_use]
    pub fn told(&self) -> Vec<Event> {
        self.0.events.told()
    }

    /// Stops every run, running and queued. What they finished stays, and
    /// nothing more is written; a model call on the GPU finishes, but a
    /// local translation stops at its next token.
    pub fn stop(&self) {
        std::mem::take(&mut *self.0.remote.lock()).cancel();
        self.send(Command::Stop);
    }

    /// Unloads every model once the GPU's current work ends, as ComfyUI's
    /// Unload Models does.
    pub fn unload(&self) {
        self.send(Command::Unload);
    }

    /// Queues `work` on the GPU thread at interactive place, answering on
    /// the channel. A call queued behind a run's waits its turn, so it
    /// shares the one GPU; a panicking model fails the call.
    fn queue<T: Send + 'static>(
        &self,
        stage: Stage,
        work: impl FnOnce(&mut crate::gpu::Models) -> anyhow::Result<T> + Send + 'static,
    ) -> tokio::sync::oneshot::Receiver<anyhow::Result<T>> {
        let run = RunId(self.0.next.fetch_add(1, Ordering::Relaxed));
        let (sender, receiver) = tokio::sync::oneshot::channel();
        self.0.gpu.run(
            Turn::Stage(Priority {
                mode: crate::scheduler::Mode::Interactive,
                run,
                page: 0,
                stage,
            }),
            move |models| {
                let result =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(models)))
                        .unwrap_or_else(|panic| {
                            let message = panic
                                .downcast_ref::<&str>()
                                .map(|message| (*message).to_owned())
                                .or_else(|| panic.downcast_ref::<String>().cloned())
                                .unwrap_or_default();
                            Err(anyhow::anyhow!("the model panicked: {message}"))
                        });
                let _ = sender.send(result);
            },
        );
        receiver
    }

    /// Detection on an image outside a project, with `detector`'s model;
    /// `None` thresholds keep the model's own.
    pub async fn detect(
        &self,
        detector: DetectorConfig,
        image: &DynamicImage,
        text: Option<f32>,
        bubble: Option<f32>,
        panel: Option<f32>,
    ) -> anyhow::Result<Layout> {
        let options = DetectOptions {
            text,
            onomatopoeia: match detector.onomatopoeia {
                true => detector.thresholds.onomatopoeia,
                false => Some(1.0),
            },
            bubble,
            panel,
        };
        let (model, style) = (detector.model, detector.style);
        let key = {
            let mut config = self.0.config.read().clone();
            config.detector = detector;
            crate::stages::key(Stage::Detect, &config).expect("a detector is Koharu's")
        };
        let image = image.clone();
        let receiver = self.queue(Stage::Detect, move |models| {
            let (detector, _) =
                models.get(&key, |device| detect_model::load(model, style, device))?;
            let detected = detector.inference(&image, &options)?;
            // The stage reads styles with the font model; a bare layout
            // does not, so they are not loaded here.
            Ok(detected.layout(&image.to_rgb8()))
        });
        receiver
            .await
            .map_err(|_| anyhow::anyhow!("the pipeline ended"))?
    }

    /// Recognition on crops outside a project, with `recognizer`'s model,
    /// each crop's text in order. PaddleOCR-VL reads off the GPU thread, as
    /// in a run, so it is awaited here rather than queued.
    pub async fn recognize(
        &self,
        recognizer: RecognizerConfig,
        images: &[DynamicImage],
    ) -> anyhow::Result<Vec<String>> {
        if recognizer.model == crate::Recognizer::PaddleOcrVl {
            // `read` names each crop by its block, which a bare call has
            // none of; the ids it answers are dropped with the crops.
            let crops: Vec<(koharu_scene::LayerId, DynamicImage)> = images
                .iter()
                .map(|image| (koharu_scene::LayerId(uuid::Uuid::nil()), image.clone()))
                .collect();
            let ocr = PaddleOcrVl::load().await?;
            let texts = ocr.read(crops).await?;
            return Ok(texts.into_iter().map(|(_, text)| text).collect());
        }
        let model = recognizer.model;
        let key = {
            let mut config = self.0.config.read().clone();
            config.recognizer = recognizer;
            crate::stages::key(Stage::Recognize, &config).expect("a recognizer is Koharu's")
        };
        let images: Vec<DynamicImage> = images.to_vec();
        let receiver = self.queue(Stage::Recognize, move |models| {
            let loaded = models.get(&key, |device| recognize_model::load(model, device))?;
            match loaded {
                recognize_model::Model::Torch(recognizer) => recognizer.inference(&images),
                recognize_model::Model::PaddleOcrVl(_) => Err(anyhow::anyhow!(
                    "paddleocr-vl reads off the pipeline thread"
                )),
            }
        });
        receiver
            .await
            .map_err(|_| anyhow::anyhow!("the pipeline ended"))?
    }

    /// Inpainting on an image outside a project, with `inpainter`'s model:
    /// `image` redrawn where `mask` is set, after `prompt`, fitted back to
    /// `image`'s size. Promptless models ignore it, as they do in a run.
    pub async fn inpaint(
        &self,
        inpainter: InpainterConfig,
        image: &RgbImage,
        mask: &GrayImage,
        prompt: &str,
    ) -> anyhow::Result<RgbImage> {
        let key = {
            let mut config = self.0.config.read().clone();
            config.inpainter.model = inpainter.model;
            crate::stages::key(Stage::Inpaint, &config).expect("an inpainter is Koharu's")
        };
        let model = inpainter.model;
        let (image, mask, prompt) = (image.clone(), mask.clone(), prompt.to_owned());
        let receiver = self.queue(Stage::Inpaint, move |models| {
            let inpainter = models.get(&key, |device| {
                crate::stages::inpaint::model::load(model, device)
            })?;
            let drawn = inpainter.inference(&image, &mask, &prompt)?;
            let fitted = match drawn.dimensions() {
                (width, height) if (width, height) == image.dimensions() => drawn,
                _ => image::imageops::resize(
                    &drawn,
                    image.width(),
                    image.height(),
                    image::imageops::FilterType::Lanczos3,
                ),
            };
            Ok(fitted)
        });
        receiver
            .await
            .map_err(|_| anyhow::anyhow!("the pipeline ended"))?
    }

    /// Forgets the translation conversation of a project that closed.
    pub fn close(&self, project: ProjectId) {
        self.send(Command::Close(project));
    }

    /// Tells the scheduler `command`, unless the runtime shutting down as
    /// Koharu quits ended it, which leaves nothing to tell; a panic closes
    /// Koharu, so nothing else ends it first.
    fn send(&self, command: Command) {
        let _ = self.0.commands.send(command);
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeSet, time::Instant};

    use koharu_scene::Edit;
    use serde_json::json;

    use super::*;
    use crate::{Area, Event, Onto, Outcome, Stage, Target};

    /// A project of one blank page, with no scan, so detection loads no
    /// model, in a folder removed with it.
    fn project() -> anyhow::Result<(tempfile::TempDir, Arc<Mutex<Session>>)> {
        let dir = tempfile::tempdir()?;
        let mut session =
            Session::create(dir.path().join("test.khr"), koharu_scene::Meta::default())?;
        session.apply(Edit {
            label: "test".to_owned(),
            ops: vec![serde_json::from_value(json!({
                "op": "add_page", "index": 0, "size": {"width": 100, "height": 100},
            }))?],
        })?;
        Ok((dir, Arc::new(Mutex::new(session))))
    }

    #[tokio::test]
    async fn a_run_keeps_its_history_after_it_ended() {
        let (_dir, session) = project().expect("a project");
        let pipeline = Pipeline::new(PipelineConfig::default());
        let request = Request {
            target: Target::Project,
            stages: BTreeSet::from([Stage::Detect]),
            config: None,
        };
        let run = pipeline.run(session, request).expect("the run starts");
        let ended = Event::Ended {
            run,
            outcome: Outcome::Done,
        };
        for _ in 0..2 {
            let history = pipeline
                .history(run, Duration::from_secs(5))
                .await
                .expect("a history");
            assert_eq!(history.last(), Some(&ended));
        }
    }

    #[tokio::test]
    async fn an_unknown_run_fails_at_once() {
        let pipeline = Pipeline::new(PipelineConfig::default());
        let asked = Instant::now();
        let error = pipeline
            .history(RunId(999), Duration::from_secs(30))
            .await
            .expect_err("no such run");
        assert!(error.to_string().contains("999"), "{error}");
        assert!(asked.elapsed() < Duration::from_secs(1));
    }

    #[tokio::test]
    async fn a_request_that_cannot_plan_is_rejected_before_queuing() {
        let (_dir, session) = project().expect("a project");
        let page = session
            .lock()
            .project()
            .pages()
            .next()
            .expect("a page")
            .id;
        let request = Request {
            target: Target::Area {
                page,
                area: Area {
                    rect: koharu_scene::Rect {
                        x: 0,
                        y: 0,
                        width: 2,
                        height: 1,
                    },
                    pixels: vec![255],
                },
                prompt: None,
                onto: Onto::New,
            },
            stages: BTreeSet::from([Stage::Inpaint]),
            config: None,
        };
        let pipeline = Pipeline::new(PipelineConfig::default());
        let error = pipeline.run(session, request).expect_err("rejected");
        assert!(error.to_string().contains("pixels"), "{error}");
        assert!(pipeline.told().is_empty());
    }

    #[tokio::test]
    async fn a_blank_page_runs_detection_recognition_and_inpainting_to_done(
    ) {
        let (_dir, session) = project().expect("a project");
        let pipeline = Pipeline::new(PipelineConfig::default());
        let request = Request {
            target: Target::Project,
            stages: BTreeSet::from([Stage::Detect, Stage::Recognize, Stage::Inpaint]),
            config: None,
        };
        let run = pipeline.run(session, request).expect("the run starts");
        let history = pipeline
            .history(run, Duration::from_secs(5))
            .await
            .expect("a history");
        assert_eq!(
            history.first(),
            Some(&Event::Queued { run, steps: 3 })
        );
        assert_eq!(
            history.last(),
            Some(&Event::Ended {
                run,
                outcome: Outcome::Done,
            })
        );
        assert_eq!(
            history
                .iter()
                .filter(|event| matches!(event, Event::Finished { .. }))
                .count(),
            3
        );
        assert!(!history
            .iter()
            .any(|event| matches!(event, Event::Failed { .. })));
    }
}
