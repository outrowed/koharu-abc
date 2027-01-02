# Koharu ABC documentation

Koharu ABC is a manga translation client and server built from Koharu. The desktop app is the client; GPU-intensive detection, OCR, inpainting, and translation run on a separate processing server. The server ships as a Docker container and the primary Linux client is a portable AppImage.

## Design intent

- [Design intent](design-intent.md) - why the fork exists: remote GPU work, the server-client split, the Docker server, and the AppImage client.

## Using Koharu ABC

Start here if you want to install, configure, or use the app.

- [Linux client (AppImage)](user/linux-appimage.md) - run and build the portable Linux desktop client.
- [Desktop configuration](user/desktop-configuration.md) - what the Pipeline settings control and where configuration and secrets are stored.
- [Configuration file (config.toml)](user/config-toml.md) - the TOML file: every section, key, and default.
- [Set up a server and connect the desktop](user/server-client-setup.md) - a step-by-step whole-run or per-stage remote setup.
- [koharu-ft features](user/koharu-ft.md) - features inherited from the koharu-ft fork.

For base Koharu features, model explanations, translation, canvas, import/export, and troubleshooting, use the [upstream user documentation](../packages/docs/index.mdx). The [README](../README.md) is the short project overview and quick start.

## Developing Koharu ABC

Start here if you're changing the code, implementing a compatible server, or debugging the protocol.

- [Architecture](dev/architecture.md) - component responsibilities, server-client data flows, and invariants.
- [Remote execution reference](dev/remote-execution.md) - HTTP routes, payloads, model names, limits, errors, and config fields.
- Crate-level design notes: [koharu-server](../crates/koharu-server/README.md) and [koharu-pipeline](../crates/koharu-pipeline/README.md).

## Project lineage

Koharu ABC is a fork of [chynggi/koharu-ft](https://github.com/chynggi/koharu-ft), which is itself a fork of [koharu-rs/koharu](https://github.com/koharu-rs/koharu). The upstream docs describe base Koharu; this directory explains ABC's server-client additions and the inherited koharu-ft features.
