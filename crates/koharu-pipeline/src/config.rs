//! `[pipeline]`: each stage's section, with its model and that model's
//! options, each defined by its stage. The app passes the section to
//! `Pipeline::new` and `set_config`, and a request may bring its own. An
//! invalid section fails to parse.

use serde::{Deserialize, Deserializer, Serialize, de::Error as _};

use crate::{DetectorConfig, InpainterConfig, RecognizerConfig, RemoteConfig, TranslatorConfig};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[derive(specta::Type)]
pub struct PipelineConfig {
    pub detector: DetectorConfig,
    pub recognizer: RecognizerConfig,
    pub inpainter: InpainterConfig,
    pub translator: TranslatorConfig,
    /// The processing server runs go to, with their settings; `None` runs
    /// them here.
    #[serde(default, deserialize_with = "deserialize_remote")]
    #[specta(type = Option<RemoteConfig>)]
    pub remote: Option<RemoteConfig>,
}

/// A whole-run remote address as the pipeline can reach it: an http or
/// https URL with a host.
fn remote_url(url: &str) -> Result<url::Url, String> {
    let parsed =
        url::Url::parse(url).map_err(|error| format!("remote URL `{url}` isn't a URL: {error}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!("remote URL `{url}` must use http or https"));
    }
    if parsed.host_str().is_none() {
        return Err(format!("remote URL `{url}` needs a host"));
    }
    Ok(parsed)
}

fn deserialize_remote<'de, D>(deserializer: D) -> Result<Option<RemoteConfig>, D::Error>
where
    D: Deserializer<'de>,
{
    let remote = Option::<RemoteConfig>::deserialize(deserializer)?;
    if let Some(remote) = &remote {
        remote_url(&remote.url).map_err(D::Error::custom)?;
    }
    Ok(remote)
}

impl PipelineConfig {
    /// Whether detection, recognition, and inpainting all run at their
    /// own remote endpoints, so a local run loads no vision model. A
    /// whole-run `remote` takes precedence over these and is not counted
    /// here: it runs the request on a processing server instead.
    #[must_use]
    pub fn is_remote_only(&self) -> bool {
        self.detector.remote.is_some()
            && self.recognizer.remote.is_some()
            && self.inpainter.remote.is_some()
    }

    /// The whole-run remote and each per-stage endpoint, each validated as
    /// its own setting names it. Per-stage parsing has no validate hook, so
    /// each stage also validates at use, before any request.
    #[cfg(test)]
    fn validate_remote(&self) -> anyhow::Result<()> {
        if let Some(remote) = &self.remote {
            remote_url(&remote.url).map_err(anyhow::Error::msg)?;
        }
        for (stage, remote) in [
            ("detection", &self.detector.remote),
            ("OCR", &self.recognizer.remote),
            ("inpainting", &self.inpainter.remote),
        ] {
            if let Some(remote) = remote {
                remote.url(stage)?;
            }
        }
        Ok(())
    }
}

impl koharu_config::Section for PipelineConfig {
    const NAME: &'static str = "pipeline";
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stage_remote::RemoteEndpointConfig;

    fn endpoint(base_url: &str) -> RemoteEndpointConfig {
        RemoteEndpointConfig {
            base_url: base_url.to_owned(),
            model: None,
        }
    }

    fn set_stage_remote(
        config: &mut PipelineConfig,
        stage: usize,
        remote: Option<RemoteEndpointConfig>,
    ) {
        match stage {
            0 => config.detector.remote = remote,
            1 => config.recognizer.remote = remote,
            2 => config.inpainter.remote = remote,
            _ => unreachable!("three stages"),
        }
    }

    #[test]
    fn an_invalid_section_fails_to_parse() {
        let parse = |section: serde_json::Value| serde_json::from_value::<PipelineConfig>(section);
        let detector = |text| serde_json::json!({"detector": {"thresholds": {"text": text}}});
        assert!(parse(detector(0.3)).is_ok());
        assert!(parse(detector(1.5)).is_err());
        assert!(parse(serde_json::json!({"translator": {"target": "xx"}})).is_err());
    }

    #[test]
    fn per_stage_remote_endpoints_round_trip() {
        let endpoint = |name: &str| serde_json::json!({"base_url": format!("http://{name}:8000/v1"), "model": "m"});
        let section = serde_json::json!({
            "detector": {"remote": endpoint("detect")},
            "recognizer": {"remote": endpoint("ocr")},
            "inpainter": {"remote": endpoint("inpaint")},
        });
        let config: PipelineConfig = serde_json::from_value(section).unwrap();
        assert!(config.is_remote_only());
        assert_eq!(
            config.detector.remote.as_ref().unwrap().base_url,
            "http://detect:8000/v1"
        );
        assert_eq!(
            config.recognizer.remote.as_ref().unwrap().model.as_deref(),
            Some("m")
        );
        let back = serde_json::to_value(&config).unwrap();
        assert_eq!(
            back["inpainter"]["remote"]["base_url"],
            "http://inpaint:8000/v1"
        );
        // No endpoint set: nothing remote, and nothing serialized.
        let plain = PipelineConfig::default();
        assert!(!plain.is_remote_only());
        let text = serde_json::to_string(&plain.detector).unwrap();
        assert!(!text.contains("remote"), "{text}");
        // One stage short of all three is not remote-only.
        let mut partial = config.clone();
        partial.inpainter.remote = None;
        assert!(!partial.is_remote_only());
    }

    #[test]
    fn invalid_per_stage_endpoints_fail_validation() {
        let mut config = PipelineConfig::default();
        config.detector.remote = Some(crate::stage_remote::RemoteEndpointConfig {
            base_url: "ftp://gpu.example".to_owned(),
            model: None,
        });
        assert!(config.validate_remote().is_err());
        config.detector.remote = Some(crate::stage_remote::RemoteEndpointConfig {
            base_url: "http://gpu.example".to_owned(),
            model: None,
        });
        assert!(config.validate_remote().is_ok());
    }

    #[test]
    fn every_per_stage_endpoint_is_validated() {
        for stage in 0..3 {
            for bad in [
                "",
                "ftp://gpu.example",
                "not a url",
                "http://user:pass@gpu.example",
                "http://gpu.example?token=1",
                "http://gpu.example#fragment",
            ] {
                let mut config = PipelineConfig::default();
                set_stage_remote(&mut config, stage, Some(endpoint(bad)));
                assert!(config.validate_remote().is_err(), "stage {stage}: {bad}");
            }
            for good in ["http://gpu.example", "https://gpu.example:8443/v1"] {
                let mut config = PipelineConfig::default();
                set_stage_remote(&mut config, stage, Some(endpoint(good)));
                assert!(config.validate_remote().is_ok(), "stage {stage}: {good}");
            }
        }
    }

    #[test]
    fn a_whole_run_remote_url_is_validated() {
        let mut config = PipelineConfig::default();
        for bad in ["", "ftp://gpu.example", "not a url", "ws://gpu.example"] {
            config.remote = Some(RemoteConfig {
                url: bad.to_owned(),
            });
            assert!(config.validate_remote().is_err(), "{bad}");
        }
        for good in ["http://gpu.example:47823", "https://gpu.example/v1"] {
            config.remote = Some(RemoteConfig {
                url: good.to_owned(),
            });
            assert!(config.validate_remote().is_ok(), "{good}");
        }
    }

    #[test]
    fn a_blank_remote_model_falls_back_to_the_stage_model() {
        let with_model = |model: Option<&str>| RemoteEndpointConfig {
            base_url: "http://gpu.example".to_owned(),
            model: model.map(str::to_owned),
        };
        assert_eq!(with_model(None).effective_model("fallback"), "fallback");
        assert_eq!(with_model(Some("")).effective_model("fallback"), "fallback");
        assert_eq!(
            with_model(Some("   ")).effective_model("fallback"),
            "fallback"
        );
        assert_eq!(
            with_model(Some(" custom ")).effective_model("fallback"),
            "custom"
        );
    }

    #[test]
    fn a_whole_run_remote_is_not_counted_as_remote_only() {
        let mut config: PipelineConfig = serde_json::from_value(serde_json::json!({
            "remote": {"url": "http://gpu.example:47823"}
        }))
        .unwrap();
        assert!(!config.is_remote_only());
        for stage in 0..3 {
            set_stage_remote(
                &mut config,
                stage,
                Some(endpoint(&format!("http://stage-{stage}.example"))),
            );
        }
        assert!(config.is_remote_only());
    }

    #[tokio::test]
    async fn a_whole_run_remote_takes_precedence_over_per_stage_remotes() {
        use std::{
            sync::{
                Arc,
                atomic::{AtomicBool, Ordering},
            },
            time::Duration,
        };

        use koharu_scene::{Edit, Session};
        use parking_lot::Mutex;

        use crate::{Event, Outcome, Pipeline, Request, Stage, Target};

        async fn listener(hit: Arc<AtomicBool>) -> String {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("a port");
            let address = listener.local_addr().expect("an address");
            tokio::spawn(async move {
                if let Ok((mut stream, _)) = listener.accept().await {
                    hit.store(true, Ordering::SeqCst);
                    let mut buffer = [0u8; 4096];
                    let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut buffer).await;
                    let _ = tokio::io::AsyncWriteExt::write_all(
                        &mut stream,
                        b"HTTP/1.1 500 Internal Server Error\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                    )
                    .await;
                }
            });
            format!("http://{address}")
        }

        // A remote run reads its bearer token from the secret store first;
        // environment mode keeps the test off the OS credential store.
        koharu_config::secrets::from_environment();

        let directory = tempfile::tempdir().expect("a folder");
        let mut session = Session::create(
            directory.path().join("test.khr"),
            koharu_scene::Meta::default(),
        )
        .expect("a project");
        session
            .apply(Edit {
                label: "test".to_owned(),
                ops: vec![
                    serde_json::from_value(serde_json::json!({
                        "op": "add_page", "index": 0, "size": {"width": 100, "height": 100},
                    }))
                    .expect("a page"),
                ],
            })
            .expect("a page");
        let session = Arc::new(Mutex::new(session));

        let whole_hit = Arc::new(AtomicBool::new(false));
        let stage_hit = Arc::new(AtomicBool::new(false));
        let whole = listener(Arc::clone(&whole_hit)).await;
        let stage = listener(Arc::clone(&stage_hit)).await;
        let config = PipelineConfig {
            remote: Some(RemoteConfig { url: whole }),
            detector: DetectorConfig {
                remote: Some(endpoint(&stage)),
                ..DetectorConfig::default()
            },
            ..PipelineConfig::default()
        };
        let pipeline = Pipeline::new(config);
        let run = pipeline
            .run(
                session,
                Request {
                    target: Target::Project,
                    stages: std::collections::BTreeSet::from([Stage::Detect]),
                    config: None,
                },
            )
            .expect("a run");
        let told = pipeline
            .history(run, Duration::from_secs(10))
            .await
            .expect("a history");
        assert!(whole_hit.load(Ordering::SeqCst), "{told:?}");
        assert!(!stage_hit.load(Ordering::SeqCst), "{told:?}");
        assert!(
            matches!(
                told.last(),
                Some(Event::Ended {
                    outcome: Outcome::Failed { .. },
                    ..
                })
            ),
            "{told:?}"
        );
    }
}
