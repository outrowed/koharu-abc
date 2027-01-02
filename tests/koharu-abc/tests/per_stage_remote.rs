//! End-to-end runs where every vision stage is delegated to a per-stage
//! remote endpoint, over the documented wire.

use std::sync::Arc;

use anyhow::{Context as _, Result};
use image::GenericImageView as _;
use koharu_abc_e2e::{
    DETECTION_TOKEN, INPAINTING_TOKEN, MockInference, OCR_TOKEN, checker_scan, execute,
    pipeline_config, request, scanned_project, stage_failure,
};
use koharu_pipeline::{Event, Outcome, Pipeline, Stage};
use serde_json::json;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_remote_only_run_sends_detection_ocr_and_inpainting_to_their_endpoints() -> Result<()> {
    koharu_abc_e2e::init();
    let mock = MockInference::start().await?;
    let fixture = scanned_project(&checker_scan())?;
    let config = pipeline_config(json!({
        "detector": {
            "thresholds": {"text": 0.4},
            "remote": {"base_url": format!("{}/v1", mock.url)},
        },
        "recognizer": {
            "remote": {"base_url": mock.url},
        },
        "inpainter": {
            "model": "flux3-klein",
            "prompt": "remove the lettering",
            "remote": {"base_url": format!("{}/v1/images/edits", mock.url)},
        },
    }))?;
    assert!(config.is_remote_only());
    let pipeline = Pipeline::new(config);
    let (run, events) = execute(
        &pipeline,
        Arc::clone(&fixture.session),
        request([Stage::Detect, Stage::Recognize, Stage::Inpaint]),
    )
    .await?;

    assert_eq!(
        events.first(),
        Some(&Event::Queued { run, steps: 3 }),
        "{events:?}"
    );
    assert!(
        matches!(
            events.last(),
            Some(Event::Ended {
                run: ended_run,
                outcome: Outcome::Done,
            }) if *ended_run == run
        ),
        "{events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, Event::Failed { .. })),
        "{events:?}"
    );
    for stage in [Stage::Detect, Stage::Recognize, Stage::Inpaint] {
        let started = events
            .iter()
            .filter(|event| matches!(event, Event::Started { stage: at, .. } if *at == stage))
            .count();
        assert_eq!(started, 1, "{stage}: {events:?}");
        let finished = events
            .iter()
            .filter(|event| matches!(event, Event::Finished { stage: at, .. } if *at == stage))
            .count();
        assert_eq!(finished, 1, "{stage}: {events:?}");
    }

    let requests = mock.requests();
    assert_eq!(requests.len(), 3, "{requests:?}");

    let detect_requests = mock.requests_to("/v1/detect");
    assert_eq!(detect_requests.len(), 1, "{detect_requests:?}");
    let detect = &detect_requests[0];
    let token = format!("Bearer {DETECTION_TOKEN}");
    assert_eq!(detect.authorization.as_deref(), Some(token.as_str()));
    assert_eq!(
        detect.field("model").as_deref(),
        Some("koharu-layout-highres")
    );
    assert_eq!(detect.field("text_threshold").as_deref(), Some("0.4"));
    assert_eq!(detect.field("onomatopoeia_threshold").as_deref(), Some("1"));
    let image = image::load_from_memory(
        &detect
            .part("image")
            .context("the detection image part")?
            .bytes,
    )?;
    assert_eq!(image.dimensions(), (64, 64));

    let ocr_requests = mock.requests_to("/v1/ocr");
    assert_eq!(ocr_requests.len(), 1, "{ocr_requests:?}");
    let ocr = &ocr_requests[0];
    let token = format!("Bearer {OCR_TOKEN}");
    assert_eq!(ocr.authorization.as_deref(), Some(token.as_str()));
    assert_eq!(ocr.field("model").as_deref(), Some("hayai-ocr"));
    assert_eq!(ocr.field("ids").as_deref(), Some("[\"0\"]"));
    assert_eq!(ocr.parts_named("images").len(), 1);

    let edit_requests = mock.requests_to("/v1/images/edits");
    assert_eq!(edit_requests.len(), 1, "{edit_requests:?}");
    let edits = &edit_requests[0];
    let token = format!("Bearer {INPAINTING_TOKEN}");
    assert_eq!(edits.authorization.as_deref(), Some(token.as_str()));
    assert_eq!(edits.field("model").as_deref(), Some("flux3-klein"));
    assert_eq!(
        edits.field("prompt").as_deref(),
        Some("remove the lettering")
    );
    assert_eq!(edits.field("n").as_deref(), Some("1"));
    assert_eq!(edits.field("response_format").as_deref(), Some("b64_json"));
    let image = image::load_from_memory(&edits.part("image").context("the edits image")?.bytes)?;
    let mask = image::load_from_memory(&edits.part("mask").context("the edits mask")?.bytes)?;
    assert_eq!(mask.dimensions(), image.dimensions());
    assert!(mask.color().has_alpha(), "{:?}", mask.color());
    let size = format!("{}x{}", image.width(), image.height());
    assert_eq!(
        edits.field("size").as_deref(),
        Some(size.as_str()),
        "the edits size matches the image sent"
    );

    let session = fixture.session.lock();
    let project = session.project();
    let blocks = project.blocks(fixture.page)?;
    assert_eq!(blocks.len(), 1, "{blocks:?}");
    let (block_id, block) = blocks[0];
    assert_eq!(block.source.content.text(), "こんにちは");
    let layer = project.layer(block_id)?;
    let detection = layer
        .attributes
        .get("koharu")
        .and_then(|namespace| namespace.get("detection"))
        .context("a koharu detection attribute")?;
    assert!(
        detection.get("kernels").is_none(),
        "remote detection leaves kernels empty: {detection}"
    );
    let ocr = layer
        .attributes
        .get("c2pa")
        .and_then(|namespace| namespace.get("ocr"))
        .context("an OCR action")?;
    assert_eq!(ocr["softwareAgent"]["name"].as_str(), Some("Hayai OCR"));
    let inpainting = layer
        .attributes
        .get("c2pa")
        .and_then(|namespace| namespace.get("inpainting"))
        .context("an inpainting action")?;
    assert_eq!(
        inpainting["softwareAgent"]["name"].as_str(),
        Some("FLUX.3 Klein")
    );
    assert_eq!(
        inpainting["parameters"]["prompt"].as_str(),
        Some("remove the lettering")
    );
    assert!(
        !session.tiles(block.cleanup.id, None)?.tiles.is_empty(),
        "the remote redraw is written to the clean-up"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_detection_endpoint_fails_the_page_without_running_locally() -> Result<()> {
    koharu_abc_e2e::init();
    let mock = MockInference::failing("/v1/detect", 503, "detector unavailable").await?;
    let fixture = scanned_project(&checker_scan())?;
    let config = pipeline_config(json!({
        "detector": {"remote": {"base_url": mock.url}},
    }))?;
    let pipeline = Pipeline::new(config);
    let (run, events) = execute(
        &pipeline,
        Arc::clone(&fixture.session),
        request([Stage::Detect]),
    )
    .await?;

    let (page, stage, reason) = stage_failure(&events).context("a failed stage event")?;
    assert_eq!(page, fixture.page);
    assert_eq!(stage, Stage::Detect);
    assert!(reason.contains("HTTP 503"), "{reason}");
    assert!(reason.contains("detector unavailable"), "{reason}");
    assert_eq!(
        events.last(),
        Some(&Event::Ended {
            run,
            outcome: Outcome::Done,
        }),
        "{events:?}"
    );
    assert_eq!(mock.requests_to("/v1/detect").len(), 1);
    let session = fixture.session.lock();
    assert!(session.project().blocks(fixture.page)?.is_empty());
    Ok(())
}
