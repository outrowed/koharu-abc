# Linux client (AppImage)

The AppImage is the primary Linux desktop artifact for Koharu ABC. It is a single portable file that runs without installation or root permissions. This page covers running it and building it from source.

## Prerequisites

- A Linux desktop with GTK 4 installed (`libgtk-4-1` on Debian and Ubuntu, `gtk4` on Arch).
- FUSE 2 to run the AppImage directly (the `libfuse2` package on Debian and Ubuntu, `fuse2` on Arch).
- For remote use, a processing server to connect to; see [Server-client setup](server-client-setup.md). No local GPU is needed when the run is delegated.

## Run

1. Make the AppImage executable.

   ```bash
   chmod +x Koharu_<version>_amd64.AppImage
   ```

2. Start it.

   ```bash
   ./Koharu_<version>_amd64.AppImage
   ```

   The desktop window opens. If it fails with `error loading libfuse.so.2`, install FUSE 2, or run the file with `--appimage-extract-and-run`.

3. Create a project, then choose where its stages run. For a processing server, open **Settings → Pipeline → Processing server** and enter the server address and token as described in [Server-client setup](server-client-setup.md). Settings live in `~/.koharu/config.toml`; see [Configuration file](config-toml.md).

## Build from source

Builds are Linux-host only and produce the AppImage at `target/release/bundle/appimage/Koharu_<version>_amd64.AppImage`.

1. Install the development prerequisites: Rust, Bun, NASM on x86-64, GTK 4 development libraries, and the other Tauri platform dependencies listed in [Development setup](../../packages/docs/development/setup.mdx).

2. From the repository root, install the JavaScript dependencies and build the AppImage.

   ```bash
   bun install
   cargo tauri build --bundles appimage
   ```

   `bun install` also installs the pinned Tauri CLI. The AppImage bundler downloads its linuxdeploy tooling on first use.

## Notes

- `bun run build` runs `cargo tauri build --no-bundle`; it produces the binary at `target/release/koharu` but no AppImage. Use the Tauri command above to package one.
- Build on the oldest glibc base you intend to support, such as Ubuntu 22.04 or Debian 12. Building on a newer system can make the AppImage fail on older distributions with a GLIBC version error.
- ARM64 AppImages cannot be cross-compiled by the AppImage tooling; build them on an ARM host.
- The repository also configures `.deb` and `.rpm` bundles in `crates/koharu/tauri.linux.conf.json`. The AppImage is the primary Linux artifact; the other formats are secondary.
