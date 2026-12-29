# Koharu ABC documentation

Koharu ABC is a fork of [chynggi/koharu-ft](https://github.com/chynggi/koharu-ft), which is itself a fork of [koharu-rs/koharu](https://github.com/koharu-rs/koharu). It keeps Koharu's local-first manga translation editor and adds **server execution**: vision stages can run on a GPU machine while editing stays in the desktop app.

This directory covers what Koharu ABC adds or changes. For the base editor and the koharu-ft features, use the existing documentation:

- [packages/docs](../packages/docs/index.mdx) is the upstream Mintlify site: installation, models, how it works, guides, and reference. Start there for how Koharu behaves as a translator.
- [README.md](../README.md) has the fork's overview, including the "Where inference runs" summary.
- `crates/*/README.md` are the crate design notes, such as [koharu-server](../crates/koharu-server/README.md) and [koharu-pipeline](../crates/koharu-pipeline/README.md).

## Documents

| Document | What it answers |
| --- | --- |
| [Architecture](architecture.md) | The server-client design: components, the two remote modes, the wire contracts, and the invariants each side depends on. |
| [Remote execution reference](remote-execution.md) | Every route, field, model name, limit, error, and config key, for a client or an inference server to implement against. |
| [Desktop configuration](desktop-configuration.md) | The Settings screens, the `config.toml` sections, secret names, and what each model choice means. |
| [Server-client setup](server-client-setup.md) | A step-by-step tutorial: build and run `koharu-server` on a GPU host, then point the desktop app at it. |
| [koharu-ft notes](koharu-ft.md) | The features koharu-ft added on top of upstream, which this fork inherits, with pointers to where each lives. |

## Provenance in one paragraph

koharu-abc inherits the whole editor, the model set, the rendering stack, and the translation providers from koharu-rs/koharu. The processing server (`koharu-server`) and its whole-run wire (`POST /v1/runs`) come from koharu-ft. koharu-abc adds per-stage remote inference (`POST /v1/detect`, `/v1/ocr`, `/v1/images/edits`, `GET /v1/models`), the `remote` fields on each stage's config, the "Run remotely" switches in Settings, and the test suites around them.
