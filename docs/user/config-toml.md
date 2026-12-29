# Configuration file (config.toml)

Koharu ABC keeps its desktop settings in a single TOML file, `~/.koharu/config.toml` (on Windows, `%USERPROFILE%\.koharu\config.toml`). The Settings screens edit the same tables; this page documents the file for options with no screen, for keeping a configuration, or for checking what a settings change wrote.

Rules that apply to the whole file:

- Tables are per component: `[pipeline]`, `[providers]`, `[renderer]`, `[agent]`.
- A key you leave out uses its default. The app writes only keys that differ from their defaults.
- A value that cannot be read (wrong type, a model that no longer exists) is dropped and that field falls back to its default; a file that is not valid TOML is an error.
- Credentials never go here. API keys and the server token live in `~/.koharu/secrets.age`, encrypted with a key in the OS credential store; see [Secrets](desktop-configuration.md#secrets).
- The app reads the file at startup. After editing by hand, restart the app.
- The server has its own `~/.koharu/config.toml`; only its `[providers.*]` tables affect hosted translation there.

## Example

```toml
[pipeline.detector]
model = "koharu-layout-highres"
onomatopoeia = false
style = false

[pipeline.recognizer]
model = "hayai-ocr"

[pipeline.inpainter]
model = "lama"
fill = "flux3-klein"

[pipeline.translator]
model = "koharu/index-translate-9b"
target = "en"
vision = false

# Optional per-stage remote endpoints
[pipeline.detector.remote]
base_url = "http://gpu.example:47823/v1"

[pipeline.recognizer.remote]
base_url = "http://gpu.example:47823/v1"

[pipeline.inpainter.remote]
base_url = "http://gpu.example:47823/v1"

# Optional whole-run processing server; takes precedence over per-stage endpoints
[pipeline.remote]
url = "http://gpu.example:47823"

[providers.openai-compatible]
base_url = "https://example.com/v1"
context_window = 32768
```

## `[pipeline.detector]`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `model` | string | `koharu-layout-highres` | The detector; it is the only detector. |
| `onomatopoeia` | boolean | `false` | Whether sound effects get text blocks. |
| `style` | boolean | `false` | Whether a local font model reads each text's lettering style for placement. A remote detector has no font model, so this does nothing when detection runs remotely. |
| `dilation` | integer 0 to 255 | `3` | How many pixels a block's mask reaches past its glyphs. |
| `thresholds.text` | number 0 to 1 | model's own | Lowest confidence a text detection is kept at. |
| `thresholds.onomatopoeia` | number 0 to 1 | model's own | Lowest confidence an onomatopoeia detection is kept at. |

Balloons and panels always keep the model's own thresholds.

### `[pipeline.detector.remote]`

Optional. Presence of this table turns per-stage detection remote; delete the table to run detection locally.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `base_url` | string | - | The service root, its `/v1`, or the full endpoint path; http or https, with no embedded credentials, query, or fragment. |
| `model` | string | stage's selected model | Optional model override sent in the call. |

## `[pipeline.recognizer]`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `model` | string | `hayai-ocr` | One of `hayai-ocr`, `manga-ocr-ar`, `manga-ocr-cpt-flex`, `baberu-ocr`, `paddle-ocr-vl`. |

`[pipeline.recognizer.remote]` takes the same `base_url` and optional `model` keys as the detector's.

## `[pipeline.inpainter]`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `model` | string | `lama` | What cleans pages and **Remove** strokes: `lama`, `manga-inpainting`, `mi-gan`, `powerpaint`, `flux3-klein`, `qwen-image`, `qwen-image-uncensored`, or `ideogram-4.6`. |
| `fill` | string | `flux3-klein` | The model **Generative Fill** uses; the fill bar over a marked area changes it and keeps the choice. |
| `prompt` | string | remove-text instruction | What generative models are asked when a run brings no prompt of its own. LaMa ignores it. |

The default prompt is:

```text
Remove all the text, including dialogue, sound effects, and handwritten notes.
Leave speech bubbles empty and keep everything else exactly the same.
```

`[pipeline.inpainter.remote]` takes the same `base_url` and optional `model` keys as the detector's.

## `[pipeline.translator]`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `model` | string | `koharu/index-translate-9b` | A `vendor/model` reference as the model picker names it, such as `koharu/index-translate-9b:Q8_0` or a hosted provider's model. |
| `target` | string | `en` | Target language as a BCP 47 tag, such as `ja`, `pt-BR`, or `zh-Hant`. |
| `instructions` | string | empty | Additional instructions appended after Koharu's own prompt. |
| `vision` | boolean | `false` | Whether each page's image goes to the model with its texts. |
| `reasoning` | string | model's own | `off`, or one of `minimal`, `low`, `medium`, `high`, `xhigh`, `max`. |

## `[pipeline.remote]`

Optional. Runs every stage on a processing server instead of the desktop (whole-run remote).

| Key | Type | Meaning |
| --- | --- | --- |
| `url` | string | The server's service root, e.g. `http://gpu.example:47823`; http or https, with a host. The client appends `/v1/runs`. |

This table takes precedence over the per-stage endpoints: when it is set, the desktop sends its run settings and the server runs each stage itself. See [Desktop configuration](desktop-configuration.md#what-the-remote-fields-mean) for how the two remote modes behave.

## `[providers.<provider>]`

One table per provider that needs a server address. The usual keys are `ollama`, `lmstudio`, and `openai-compatible`; a hosted vendor's own name also works.

| Key | Type | Meaning |
| --- | --- | --- |
| `base_url` | string | The server's address. Left out, Ollama's and LM Studio's usual local address. An OpenAI-compatible server's ends where OpenAI's `/v1` does. |
| `context_window` | integer | The context an OpenAI-compatible server runs its model with, such as llama.cpp's `--ctx-size`. Left out, the context the server's model list gives, if any. |

Provider API keys are not part of this table; they are stored as secrets under the provider's name.

## `[renderer]`

`renderer.styles` sets the faces a new project starts with, by lettering style and script.

| Key | Type | Meaning |
| --- | --- | --- |
| `styles.<style>.<script>.family` | string | Font family name. |
| `styles.<style>.<script>.weight` | integer | Font weight, such as `700`. |
| `styles.<style>.<script>.italic` | boolean | Italic face. |

Styles are `antique`, `mincho`, `fangsong`, `kaisho`, `textbook`, `gothic`, `rounded`, `handwriting`, `brush`, `gyosho`, `gyokai`, `sosho`, `reisho`, `tensho`, `kointai`, `weibei`, `design`, `pop`, and `decorative`. Scripts are ISO 15924 codes such as `Latn`, `Cyrl`, `Grek`, `Hans`, `Hant`, and `Jpan`. Example:

```toml
[renderer.styles.antique.Latn]
family = "CCWildWords"

[renderer.styles.rounded.Latn]
italic = true
```

Once you change a style, the whole styles table is written. A project keeps its own styles from then on; **File → Use Default Styles** gives it these again.

## `[agent]`

| Key | Type | Meaning |
| --- | --- | --- |
| `model` | string | The Agent's model, a `vendor/model` reference. Left out until you choose one. |
| `reasoning` | string | As the translator's `reasoning`, for the Agent. |

## Validation

- A per-stage `base_url` must be http or https, with no embedded credentials, query, or fragment.
- A whole-run `url` must be http or https with a host.
- Detection thresholds must be between 0 and 1.
- A value that fails these rules is dropped like any other unreadable value; that field falls back to its default.

## Where the file is read

The desktop reads `~/.koharu/config.toml` at startup and when Settings loads; saving in Settings writes the tables back and applies `[pipeline]` to the running pipeline. After editing by hand, restart the app.

For the Settings screen equivalents and the secrets files, see [Desktop configuration](desktop-configuration.md). Upstream's [Settings reference](../../packages/docs/reference/settings.mdx#configuration-file) documents the base Koharu fields this file shares.
