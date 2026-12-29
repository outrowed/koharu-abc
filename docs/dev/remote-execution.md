# Remote execution reference

This is the wire contract of `koharu-server` and the desktop-side settings that drive it. It is written for someone implementing a client or a compatible server, and for anyone debugging a run. User-facing setup and settings guidance lives in [Server-client setup](../user/server-client-setup.md) and [Desktop configuration](../user/desktop-configuration.md).

Source of truth:

- Whole-run wire: `crates/koharu-pipeline/src/remote.rs`
- Per-stage wire: `crates/koharu-pipeline/src/stage_remote.rs`
- Server routes: `crates/koharu-server/src/lib.rs`, `inference.rs`

## Server process

```
koharu-server [--bind ADDRESS]
```

| Item | Value |
| --- | --- |
| Bind default | `127.0.0.1:47823` |
| Log filter | `RUST_LOG`, default `info` |
| Token | `KOHARU_SERVER_TOKEN`; empty counts as unset |
| Non-loopback bind without token | startup fails with `listening on <addr> needs KOHARU_SERVER_TOKEN set` |
| Server-side secrets | `KOHARU_SECRET_<NAME>`; name uppercased, every non-alphanumeric becomes `_` |
| Server config file | `~/.koharu/config.toml`; the server does not load `[pipeline]` from it but provider lookup (`[providers.*]`) does read it |
| Model and runtime store | `~/.local/share/Koharu/store` (`/root/.local/share` in the Docker image) |

The server starts `Pipeline::new(PipelineConfig::default())`. There is no server-side command-line option for model choice; per-stage calls name a model, and whole-run calls carry the client's config.

Auth: when a token is configured, every request except `GET /v1/health` must carry `Authorization: Bearer <token>`. A missing or wrong token is `401`. Run failures answer plain text; inference failures answer `{"error": "..."}`.

## Routes

| Method | Path | Body | Answer |
| --- | --- | --- | --- |
| GET | `/v1/health` | - | `ok`, no auth |
| POST | `/v1/runs` | zstd JSON `RemoteRun` | framed zstd stream of `Message` |
| GET | `/v1/models` | - | JSON model catalog |
| POST | `/v1/detect` | multipart | JSON detections |
| POST | `/v1/ocr` | multipart | JSON texts by id |
| POST | `/v1/images/edits` | multipart | JSON base64 image |

`/` has no route; the server serves no web UI.

### Concurrency and limits

| Case | Behavior |
| --- | --- |
| Second `/v1/runs` while one is active | `409` `another run is going on` |
| Any inference call while a run or call is active | `409` `another call is going on` |
| Request body limit (inference routes) | 64 MiB, counted while streaming |
| Image side | 8192 px |
| Image pixels | 64 Mpx (decoder working set capped at 512 MiB) |
| OCR crops per call | 256 |
| Text field size | 64 KiB |
| Detection threshold fields | finite, `0..=1` |

The lane is a `tokio::sync::Mutex`; a run holds it for the life of the stream, an inference call only around its model call. There is no queue and no fairness.

### POST /v1/runs

Request body: `RemoteRun` serialized as JSON, zstd-compressed (level 3).

```text
RemoteRun {
  meta:    Meta,             // project metadata (name, glossary, styles, ...)
  pages:   Vec<Applied>,     // snapshots; each an Edit plus the ids it made
  request: Request { target, stages: BTreeSet<Stage>, config: Option<PipelineConfig> }
}
```

`Stage` values: `detect`, `recognize`, `inpaint`, `translate`.

The server creates a temporary project, replays the pages, turns recording on, strips `remote` from the request's config, and runs. Response frames are each a 4-byte little-endian length followed by zstd-compressed JSON:

```text
{ "kind": "applied", "applied": Applied }
{ "kind": "event",   "event":   Event }
```

`Event` is tagged `kind` with snake_case: `queued`, `started`, `finished`, `failed`, `ended`. The server emits all recorded edits before each event.

Errors: `400` undecodable body, replay failure, or planning failure; `409` busy; `401` missing token; `500` internal failure.

### POST /v1/detect

Multipart fields:

| Field | Required | Notes |
| --- | --- | --- |
| `image` | yes | PNG (any format the image crate reads); one image |
| `model` | no | display name, kebab id, or alias; omitted uses the server default |
| `text_threshold` | no | 0 to 1 |
| `onomatopoeia_threshold` | no | 0 to 1; client sends `1` when onomatopoeia is off |
| `bubble_threshold`, `panel_threshold` | no | accepted, currently unused by the client |

Answer:

```json
{
  "image_width": 1200,
  "image_height": 1600,
  "detections": [
    {
      "label_id": 0,
      "label": "text",
      "score": 0.93,
      "bbox": [x0, y0, x1, y1],
      "area": 1240,
      "mask": { "x": 0, "y": 0, "width": 1200, "height": 1600, "pixels_b64": "..." }
    }
  ]
}
```

Labels are `text` (0), `onomatopoeia` (1), `bubble` (2), `panel` (3). A mask is required; its bounds must lie inside the image. The client caps detections at 4096 and checks scores, bounds, and mask geometry before accepting the answer. Remote detection does not return style kernels.

### POST /v1/ocr

Multipart fields:

| Field | Required | Notes |
| --- | --- | --- |
| `images` | yes | repeated, 1 to 256 crops |
| `ids` | yes | JSON array of strings, same count as `images`, unique |
| `model` | no | model name or alias |

Answer:

```json
{ "results": [ { "id": "r1", "text": "こんにちは" } ] }
```

A positional `{ "texts": [...] }` answer is also accepted. When `results` carry ids, every requested id must be present exactly once; a mixed or missing mapping is rejected rather than guessed. All crop pixels together are capped at 64 Mpx.

### POST /v1/images/edits

Multipart fields:

| Field | Required | Notes |
| --- | --- | --- |
| `image` | yes | PNG |
| `mask` | yes | same dimensions as image |
| `model` | no | model name or alias |
| `prompt` | no | omitted for promptless models; server uses its remove-text default when absent |
| `n` | no | must be `1` |
| `size` | no | `WxH` |
| `response_format` | no | `b64_json` only; `url` is refused with `400` |
| `steps`, `strength`, `guidance_scale`, `seed`, `negative_prompt` | no | accepted and ignored |

Mask semantics: an RGBA mask's alpha marks the redraw region (transparent = redraw). An opaque mask with no alpha is treated as grayscale, where light pixels mark the redraw region.

Answer: `{"data":[{"b64_json":"..."}]}` with an RGB PNG resized back to the input dimensions if needed.

### GET /v1/models

```json
{ "object": "list", "data": [ { "id": "Koharu Layout HighRes", "object": "model", "owned_by": "koharu" } ] }
```

Ids are the display names of every detector, recognizer, and inpainter variant.

## Model names

A call's `model` may be a display name, the kebab-case slug derived from the display name, the config id, or a listed alias. Omitted or blank uses the pipeline default for that stage. An unknown name is `400` with `unsupported <stage> model '<name>'; offered: ...`.

For example, `FLUX.3 Klein` resolves as `FLUX.3 Klein`, `flux-3-klein` (display-derived slug), `flux3-klein` (config id), or `flux2-klein` (alias).

| Stage | Display name | Config id | Aliases |
| --- | --- | --- | --- |
| detect | Koharu Layout HighRes | koharu-layout-highres | koharu-layout-rfdetr-seg-2xl |
| OCR | Manga OCR AR | manga-ocr-ar | manga-ocr |
| OCR | Manga OCR CPT-flex | manga-ocr-cpt-flex | - |
| OCR | Baberu OCR | baberu-ocr | - |
| OCR | Hayai OCR | hayai-ocr | - |
| OCR | PaddleOCR-VL | paddle-ocr-vl | paddleocr-vl-1.6, paddleocr-vl-1.6-manga-lora |
| inpaint | LaMa | lama | - |
| inpaint | Manga Inpainting | manga-inpainting | manga-inpaintor |
| inpaint | MI-GAN | mi-gan | - |
| inpaint | PowerPaint | powerpaint | - |
| inpaint | FLUX.3 Klein | flux3-klein | flux2-klein |
| inpaint | Qwen-Image 2.1 Turbo | qwen-image | qwen-image |
| inpaint | Qwen-Image 2.1 Uncensored | qwen-image-uncensored | - |
| inpaint | Ideogram 4.6 dev | ideogram-4.6 | - |

Defaults: detector `Koharu Layout HighRes`, recognizer `Hayai OCR`, inpainter `LaMa`.

## Desktop configuration keys

```toml
# Whole-run processing server
[pipeline.remote]
url = "http://gpu.example:47823"     # http or https, with a host

# Per-stage endpoints
[pipeline.detector.remote]
base_url = "http://gpu.example:47823"  # root, root/v1, or full endpoint path
model = "Koharu Layout HighRes"        # optional override

[pipeline.recognizer.remote]
base_url = "http://gpu.example:47823"
model = "hayai-ocr"

[pipeline.inpainter.remote]
base_url = "http://gpu.example:47823"
model = "lama"
```

- `base_url` is normalized: a base ending in `/v1` takes the version-less suffix; a base already ending in the endpoint path is used as-is. Embedded credentials, query strings, and fragments are rejected.
- Whole-run `url` is the service root; the client appends `/v1/runs`.
- `model` is the override; blank sends the stage's selected model.

Secrets (desktop, encrypted store; server, environment):

| Purpose | Desktop secret name | Server environment |
| --- | --- | --- |
| Whole-run token | `koharu-server` | `KOHARU_SERVER_TOKEN` (the server's own auth) |
| Detection token | `pipeline-detection` | `KOHARU_SECRET_PIPELINE_DETECTION` |
| OCR token | `pipeline-ocr` | `KOHARU_SECRET_PIPELINE_OCR` |
| Inpainting token | `pipeline-inpainting` | `KOHARU_SECRET_PIPELINE_INPAINTING` |

Other server secrets follow the same rule, such as `KOHARU_SECRET_OPENAI_COMPATIBLE` for the `openai-compatible` provider.

## Client timeouts

Per-stage requests: detect 120 s, OCR 120 s, inpainting 600 s. A whole run has no client-side deadline beyond the HTTP stream; the server stops it when the client disconnects.
