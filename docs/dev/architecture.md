# Architecture

Koharu ABC splits Koharu into a desktop client and a processing server. The desktop app owns the project, the canvas, and every edit; the **processing server** (`koharu-server`) exposes the pipeline over HTTP so detection, OCR, inpainting, and whole runs execute on a machine with the GPU. Editing never leaves the app.

The design intents behind the split are in [Design intent](../design-intent.md).

The design keeps one rule: a remote stage writes what a local one would. The writeback path, ids, undo steps, and event stream are the same whether a model ran in this process or on another machine.

## Components

| Component | Where | Responsibility |
| --- | --- | --- |
| `packages/koharu` | desktop UI | Settings, page list, canvas, activity center. Reads and writes the project through the generated IPC protocol. |
| `koharu-desktop` | desktop process | Tauri commands, preferences, secrets, project and export handling, the agent. |
| `koharu-scene` | shared | Project file, pages, layers, edits, undo history, snapshots and replay. |
| `koharu-pipeline` | shared | Runs stages over pages and blocks; scheduling, model residency, and the remote clients. |
| `koharu-server` | GPU host | Axum server around one `Pipeline`; accepts whole runs and single-stage calls. |
| `koharu-ml`, `koharu-llm`, `koharu-runtime` | shared | Vision and language models, and the native runtimes and model store. |

The desktop and the server are two binaries over the same crates. The server has no UI and no project store of its own beyond a temporary folder for each run.

## Two remote paths

A stage runs at its configured location. There are two independent ways to move work off the desktop, and they do not mix:

| | Per-stage remote | Whole-run remote |
| --- | --- | --- |
| What is remote | One vision stage at a time | The entire run |
| Configured by | `[pipeline.detector.remote]`, `[pipeline.recognizer.remote]`, `[pipeline.inpainter.remote]` | `[pipeline.remote]` |
| Desktop setting | **Run remotely** under a stage | **Processing server** section |
| Wire | Multipart calls to three endpoints | One zstd-compressed request and a framed stream |
| Who holds the project | The desktop | The server, in a temporary project |
| Models | The server's, chosen by the call's `model` field | The desktop's settings, sent in the request |
| Translation | Stays local or hosted | Runs on the server like any other stage |

Whole-run remote takes precedence over per-stage endpoints: when `pipeline.remote` is set, the desktop clears the whole-run field and sends the rest of its settings in the request; the server then clears any per-stage endpoints before running. This is deliberate: a server must not call another server (see `prepare` in `crates/koharu-server/src/lib.rs`).

## Per-stage remote flow

The pipeline runs normally, but a stage with a `remote` endpoint never loads a local model and never takes a GPU turn. It calls the endpoint instead and feeds the result into the normal writeback path.

```
stage task
   |
   |-- remote set? -- yes --> POST /v1/detect | /v1/ocr | /v1/images/edits
   |                            (multipart, optional bearer token)
   |                              |
   |                              v
   |                          validated result
   |                              |
   `-- no ----------------------> local model, same result shape
                                  |
                                  v
                       scene edit: same undos, same ids
```

- **Detection** sends the page as a PNG plus `model`, `text_threshold`, and `onomatopoeia_threshold`; the answer is a detection list with a mask per block. A remote detector has no font model, so lettering style kernels stay empty even when **Style detection** is on.
- **OCR** sends up to 256 crops and their ids; the answer must match the ids exactly.
- **Inpainting** uses the OpenAI-compatible `POST /v1/images/edits` shape: the image, an RGBA mask where transparent marks the redraw region, `model`, `n=1`, `size`, `response_format=b64_json`, and a `prompt` only for models that take one.
- Each stage has its own secret name; the desktop keeps them in the encrypted store, the server reads them from `KOHARU_SECRET_*` when it is acting as a client.

`is_remote_only()` is true when all three vision stages have endpoints: a local run then loads no vision model at all. Translation has no per-stage endpoint; it is local, a hosted provider, or part of a whole-run request.

## Whole-run flow

The desktop snapshots each page as an edit that recreates it under the same ids, packages the project metadata, those snapshots, and the request (target, stages, and settings), compresses the lot with zstd, and posts it to `/v1/runs`.

```
desktop                                      server
  snapshot pages + request                     |
  zstd JSON ---------------------------------> create temp project, replay pages
                                               record edits from now on
                                               run the request with its own models
  replay Applied edits <---------------------- stream: length-prefixed zstd frames
  relay Event frames                             {kind: applied} and {kind: event}
  under the local run id
```

- One run holds the GPU lane until it ends. A second run, or a stage call, is refused with 409 rather than queued.
- A run whose client disconnects stops.
- The project must hold still: an edit that no longer replays fails the run at that point, and what was written before stays.
- A translation conversation lasts one run, because each run is a fresh temporary project.
- The server strips `remote` and every per-stage endpoint from the request's config, so a malicious or stale client cannot make it forward work.

The client's events keep the run id they had locally: `relay_event` rewrites the server's id to the desktop run id, so the activity center and undo history read the same as for a local run.

## Wire contracts

Both wires are declared in `crates/koharu-pipeline/src/remote.rs` and `stage_remote.rs`. The server implements them in `crates/koharu-server`.

- **Whole-run**: `POST /v1/runs` with a zstd-compressed JSON body of `RemoteRun { meta, pages, request }`. The answer is a stream of frames, each a four-byte little-endian length followed by zstd JSON of `Message`, which is either `{kind: "event", event}` or `{kind: "applied", applied}`. The server flushes recorded edits before the event that follows them.
- **Per-stage**: multipart form requests to `/v1/detect`, `/v1/ocr`, and `/v1/images/edits`; JSON answers. `GET /v1/models` lists the catalog. The per-stage contract is intentionally wider than this repo: any server that answers these three endpoints with valid shapes works.

The exact fields, limits, and errors are in [Remote execution reference](remote-execution.md).

## Invariants

These are the properties the code is written to preserve. A change that breaks one is a design change, not an implementation detail.

1. **One GPU lane.** A run and each inference call share a mutex. Holding it is what makes "one run at a time" true; a busy server refuses with 409 and does not queue.
2. **A remote stage writes like a local one.** The result goes through the same scene edit path, producing the same undo step and ids. A remote run must replay cleanly, or it fails there.
3. **Per-stage endpoints are stateless.** Each call carries its image and model name; the server keeps no session between calls.
4. **Whole-run is authoritative.** When `pipeline.remote` is set, it wins; the server runs using the settings in the request, with its own remote fields stripped.
5. **Auth is opt-out only on loopback.** Binding anywhere but loopback requires `KOHARU_SERVER_TOKEN`; with a token set, every route except `/v1/health` requires `Authorization: Bearer`.
6. **Fail closed.** Unknown model names, malformed masks, out-of-range thresholds, and wrong-dimension images are rejected with a stated reason, not coerced.
7. **Secrets are never in TOML.** The desktop encrypts them with an age key held by the OS credential store; the server reads `KOHARU_SECRET_<NAME>` from the environment.

## Extension points

- **Add or change a stage's execution behavior** in `koharu-pipeline`: keep local and remote implementations converging on the same stage result and scene writeback path.
- **Add a compatible per-stage service** by implementing the documented `/v1/detect`, `/v1/ocr`, and `/v1/images/edits` shapes. Keep model resolution, validation, and response semantics explicit; a server may expose only the stages it supports.
- **Add another client or transport** by preserving the whole-run snapshot/replay contract: it must return recorded edits with their ids before the corresponding events, and fail clearly when edits cannot replay.
- **Expose additional server functionality** in `koharu-server` only with an explicit route, auth behavior, request/response contract, and GPU-lane policy. The lane is shared; parallel model execution is not an implicit extension.

## Boundaries and trade-offs

- **The server is a pipeline, not an application.** It has no project database, no UI, and no user accounts. A run's temporary project lives in a `tempfile` directory for the length of the stream.
- **Whole-run loses conversation continuity.** Each run starts a new server project, so a translator chat cannot span runs.
- **Per-stage batching is per call.** OCR sends up to 256 crops in one request; detection and inpainting take one image each, matching the model interfaces.
- **Server config is mostly defaults.** The server starts from `PipelineConfig::default()`; whole-run requests carry the client's settings. `[providers.*]` in its `~/.koharu/config.toml` still applies for hosted translation, since provider lookup reads that file.
- **Transport security is out of scope.** The server speaks plain HTTP. TLS and access control belong to a reverse proxy in front of it.

## Scope and limitations

- The per-stage bearer tokens have no Settings field yet; only whole-run has a token field. Until that is added, per-stage remote against a token-protected server returns 401 unless the secrets are set another way.
- There is no `/v1/translate` endpoint; translation is not a per-stage remote stage.
