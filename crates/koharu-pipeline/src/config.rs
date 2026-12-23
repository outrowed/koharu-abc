//! `[pipeline]`: each stage's section, with its model and that model's
//! options, each defined by its stage. The app passes the section to
//! `Pipeline::new` and `set_config`, and a request may bring its own. An
//! invalid section fails to parse.

use serde::{Deserialize, Serialize};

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
    pub remote: Option<RemoteConfig>,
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

    /// Each per-stage endpoint, validated as its stage names it. Config
    /// parsing has no validate hook, so each stage also validates at use,
    /// before any request.
    #[cfg(test)]
    fn validate_remote(&self) -> anyhow::Result<()> {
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
}
