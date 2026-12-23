//! Gap tests (written by inspection, NOT run: no cargo on the audit host;
//! run with `cargo gc test -p koharu-pipeline --test remote_config`).
//!
//! `PipelineConfig` is the `[pipeline]` section the desktop app persists and
//! a request may override per run. `config.rs` already covers an out-of-range
//! detection threshold and an unparseable translator target. These cover the
//! rest of its parse contract through the public API only: the whole-run
//! `remote` section, malformed stage model ids, and round-tripping. They
//! follow the existing `config.rs` test style (`serde_json::from_value`).

use koharu_pipeline::{PipelineConfig, RemoteConfig};

fn parse(section: serde_json::Value) -> Result<PipelineConfig, serde_json::Error> {
    serde_json::from_value(section)
}

#[test]
fn an_empty_section_is_the_defaults_and_remote_is_local() {
    let config = parse(serde_json::json!({})).expect("an empty section parses");
    assert_eq!(config, PipelineConfig::default());
    assert_eq!(config.remote, None, "no remote means the run stays local");
}

#[test]
fn a_remote_url_round_trips_and_absent_fields_stay_default() {
    let config = parse(serde_json::json!({
        "remote": {"url": "http://gpu.example:47823"}
    }))
    .expect("a remote section parses");
    assert_eq!(
        config.remote,
        Some(RemoteConfig {
            url: "http://gpu.example:47823".to_owned()
        })
    );
    let defaults = PipelineConfig::default();
    assert_eq!(config.detector, defaults.detector);
    assert_eq!(config.recognizer, defaults.recognizer);
    assert_eq!(config.inpainter, defaults.inpainter);
    assert_eq!(config.translator, defaults.translator);

    let written = serde_json::to_value(&config).expect("the section serializes");
    assert_eq!(written["remote"]["url"], "http://gpu.example:47823");
    assert_eq!(parse(written).expect("it parses back"), config);
}

#[test]
fn an_explicit_null_remote_is_a_local_run() {
    // The preferences UI writes `remote: null` when the address is cleared.
    let config = parse(serde_json::json!({"remote": null})).expect("null remote parses");
    assert_eq!(config.remote, None);
    assert_eq!(config, PipelineConfig::default());
}

#[test]
fn a_remote_without_a_url_fails_closed() {
    assert!(parse(serde_json::json!({"remote": {}})).is_err());
    assert!(parse(serde_json::json!({"remote": {"url": 47823}})).is_err());
}

#[test]
fn unknown_stage_model_ids_fail_to_parse() {
    // Model ids are closed enums (kebab-case); a typo must not silently
    // become another model when the section is loaded.
    for section in [
        serde_json::json!({"detector": {"model": "koharu-layout"}}),
        serde_json::json!({"recognizer": {"model": "hayai"}}),
        serde_json::json!({"inpainter": {"model": "lama-xl"}}),
        serde_json::json!({"inpainter": {"fill": "lama-xl"}}),
    ] {
        assert!(parse(section.clone()).is_err(), "{section}");
    }
}

#[test]
fn known_stage_model_ids_parse() {
    let config = parse(serde_json::json!({
        "detector": {"model": "koharu-layout-highres", "onomatopoeia": true},
        "recognizer": {"model": "paddle-ocr-vl"},
        "inpainter": {"model": "mi-gan", "fill": "flux3-klein"},
    }))
    .expect("known model ids parse");
    assert!(config.detector.onomatopoeia);
    assert_eq!(format!("{}", config.recognizer.model), "PaddleOCR-VL");
    assert_eq!(format!("{}", config.inpainter.model), "MI-GAN");
    assert_eq!(format!("{}", config.inpainter.fill), "FLUX.3 Klein");
}

#[test]
fn detection_threshold_boundaries() {
    // 0 and 1 are inside the range the existing config test checks around.
    for value in [0.0, 1.0] {
        let section =
            serde_json::json!({"detector": {"thresholds": {"text": value, "onomatopoeia": value}}});
        assert!(parse(section.clone()).is_ok(), "{section}");
    }
    for value in [-0.1, 1.1] {
        let section = serde_json::json!({"detector": {"thresholds": {"text": value}}});
        assert!(parse(section.clone()).is_err(), "{section}");
        let section = serde_json::json!({"detector": {"thresholds": {"onomatopoeia": value}}});
        assert!(parse(section.clone()).is_err(), "{section}");
    }
    // No threshold (the model's own) parses and stays unset.
    let config = parse(serde_json::json!({"detector": {"thresholds": {"text": null}}}))
        .expect("a null threshold parses");
    assert_eq!(config.detector.thresholds.text, None);
}

#[test]
fn a_full_section_round_trips() {
    let config = parse(serde_json::json!({
        "detector": {"model": "koharu-layout-highres", "style": true, "dilation": 4,
                     "thresholds": {"text": 0.3}},
        "recognizer": {"model": "baberu-ocr"},
        "inpainter": {"model": "powerpaint", "prompt": "remove the lettering"},
        "translator": {"model": "acme/translator", "target": "en",
                       "instructions": "keep names", "vision": true},
        "remote": {"url": "http://127.0.0.1:47823"},
    }))
    .expect("a full section parses");
    let written = serde_json::to_value(&config).expect("the section serializes");
    assert_eq!(parse(written).expect("it parses back"), config);
}

#[test]
fn a_whole_run_remote_url_must_be_http_or_https() {
    for url in [
        "",
        "ftp://gpu.example",
        "not a url",
        "ws://gpu.example",
        "http://",
    ] {
        let section = serde_json::json!({"remote": {"url": url}});
        assert!(parse(section.clone()).is_err(), "{section}");
    }
    for url in ["http://gpu.example:47823", "https://gpu.example/v1"] {
        let section = serde_json::json!({"remote": {"url": url}});
        assert!(parse(section.clone()).is_ok(), "{section}");
    }
}

#[test]
fn a_whole_run_remote_and_per_stage_remotes_round_trip_together() {
    let config = parse(serde_json::json!({
        "remote": {"url": "http://whole.example:47823"},
        "detector": {"remote": {"base_url": "http://detect.example:8000/v1"}},
        "recognizer": {"remote": {"base_url": "http://ocr.example:8000/v1"}},
        "inpainter": {"remote": {"base_url": "http://inpaint.example:8000/v1"}},
    }))
    .expect("both kinds of remote parse");
    assert_eq!(
        config.remote.as_ref().map(|remote| remote.url.as_str()),
        Some("http://whole.example:47823")
    );
    assert!(config.is_remote_only());
    let written = serde_json::to_value(&config).expect("the section serializes");
    assert_eq!(written["remote"]["url"], "http://whole.example:47823");
    assert_eq!(
        written["detector"]["remote"]["base_url"],
        "http://detect.example:8000/v1"
    );
    assert_eq!(parse(written).expect("it parses back"), config);
}
