//! Whole-run remote execution: the desktop pipeline sends a run and its pages
//! to a real processing server, and the server's edits come back into the open
//! project.

use std::sync::Arc;

use anyhow::{Context as _, Result};
use image::{Rgb, RgbImage};
use koharu_abc_e2e::{
    MockInference, SERVER_TOKEN, blank_project, event_run, execute, pipeline_config,
    project_with_block, request, serve,
};
use koharu_pipeline::{Event, Outcome, Pipeline, Stage};
use serde_json::json;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_whole_run_streams_the_servers_edits_back_into_the_open_project() -> Result<()> {
    koharu_abc_e2e::init();
    let mock = MockInference::start().await?;
    let server = serve(Some(SERVER_TOKEN)).await?;
    let scan = RgbImage::from_pixel(64, 64, Rgb([255, 255, 255]));
    let fixture = project_with_block(&scan, false)?;
    let config = pipeline_config(json!({
        "remote": {"url": server.url},
        "detector": {"remote": {"base_url": mock.url}},
        "recognizer": {"remote": {"base_url": mock.url}},
        "inpainter": {"remote": {"base_url": mock.url}},
    }))?;
    let pipeline = Pipeline::new(config);
    let (run, events) = execute(
        &pipeline,
        Arc::clone(&fixture.session),
        request([Stage::Inpaint]),
    )
    .await?;

    assert_eq!(
        events.first(),
        Some(&Event::Queued { run, steps: 1 }),
        "{events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, Event::Started { page, stage: Stage::Inpaint, .. } if *page == fixture.page)),
        "{events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, Event::Finished { page, stage: Stage::Inpaint, .. } if *page == fixture.page)),
        "{events:?}"
    );
    assert!(
        events.iter().all(|event| event_run(event) == run),
        "the relayed events carry the local run id: {events:?}"
    );
    assert_eq!(
        events.last(),
        Some(&Event::Ended {
            run,
            outcome: Outcome::Done,
        }),
        "{events:?}"
    );

    assert!(
        mock.requests().is_empty(),
        "the server strips per-stage remotes from a whole run: {:?}",
        mock.requests()
    );
    assert!(
        server.pipeline.told().iter().any(|event| matches!(
            event,
            Event::Ended {
                outcome: Outcome::Done,
                ..
            }
        )),
        "the server ran the request"
    );

    let session = fixture.session.lock();
    let project = session.project();
    let blocks = project.blocks(fixture.page)?;
    assert_eq!(blocks.len(), 1, "{blocks:?}");
    let (block_id, block) = blocks[0];
    let layer = project.layer(block_id)?;
    let inpainting = layer
        .attributes
        .get("c2pa")
        .and_then(|namespace| namespace.get("inpainting"))
        .context("an inpainting action")?;
    assert_eq!(inpainting["softwareAgent"]["name"].as_str(), Some("Koharu"));
    assert_eq!(inpainting["parameters"]["fill"].as_str(), Some("color"));
    assert!(
        !session.tiles(block.cleanup.id, None)?.tiles.is_empty(),
        "the replayed edit filled the clean-up"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_whole_run_with_a_mismatched_token_ends_failed() -> Result<()> {
    koharu_abc_e2e::init();
    let server = serve(Some("another-servers-token")).await?;
    let fixture = blank_project()?;
    let config = pipeline_config(json!({"remote": {"url": server.url}}))?;
    let pipeline = Pipeline::new(config);
    let (run, events) = execute(
        &pipeline,
        Arc::clone(&fixture.session),
        request([Stage::Detect]),
    )
    .await?;

    let Some(Event::Ended {
        run: ended_run,
        outcome:
            Outcome::Failed {
                page,
                stage,
                reason,
            },
    }) = events.last()
    else {
        panic!("the run ends failed: {events:?}");
    };
    assert_eq!(*ended_run, run);
    assert_eq!(*page, fixture.page);
    assert_eq!(*stage, Stage::Detect);
    assert!(reason.contains("401"), "{reason}");
    assert!(reason.contains("a token is needed"), "{reason}");
    Ok(())
}
