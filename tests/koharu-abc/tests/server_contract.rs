//! The per-stage client against the real processing server's inference
//! routes: token checking and model-name resolution happen before any model
//! loads, so these run without weights.

use std::sync::Arc;

use anyhow::{Context as _, Result};
use koharu_abc_e2e::{
    DETECTION_TOKEN, INPAINTING_TOKEN, OCR_TOKEN, checker_scan, execute, pipeline_config,
    project_with_block, request, scanned_project, serve, stage_failure,
};
use koharu_pipeline::{Event, Outcome, Pipeline, Stage};
use serde_json::json;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_real_server_reports_unknown_detector_models_and_missing_tokens_to_the_client()
-> Result<()> {
    koharu_abc_e2e::init();
    let fixture = scanned_project(&checker_scan())?;

    let accepted_auth = serve(Some(DETECTION_TOKEN)).await?;
    let config = pipeline_config(json!({
        "detector": {"remote": {"base_url": accepted_auth.url, "model": "not-a-model"}},
    }))?;
    let pipeline = Pipeline::new(config);
    let (_, events) = execute(
        &pipeline,
        Arc::clone(&fixture.session),
        request([Stage::Detect]),
    )
    .await?;
    let (page, stage, reason) = stage_failure(&events).context("a failed stage event")?;
    assert_eq!(page, fixture.page);
    assert_eq!(stage, Stage::Detect);
    assert!(reason.contains("HTTP 400"), "{reason}");
    assert!(
        reason.contains("unsupported detector model 'not-a-model'"),
        "{reason}"
    );

    let rejected_auth = serve(Some("another-token")).await?;
    let config = pipeline_config(json!({
        "detector": {"remote": {"base_url": rejected_auth.url, "model": "not-a-model"}},
    }))?;
    let pipeline = Pipeline::new(config);
    let (_, events) = execute(
        &pipeline,
        Arc::clone(&fixture.session),
        request([Stage::Detect]),
    )
    .await?;
    let (_, stage, reason) = stage_failure(&events).context("a failed stage event")?;
    assert_eq!(stage, Stage::Detect);
    assert!(reason.contains("HTTP 401"), "{reason}");
    assert!(reason.contains("a token is needed"), "{reason}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_real_server_checks_the_ocr_route_before_loading_a_model() -> Result<()> {
    koharu_abc_e2e::init();
    let fixture = project_with_block(&checker_scan(), true)?;
    let server = serve(Some(OCR_TOKEN)).await?;
    let config = pipeline_config(json!({
        "recognizer": {"remote": {"base_url": server.url, "model": "not-an-ocr-model"}},
    }))?;
    let pipeline = Pipeline::new(config);
    let (_, events) = execute(
        &pipeline,
        Arc::clone(&fixture.session),
        request([Stage::Recognize]),
    )
    .await?;

    let (page, stage, reason) = stage_failure(&events).context("a failed stage event")?;
    assert_eq!(page, fixture.page);
    assert_eq!(stage, Stage::Recognize);
    assert!(reason.contains("HTTP 400"), "{reason}");
    assert!(
        reason.contains("unsupported OCR model 'not-an-ocr-model'"),
        "{reason}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_real_server_checks_the_edits_route_before_loading_a_model() -> Result<()> {
    koharu_abc_e2e::init();
    let fixture = project_with_block(&checker_scan(), false)?;
    let server = serve(Some(INPAINTING_TOKEN)).await?;
    let config = pipeline_config(json!({
        "inpainter": {
            "remote": {"base_url": server.url, "model": "not-an-inpainting-model"},
        },
    }))?;
    let pipeline = Pipeline::new(config);
    let (_, events) = execute(
        &pipeline,
        Arc::clone(&fixture.session),
        request([Stage::Inpaint]),
    )
    .await?;

    let Some(Event::Ended {
        outcome:
            Outcome::Failed {
                page,
                stage,
                reason,
            },
        ..
    }) = events.last()
    else {
        panic!("the run ends failed: {events:?}");
    };
    assert_eq!(*page, fixture.page);
    assert_eq!(*stage, Stage::Inpaint);
    assert!(reason.contains("HTTP 400"), "{reason}");
    assert!(
        reason.contains("unsupported inpainting model 'not-an-inpainting-model'"),
        "{reason}"
    );
    Ok(())
}
