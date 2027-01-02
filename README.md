<h1 align="center">Koharu ABC</h1>

<p align="center">ML-powered manga translator in <b>Rust</b>, split into a desktop client and a GPU processing server.</p>

<p align="center">
  <a href="https://github.com/chynggi/koharu-ft"><b>Upstream: chynggi/koharu-ft</b></a>
  ·
  <a href="packages/docs/installation.mdx">Getting Started</a>
  ·
  <a href="docs/index.md">Documentation</a>
  ·
  <a href="docs/user/desktop-configuration.md">User docs</a>
  ·
  <a href="docs/dev/architecture.md">Developer docs</a>
</p>

Koharu ABC is a fork of [chynggi/koharu-ft](https://github.com/chynggi/koharu-ft), itself built on [koharu-rs/koharu](https://github.com/koharu-rs/koharu), built around a client-server split: the desktop app owns the project and edits, and a separate processing server owns GPU-heavy detection, OCR, inpainting, and whole-run translation. The server is delivered as a Docker container; the primary Linux client is a portable AppImage. Local execution remains available.

The four design intents behind the fork are in [Design intent](docs/design-intent.md).

![screenshot](packages/docs/screenshot.png)

## Features

- Projects from PNG, JPEG, WebP, AVIF, and JPEG XL images, archives, and PDFs; long webtoon strips are cut into pages and embedded ICC profiles (such as Adobe RGB) are converted to sRGB
- Gallery for finding series on built-in manga sites and opening a chapter as a project
- Selective pipeline: run detection, OCR, translation, and inpainting at page or project scope, one undo step per stage and page
- Detection, segmentation, and OCR for panels, speech bubbles, text, and sound effects, reading Japanese, Chinese, Korean, and English
- Local GGUF inference and hosted providers for LLM translation, including ChatGPT, GitHub Copilot, and Grok sign-in
- Generative inpainting for source-text removal and artwork reconstruction
- GPU-based canvas with Photoshop-style tools (Lasso, Magic Wand, Clone Stamp, pen pressure) for cleanup, text placement, and page composition
- Multilingual text shaping and layout: automatic fitting, font fallback, vertical CJK, ruby, and right-to-left text
- Export to PNG, JPEG, WebP, AVIF, JPEG XL, CBZ, PDF, and layered PSD
- Reader for reading a project as a book, two pages at a time
- Agent-driven workflow with an MCP server for AI agents

## Where inference runs

By default everything runs **locally**. Koharu ABC adds two remote modes; model choice and execution location are set independently per stage in **Settings → Pipeline**.

| Mode | What happens | Best for |
| --- | --- | --- |
| **Local** (default) | The model runs on this machine, exactly as upstream Koharu | You already have the GPU |
| **Per-stage remote** | One stage's inference is sent to a server endpoint you configure (base URL, optional model override) | Only some stages need a bigger GPU, or stages live on different machines |
| **Whole-run remote** | The entire run is sent to a processing server; pages go as snapshots, edits return as undo steps | One server does all the work |

The processing server (`koharu-server`) serves both remote modes on one port:

- Whole runs: `POST /v1/runs`, `GET /v1/health`
- Per-stage inference: `POST /v1/detect`, `POST /v1/ocr`, `POST /v1/images/edits`, `GET /v1/models`

Per-stage inpainting uses the OpenAI-compatible `/v1/images/edits` shape for generative and promptless models alike (promptless models such as LaMa are sent without a prompt). Any server implementing those three endpoints with contract-valid responses works — detection masks are required, and OCR answers must match the requested crop ids exactly. See [Remote execution reference](docs/dev/remote-execution.md) for the full contract.

When a stage is remote, no local model is loaded for it. Mixed setups (one stage remote, the rest local) work in a single run. Per-stage API keys are resolved from the OS credential store (`pipeline-detection`, `pipeline-ocr`, `pipeline-inpainting`), or from the environment on a server: `KOHARU_SECRET_PIPELINE_DETECTION`, `KOHARU_SECRET_PIPELINE_OCR`, `KOHARU_SECRET_PIPELINE_INPAINTING`. The desktop Settings UI does not yet have fields for per-stage tokens; use whole-run remote with a token-protected `koharu-server` unless those secrets have been provisioned separately.

## Quick start

### Desktop app

Build the desktop client from source (see [Development](#development)); on Linux the [AppImage](docs/user/linux-appimage.md) is the primary client artifact. First launch and per-OS requirements are covered in [Installation](packages/docs/installation.mdx).

Create a project from images, an archive, or a PDF, then run the pipeline from the editor. Settings → Pipeline holds the model for each stage and, in this fork, its execution location.

### Processing server (GPU host)

The processing server is the GPU half of the client-server model. Run it on a GPU host and connect the desktop to it for whole-run or per-stage remote execution; first use downloads runtimes and model weights, so configure persistent storage. A non-loopback bind requires `KOHARU_SERVER_TOKEN`. See the [server-client setup tutorial](docs/user/server-client-setup.md) for Docker and source setup, desktop connection, and security notes.

## Documentation
- [Design intent](docs/design-intent.md): the four intents behind the client-server split.
- [User documentation](docs/index.md#using-koharu-abc): desktop configuration, `config.toml` reference, Linux AppImage, server-client setup, and inherited koharu-ft features.
- [Developer documentation](docs/index.md#developing-koharu-abc): server-client architecture and the remote execution wire contract.
- [Base Koharu documentation](packages/docs/index.mdx): installation, models, guides, and reference for the upstream editor.

## Hardware acceleration

Koharu supports CUDA (Windows/Linux, Turing-class GPU or newer, R580+ driver), ROCm/HIP (supported AMD GPUs on Windows/Linux), Metal (Apple silicon), and Vulkan (Windows/Linux; some models still fall back to CPU). See [Runtime and hardware requirements](packages/docs/hardware.mdx) and the [CUDA](https://docs.nvidia.com/datacenter/tesla/drivers/cuda-toolkit-driver-and-architecture-matrix.html) / [ROCm](https://rocm.docs.amd.com/en/docs-10.2.0/compatibility/compatibility-matrix.html) compatibility matrices for exact support.

## Models

Model catalogs are shared with upstream Koharu.

**Detection** — [Koharu Layout HighRes](https://huggingface.co/mayocream/koharu-layout-highres) finds panels, speech bubbles, text, and sound effects with a mask over each text's glyphs.

**OCR** — [manga-ocr-ar-experimental](https://huggingface.co/muscgab/manga-ocr-ar-experimental), [Baberu OCR](https://huggingface.co/genshiai-daichi/baberu-ocr), [Hayai OCR](https://huggingface.co/JustANormalTinkerer/hayai-ocr-v2.7-supernova), [PaddleOCR-VL 1.8 manga](https://huggingface.co/mayocream/PaddleOCR-VL-1.8-manga-GGUF).

**Inpainting** — [LaMa](https://huggingface.co/mayocream/lama-manga), [FLUX.3 Image Klein](https://huggingface.co/unsloth/flux-3-image-klein-GGUF), [Qwen-Image 2.1 Turbo](https://huggingface.co/unsloth/Qwen-Image-2.1-Turbo-GGUF), [Qwen-Image 2.1 Uncensored](https://huggingface.co/chatrlabs/Qwen-Image-2.1-Uncensored-Omni-Quantized), [Ideogram 4.6 dev](https://huggingface.co/leejet/Ideogram-4.6-dev-GGUF).

**Translation** — local GGUF models ([Index-Translate](https://huggingface.co/collections/IndexTeam/index-translate), [Hy-MT3](https://huggingface.co/collections/tencent/hy-mt3), [PLaMo 3 Translate](https://huggingface.co/collections/pfnet/plamo-3-translate), [Sakura](https://huggingface.co/SakuraLLM/Sakura-14B-Qwen3-v2.0beta1-GGUF), Gemma 4 QAT, Qwen 3.5/3.6/3.8/4, Muse Glimmer 1.5, Inkling 2 Mini, and uncensored variants) or hosted providers with your own API key (OpenAI, Anthropic, Google Gemini, xAI, DeepSeek, MiniMax, Moonshot AI, Z.ai, Mistral AI, Xiaomi MiMo, Cohere, OpenRouter, OpenCode Zen/Go, Groq, Together AI, Hugging Face, Venice, Doubleword), ChatGPT / GitHub Copilot / Grok sign-in, or self-hosted Ollama, LM Studio, and any OpenAI-compatible endpoint. See [Vision and inpainting](packages/docs/models/vision.mdx) and [Translation](packages/docs/models/translation.mdx).

## Development

Development happens in this checkout: Rust workspace (`crates/`), the Tauri desktop shell and Next.js frontend (`packages/koharu`), generated IPC bindings (`packages/ipc`), and the processing server (`crates/koharu-server`). The pipeline runs stages through a scheduler onto one GPU thread; remote stages skip model loading entirely, reusing the same writeback paths as local runs.

### Prerequisites

- Rust 1.97.1+ (2024 edition) — `rustup` recommended
- Bun 1.3.14+
- LLVM 22.1.8+ and CMake; Ninja on Windows
- NASM on x86-64 (the workspace `image` dependency enables its `nasm` feature; builds fail without it)
- Tauri platform dependencies per [Development Setup](packages/docs/development/setup.mdx)

### Setup and run

```bash
bun install     # installs JS deps; postinstall also installs tauri-cli + cargo-gc via cargo
bun dev         # desktop app in dev mode (cargo-gc tauri dev); frees port 3000 first via predev
```

For the frontend alone:

```bash
cd packages/koharu && bun run dev    # Next.js dev server on port 3000
```

For the processing server alone:

```bash
cargo run --release -p koharu-server -- --bind 127.0.0.1:47823
```

### Build

Desktop app:

```bash
bun run build   # cargo tauri build --no-bundle; binary in target/release
```

Processing server (as in the Dockerfile):

```bash
cargo build --release --locked -p koharu-server
# or: docker build -t koharu-server .
```

### Test and lint

```bash
bun run test          # frontend vitest suite
bun run lint          # oxlint over @koharu/* packages
cargo fmt -- --check
cargo check
cargo clippy -- -D warnings
cargo test --workspace --tests
```

Frontend tests must run from `packages/koharu` with `NODE_ENV=development`:

```bash
cd packages/koharu && NODE_ENV=development bunx vitest run
```

Known pre-existing failures inherited from upstream at the rebase point (also failing on pristine upstream): the `koharu-scene` opening round-trip key-order test and the frontend `updater.test.tsx` Markdown rendering test. The `koharu-agent` tool-schema context-budget test is fixed here by compacting the embedded new-layer schema. Everything else — including the per-stage remote client, server routes, preferences UI, and config parsing covered by this fork's added suites — passes.

### IPC bindings

`packages/ipc/src/protocol.ts` is generated from the Rust command types. After changing command or config types, regenerate and format it:

```bash
cargo run -p koharu-desktop --bin ipc
bun run format
```

Do not hand-edit the generated file; change the Rust type and regenerate.

### CI

GitHub Actions run two workflows on every push to `main` and pull request: **Lint** (Rust fmt/check/clippy `-D warnings`, UI lint) and **Test** (Rust workspace tests, UI vitest). There is intentionally no release or PR automation in this fork yet.

## Troubleshooting

See [Troubleshooting](packages/docs/reference/troubleshooting.mdx) for startup, runtime, model, and provider errors. Koharu logs INFO and above to a file (location in [Formats and data](packages/docs/reference/data.mdx)); for verbose logs run with `RUST_LOG=debug` (macOS/Linux) or `$env:RUST_LOG="debug"` (Windows PowerShell).

## Sponsorship

If Koharu is useful in your workflow, consider sponsoring the upstream project: [GitHub Sponsors](https://github.com/sponsors/mayocream) · [Patreon](https://www.patreon.com/mayocream).

## Contributors

Thanks to all upstream contributors who made Koharu better: [contributor graph](https://github.com/koharu-rs/koharu/graphs/contributors).

<a href="https://github.com/koharu-rs/koharu/graphs/contributors">
  <img src="https://contrib.rocks/image?repo=koharu-rs/koharu" />
</a>

## License and attribution

Koharu ABC is a fork of [chynggi/koharu-ft](https://github.com/chynggi/koharu-ft), which is a fork of [koharu-rs/koharu](https://github.com/koharu-rs/koharu) by Mayo Takanashi and contributors. Copyright 2025-2026 Mayo Takanashi and Koharu contributors.

Koharu is dual-licensed under the [MIT License](LICENSE-MIT) or the [Apache License, Version 2.0](LICENSE-APACHE), at your option.
