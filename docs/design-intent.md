# Design intent

Koharu ABC is a fork of Koharu, through koharu-ft, organized around a client-server split. The desktop application is the client: it owns the project, the pages, the canvas, and every edit. A separate processing server, `koharu-server`, owns the GPU-intensive work.

This split is the purpose of the fork. The desktop keeps the local pipeline it inherited from Koharu, but the project's architecture, packaging, and documentation are organized around running that pipeline on another machine.

Four intents shape the design:

1. Delegate GPU-intensive tasks to another machine.
2. Keep a clear, separate server-client architecture.
3. Build the server entirely as a Docker container.
4. Ship the Linux desktop client as a portable AppImage.

## Delegate GPU-intensive work remotely

The expensive part of manga translation is model execution: detection, OCR, inpainting, and local translation. Koharu ABC treats where those models run as a setting rather than a property of the application.

- **Whole-run remote** sends a snapshot of the project, the run's settings, and its enabled stages - detection, OCR, inpainting, and translation - to the processing server. The server runs the pipeline with its own models and streams edits back into the open project.
- **Per-stage remote** sends detection, OCR, or inpainting independently to an endpoint. It lets one stage use a different machine while the rest of the run stays local or hosted.
- A client that delegates whole runs, or all three vision stages, loads no local vision model and needs no local GPU for those stages.

Remote execution produces the same scene edits as local execution: the same ids, the same undo steps, and the same event stream. A remote stage is not a reduced mode; it is the same stage with another execution location.

## A separate server-client architecture

The boundary between client and server is a process boundary with an HTTP contract, not shared memory or an internal interface.

- **The client** owns the project file, the canvas, undo history, settings, secrets, export, and the activity view. It decides what to run and where each stage runs.
- **The server** is an Axum service around one pipeline. It holds a temporary project for the length of a whole run, serves per-stage calls without session state, and has no UI, project store, accounts, or scheduler.
- **The shared crates** keep local and remote execution on the same pipeline code and result shapes, but the two processes communicate only through the documented wire contracts.

The separation also decides what the server cannot do: it does not call another server, does not keep a run's project after the stream ends, and does not accept work while its single GPU lane is busy. Those constraints keep the contract predictable and keep the server a pipeline rather than an application platform.

The component responsibilities, data flows, and invariants are described in [Architecture](dev/architecture.md); the routes, payloads, and errors are in [Remote execution reference](dev/remote-execution.md).

## The server is a Docker container

The server's installation unit is one container image built from the repository's root `Dockerfile`. A multi-stage build compiles `koharu-server` and copies the binary into a runtime image; the GPU host needs Docker with the NVIDIA container runtime, not a Rust toolchain or the repository checkout.

The image carries the server, not the model files. At first use the server downloads its native runtimes and model weights into `/root/.local/share`, and it reads `~/.koharu/config.toml` for hosted translation providers. Both locations are volumes, so the container itself stays replaceable. A non-loopback bind requires `KOHARU_SERVER_TOKEN`, and the service listens on port 47823.

## The Linux client is a portable AppImage

The desktop client is a Tauri application. On Linux its primary bundle is the AppImage: one executable file that runs without installation or root permissions. The repository also configures `.deb` and `.rpm` bundles, but the AppImage is the form the project treats as the main Linux client.

The AppImage packages the client with its application dependencies; it needs GTK 4 on the host and nothing from the GPU stack when its work is delegated. It is built from the same Tauri project as every other platform with `cargo tauri build --bundles appimage`; the default `bun run build` produces only the unbundled binary. Run and build instructions are in [Linux client (AppImage)](user/linux-appimage.md).

## Implications for new work

- New GPU-heavy stages or models belong behind the pipeline and the server's run path so a client can delegate them. A dedicated per-stage endpoint is added only when a client needs to call that stage alone.
- Server-side features must fit one container and the single GPU lane. Work that needs permanent project storage, accounts, or scheduling belongs in the client or outside the server.
- Client changes keep the desktop usable from the portable AppImage, with no host packages beyond the desktop baseline and no local GPU required when the work is delegated.

## Boundaries and non-goals

- The server is not a multi-user service. One run or stage call holds the GPU lane; a second is refused rather than queued. Accounts, quotas, and job scheduling are outside the design.
- Transport security is outside the server. It speaks plain HTTP with a single bearer token, so TLS and access control belong to a reverse proxy when it is reachable beyond a trusted network.
- The server does not orchestrate other servers. Whole-run requests have their remote fields stripped so work cannot be forwarded.
- The client does not require a local GPU to use a server. Local execution remains available, using the same pipeline and the same stage behavior.

## Current state

The Dockerfile, remote run paths, per-stage endpoints, and the AppImage bundle target are in place. Release automation for AppImage builds is not part of this repository, so the AppImage is built locally with the Tauri CLI; see [Linux client (AppImage)](user/linux-appimage.md).
