//! Runs on a processing server: the pages a run works on go to the server
//! as snapshots, it runs the request there with its own models, and its
//! events and edits come back. Each edit replays on the open project, so a
//! remote run writes what a local one would, one undo step per stage and
//! page, under the same ids. Its events carry the local run's id.
//!
//! The wire is HTTP: a request's body and each answer frame are JSON
//! compressed with zstd, each frame after its length as four little-endian
//! bytes.

use std::sync::Arc;

use anyhow::{Context as _, bail};
use futures::StreamExt as _;
use koharu_scene::{Applied, Meta, PageId, Session};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio_util::sync::CancellationToken;

use crate::{Event, Outcome, Request, RunId, Stage, event::Events};

/// The secret holding the token a server asks for.
pub const TOKEN: &str = "koharu-server";

/// Where a server runs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct RemoteConfig {
    /// Its address, as `http://host:port`.
    pub url: String,
}

/// What a run sends: its project's metadata, its pages as snapshots in
/// project order, and the request, its settings included.
#[derive(Debug, Serialize, Deserialize)]
pub struct RemoteRun {
    pub meta: Meta,
    pub pages: Vec<Applied>,
    pub request: Request,
}

/// What a server answers with, in order.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Message {
    Event { event: Event },
    Applied { applied: Applied },
}

/// `value` as a request body or frame contents.
pub fn encode<T: Serialize>(value: &T) -> anyhow::Result<Vec<u8>> {
    Ok(zstd::encode_all(serde_json::to_vec(value)?.as_slice(), 3)?)
}

pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> anyhow::Result<T> {
    Ok(serde_json::from_slice(&zstd::decode_all(bytes)?)?)
}

/// `message` as a frame of an answer.
pub fn frame(message: &Message) -> anyhow::Result<Vec<u8>> {
    let body = encode(message)?;
    let mut frame = u32::try_from(body.len())?.to_le_bytes().to_vec();
    frame.extend(body);
    Ok(frame)
}

/// Takes one whole frame off the front of `buffer`, once enough bytes for
/// its header and body are there; `None` leaves the buffer untouched.
fn take_frame(buffer: &mut Vec<u8>) -> anyhow::Result<Option<Message>> {
    let Some(length) = buffer
        .first_chunk::<4>()
        .map(|length| u32::from_le_bytes(*length) as usize)
        .filter(|length| buffer.len() >= 4 + length)
    else {
        return Ok(None);
    };
    let message: Message = decode(&buffer[4..4 + length])?;
    buffer.drain(..4 + length);
    Ok(Some(message))
}

/// The run's outcome: the one the server sent, or the failure `error` at
/// `at`, the last page and stage the server named.
fn ended_outcome(ended: anyhow::Result<Outcome>, at: (Option<PageId>, Stage)) -> Outcome {
    ended.unwrap_or_else(|error| match at {
        (Some(page), stage) => Outcome::Failed {
            page,
            stage,
            reason: format!("{error:#}"),
        },
        // A run with no page fails when it's asked for, not here.
        (None, _) => Outcome::Stopped,
    })
}

/// Tells `event` as the run `id`'s and updates `at` with a started stage;
/// `Some` when the server ended the run.
fn relay_event(
    event: Event,
    id: RunId,
    events: &Events,
    at: &mut (Option<PageId>, Stage),
) -> Option<Outcome> {
    match event {
        Event::Queued { .. } => {}
        Event::Ended { outcome, .. } => return Some(outcome),
        Event::Started { page, stage, .. } => {
            *at = (Some(page), stage);
            events.send(Event::Started {
                run: id,
                page,
                stage,
            });
        }
        Event::Finished { page, stage, .. } => events.send(Event::Finished {
            run: id,
            page,
            stage,
        }),
        Event::Failed {
            page,
            stage,
            reason,
            ..
        } => events.send(Event::Failed {
            run: id,
            page,
            stage,
            reason,
        }),
    }
    None
}

/// Runs `request` on `pages` of `session` at `remote` as the local run `id`,
/// telling `events`, until it ends or `cancel` stops it. Every end, a failure
/// to reach the server too, is told as the run's `Ended`.
pub(crate) async fn run(
    remote: RemoteConfig,
    session: Arc<Mutex<Session>>,
    pages: Vec<PageId>,
    request: Request,
    id: RunId,
    events: Events,
    cancel: CancellationToken,
) {
    // Where a failure is told as being, which `Outcome::Failed` asks for.
    let mut at = (
        pages.first().copied(),
        request.stages.first().copied().unwrap_or(Stage::Detect),
    );
    let ended = tokio::select! {
        ended = exchange(&remote, &session, &pages, request, id, &events, &mut at) => ended,
        () = cancel.cancelled() => Ok(Outcome::Stopped),
    };
    let outcome = ended_outcome(ended, at);
    events.send(Event::Ended { run: id, outcome });
}

async fn exchange(
    remote: &RemoteConfig,
    session: &Arc<Mutex<Session>>,
    pages: &[PageId],
    request: Request,
    id: RunId,
    events: &Events,
    at: &mut (Option<PageId>, Stage),
) -> anyhow::Result<Outcome> {
    let token = koharu_config::secrets::get(TOKEN).await?;
    let body = {
        let session = Arc::clone(session);
        let pages = pages.to_vec();
        tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
            let session = session.lock();
            let pages = pages
                .iter()
                .enumerate()
                .map(|(index, page)| session.snapshot(*page, index))
                .collect::<koharu_scene::Result<Vec<_>>>()?;
            let meta = session.project().meta().clone();
            encode(&RemoteRun {
                meta,
                pages,
                request,
            })
        })
        .await??
    };
    let url = format!("{}/v1/runs", remote.url.trim_end_matches('/'));
    let mut asked = reqwest::Client::new().post(&url).body(body);
    if let Some(token) = token {
        use koharu_config::secrets::ExposeSecret as _;
        asked = asked.bearer_auth(token.expose_secret());
    }
    let answer = asked
        .send()
        .await
        .with_context(|| format!("couldn't reach the processing server at {}", remote.url))?;
    if !answer.status().is_success() {
        let status = answer.status();
        let text = answer.text().await.unwrap_or_default();
        bail!("the processing server answered {status}: {text}");
    }
    let mut stream = answer.bytes_stream();
    let mut buffer = Vec::new();
    loop {
        // Every whole frame the buffer holds, in order.
        while let Some(message) = take_frame(&mut buffer)? {
            match message {
                Message::Applied { applied } => {
                    let session = Arc::clone(session);
                    tokio::task::spawn_blocking(move || session.lock().replay(applied))
                        .await?
                        .context("the project changed under the run")?;
                }
                Message::Event { event } => {
                    if let Some(outcome) = relay_event(event, id, events, at) {
                        return Ok(outcome);
                    }
                }
            }
        }
        match stream.next().await {
            Some(chunk) => buffer.extend_from_slice(&chunk?),
            None => bail!("the processing server closed the run before it ended"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_and_decode_round_trip_a_message() {
        let original = Message::Event {
            event: Event::Ended {
                run: RunId(7),
                outcome: Outcome::Done,
            },
        };
        let bytes = encode(&original).expect("encoded");
        let decoded: Message = decode(&bytes).expect("decoded");
        match decoded {
            Message::Event { event } => assert_eq!(
                event,
                Event::Ended {
                    run: RunId(7),
                    outcome: Outcome::Done,
                }
            ),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn frame_prefixes_the_body_with_its_length_in_little_endian() {
        let framed = frame(&Message::Event {
            event: Event::Ended {
                run: RunId(1),
                outcome: Outcome::Done,
            },
        })
        .expect("framed");
        let prefix: [u8; 4] = framed[..4].try_into().expect("four bytes");
        let length = u32::from_le_bytes(prefix) as usize;
        assert_eq!(length, framed.len() - 4);
        let body: Message = decode(&framed[4..]).expect("the frame's body");
        assert!(matches!(body, Message::Event { .. }));
    }

    #[test]
    fn take_frame_waits_for_a_whole_header_and_body() -> anyhow::Result<()> {
        let framed = frame(&Message::Event {
            event: Event::Ended {
                run: RunId(3),
                outcome: Outcome::Done,
            },
        })?;
        let mut buffer = framed[..3].to_vec();
        assert!(take_frame(&mut buffer)?.is_none());
        assert_eq!(buffer.len(), 3);
        buffer.extend_from_slice(&framed[3..4]);
        assert!(take_frame(&mut buffer)?.is_none());
        assert_eq!(buffer.len(), 4);
        buffer.extend_from_slice(&framed[4..framed.len() - 1]);
        assert!(take_frame(&mut buffer)?.is_none());
        buffer.extend_from_slice(&framed[framed.len() - 1..]);
        assert!(matches!(
            take_frame(&mut buffer)?,
            Some(Message::Event { .. })
        ));
        assert!(buffer.is_empty());
        Ok(())
    }

    #[test]
    fn take_frame_leaves_following_frames_in_the_buffer() -> anyhow::Result<()> {
        let first = frame(&Message::Event {
            event: Event::Finished {
                run: RunId(4),
                page: PageId(uuid::Uuid::nil()),
                stage: Stage::Detect,
            },
        })?;
        let second = frame(&Message::Event {
            event: Event::Ended {
                run: RunId(4),
                outcome: Outcome::Done,
            },
        })?;
        let mut buffer: Vec<u8> = first.iter().chain(&second).copied().collect();
        assert!(matches!(
            take_frame(&mut buffer)?,
            Some(Message::Event { .. })
        ));
        assert_eq!(buffer, second);
        assert!(matches!(
            take_frame(&mut buffer)?,
            Some(Message::Event { .. })
        ));
        assert!(buffer.is_empty());
        Ok(())
    }

    #[test]
    fn take_frame_errors_on_a_corrupt_body() {
        let mut buffer = 3u32.to_le_bytes().to_vec();
        buffer.extend_from_slice(b"not zstd");
        assert!(take_frame(&mut buffer).is_err());
    }

    #[test]
    fn relay_event_updates_the_failure_position_and_forwards_page_events() {
        let events = Events::new();
        let page = PageId(uuid::Uuid::nil());
        let other = PageId(uuid::Uuid::from_u128(9));
        let mut at = (Some(other), Stage::Detect);
        // Queued is the client's own, told before the request went out.
        assert!(
            relay_event(
                Event::Queued {
                    run: RunId(99),
                    steps: 1,
                },
                RunId(2),
                &events,
                &mut at,
            )
            .is_none()
        );
        assert_eq!(at, (Some(other), Stage::Detect));
        assert!(events.told().is_empty());

        assert!(
            relay_event(
                Event::Started {
                    run: RunId(99),
                    page,
                    stage: Stage::Recognize,
                },
                RunId(2),
                &events,
                &mut at,
            )
            .is_none()
        );
        assert_eq!(at, (Some(page), Stage::Recognize));
        assert!(
            relay_event(
                Event::Finished {
                    run: RunId(99),
                    page,
                    stage: Stage::Recognize,
                },
                RunId(2),
                &events,
                &mut at,
            )
            .is_none()
        );
        let told = events.told();
        assert_eq!(
            told,
            [
                Event::Started {
                    run: RunId(2),
                    page,
                    stage: Stage::Recognize,
                },
                Event::Finished {
                    run: RunId(2),
                    page,
                    stage: Stage::Recognize,
                },
            ]
        );
        let failed = Outcome::Failed {
            page,
            stage: Stage::Recognize,
            reason: "stopped".to_owned(),
        };
        assert_eq!(
            relay_event(
                Event::Ended {
                    run: RunId(99),
                    outcome: failed.clone(),
                },
                RunId(2),
                &events,
                &mut at,
            ),
            Some(failed)
        );
    }

    #[test]
    fn ended_outcome_fails_at_the_last_page_and_stage_or_stops_without_one() {
        let page = PageId(uuid::Uuid::nil());
        assert_eq!(
            ended_outcome(Ok(Outcome::Done), (Some(page), Stage::Detect)),
            Outcome::Done
        );
        let failed = ended_outcome(
            Err(anyhow::anyhow!("the processing server answered 503: busy")),
            (Some(page), Stage::Recognize),
        );
        match failed {
            Outcome::Failed {
                page: at,
                stage,
                reason,
            } => {
                assert_eq!(at, page);
                assert_eq!(stage, Stage::Recognize);
                assert!(reason.contains("503"), "{reason}");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            ended_outcome(Err(anyhow::anyhow!("failed")), (None, Stage::Detect)),
            Outcome::Stopped
        );
    }
}
