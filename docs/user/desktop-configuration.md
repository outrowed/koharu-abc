# Desktop configuration

This page covers the Koharu ABC desktop app: the Settings screens that choose where a stage runs, the `config.toml` sections behind them, and where secrets live. For upstream settings (appearance, canvas, keyboard, hardware, translation providers), see the existing [Settings reference](../../packages/docs/reference/settings.mdx).

## Settings → Pipeline

Every model choice lives here, one section per stage, in the order the stages run. Each section starts with its model picker, then the stage's options, then, for the three vision stages, the **Run remotely** fields.

### Detector

- **Model**: `Koharu Layout HighRes` (the only detector).
- **Run remotely**: a switch that reveals **Base URL** and **Model override (optional)**.
- **Onomatopoeia**: whether sound effects get text blocks.
- **Style detection**: whether YuzuMarker.FontDetection reads each lettering's style; ignored for a remote detector.
- **Advanced**: **Mask dilation**, and the **Text threshold** and **Onomatopoeia threshold** (0 to 1).

### Recognizer

- **Model**: Manga OCR AR, Manga OCR CPT-flex, Baberu OCR, Hayai OCR, PaddleOCR-VL.
- **Run remotely**: switch, base URL, model override.

### Inpainter

- **Model**: LaMa, Manga Inpainting, MI-GAN, PowerPaint, FLUX.3 Klein, Qwen-Image 2.1 Turbo, Qwen-Image 2.1 Uncensored, Ideogram 4.6 dev.
- **Run remotely**: switch, base URL, model override.
- **Prompt**: the instruction the generative inpainting models follow.

Generative Fill uses the `[pipeline.inpainter]` `fill` model; it is not a Settings row; the fill bar over a marked area picks it and keeps the choice.

### Translator

- **Model**: a `vendor/model` reference, from a local GGUF bundle to any hosted provider configured under Providers.
- **Vision**: whether the model sees the page image with the text.
- **Reasoning**: how much the model reasons before answering.
- **Target language** and **Additional instructions**.

Translation has no **Run remotely** switch. It is either local (GGUF), a hosted provider, or part of a whole-run request.

### Processing server

The last section on the page. When set, every stage above runs on that server instead of this machine.

- **Server address**: the service root, such as `http://gpu.example:47823`.
- **Server token**: stored as an API key would be; an eraser button clears it.

Leave the address empty to run locally again.

### What the remote fields mean

**Run remotely** (per stage) sets `[pipeline.<stage>.remote]` for that stage:

- **Base URL** may be the service root, the root's `/v1`, or the full endpoint path; the client normalizes it.
- **Model override** is optional. Blank sends the stage's selected model. Entering a model here lets one desktop run a different model on the server than it has selected locally.

**Processing server** sets `[pipeline.remote]`. It takes precedence: when it is set, the desktop sends the whole run with its settings; the server clears any per-stage endpoints and runs all stages with the settings carried in the request.

## config.toml

Settings live in `~/.koharu/config.toml`, one table per component. See [Configuration file (config.toml)](config-toml.md) for every section and key, defaults, the full example, and validation rules.

## Secrets

Credentials never go in `config.toml`. The desktop keeps them in `~/.koharu/secrets.age`, a JSON map encrypted with age to a key stored in the OS credential store.

| Purpose | Secret name | Where set |
| --- | --- | --- |
| Whole-run server token | `koharu-server` | Settings → Pipeline → **Server token** |
| Hosted provider API key | the vendor name, such as `openai-compatible` | Settings → Providers |
| Per-stage detection token | `pipeline-detection` | no Settings field yet |
| Per-stage OCR token | `pipeline-ocr` | no Settings field yet |
| Per-stage inpainting token | `pipeline-inpainting` | no Settings field yet |

The per-stage tokens have no UI yet. If your processing server requires a bearer token and you use **Run remotely** per stage, the call will get `401` until those secrets exist. Whole-run remote is unaffected: its token has a field.

## What each stage's settings do

| Setting | Applies to | Effect |
| --- | --- | --- |
| Detector model | detect | Only `Koharu Layout HighRes`. |
| Onomatopoeia | detect | Adds sound-effect blocks. |
| Style detection | detect | Local only; a remote detector has no font model. |
| Mask dilation | detect | Grows a block's mask past its glyphs. |
| Text / onomatopoeia threshold | detect | Minimum confidence a block is kept at. |
| Recognizer model | recognize | Which OCR model reads crop images. |
| Inpainter model | inpaint | Which model removes source lettering. |
| Inpainter prompt | inpaint | Instruction for generative models; ignored by LaMa. |
| Fill model | Generative Fill | The model the fill bar offers. |
| Translator model | translate | Local GGUF or hosted provider reference. |
| Translator vision | translate | Shows the page image to the model. |
| Translator reasoning | translate | How much the model reasons. |
| Translator instructions | translate | Extra instructions appended to the system prompt. |
