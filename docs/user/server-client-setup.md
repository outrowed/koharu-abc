# Server-client setup

This tutorial puts the processing server on a GPU machine and connects the desktop app to it. The main path uses Docker on the GPU host and whole-run remote, which is the simplest way to run every stage on the server. A per-stage section follows for sending only selected stages. When you finish, a run started in the desktop executes on the server and its edits come back into the open project.

The server is a private service: it speaks plain HTTP and has a single bearer token. Put TLS and access control in front of it if it is reachable beyond a trusted network.

## Prerequisites

- A GPU host with an NVIDIA GPU and the NVIDIA container runtime.
- The desktop client installed and working locally, with at least one project. On Linux, use the portable [AppImage](linux-appimage.md).
- Network reachability from the desktop to the server's port.
- Docker with NVIDIA GPU support on the server host.
- A token value you choose; the steps below generate one with `openssl rand -hex 32`.

## Part 1: run the server

1. Set a token and build the image from the repository root. Keep the token available for the desktop Settings step below.

   ```bash
   export KOHARU_SERVER_TOKEN="$(openssl rand -hex 32)"
   docker build -t koharu-server .
   ```

   The build compiles `koharu-server` in release mode and can take several minutes.

2. Start it with a persistent store and the same token.

   ```bash
   docker run -d --name koharu-server --gpus all \
     -p 47823:47823 \
     -e KOHARU_SERVER_TOKEN \
     -v koharu-store:/root/.local/share \
     -v koharu-config:/root/.koharu \
     koharu-server
   ```

   `koharu-store` must be persistent: the first run downloads CUDA, libtorch, llama.cpp, stable-diffusion.cpp, and model weights into it. `koharu-config` is optional; it carries `~/.koharu/config.toml` for `[providers.*]` when the server translates with a hosted provider.

3. Verify the server answers.

   ```bash
   curl http://SERVER_HOST:47823/v1/health
   ```

   Expected: `ok`. This route needs no token.

## Part 2: connect the desktop

1. Open **File → Settings → Pipeline**.
2. Scroll to **Processing server**.
3. Enter **Server address** as the service root, for example `http://gpu.example:47823`.
4. Enter **Server token** and leave the field; the token is stored encrypted.
5. Close Settings. The next run uses the server.

Verify: start a short run (one page, detection only). The activity center should show the run progressing and the page updating. The server log (`docker logs koharu-server`) should show the run being served.

To go back to local execution, clear **Server address**.

## Part 3: per-stage remote

Per-stage remote keeps the pipeline local but sends individual stages to an endpoint. A stage can point at the same server or at a different one.

1. In **Settings → Pipeline**, open the stage (Detector, Recognizer, or Inpainter).
2. Turn on **Run remotely**.
3. Enter **Base URL**; the root, its `/v1`, or the full endpoint path all work. For example `http://gpu.example:47823`.
4. Optionally enter **Model override**. Leave blank to send the model selected in the stage's picker.
5. Repeat for other stages as needed.

Note: the server requires a bearer token when a token is configured, and the per-stage token fields have no Settings field yet. With the server above, a per-stage call will get `401` until the `pipeline-detection`, `pipeline-ocr`, and `pipeline-inpainting` secrets exist in the desktop's secret store. Use whole-run remote when you need the token-protected server today.

Verify: make sure the server is reachable with the token:

```bash
curl -H "Authorization: Bearer <your-token>" http://gpu.example:47823/v1/models
```

A run of just that stage should update the page exactly as a local run would.

## Additional notes

### Run the server from source instead of Docker

```bash
export KOHARU_SERVER_TOKEN="$(openssl rand -hex 32)"
cargo run --release -p koharu-server -- --bind 0.0.0.0:47823
```

Binding a non-loopback address without `KOHARU_SERVER_TOKEN` fails at startup by design.

### Hosted translation on the server

Whole-run requests run every stage on the server, including translation. If the request's translator model is a hosted provider, the server needs that provider's settings and key:

1. Put the provider's base URL in the server's `~/.koharu/config.toml`:

   ```toml
   [providers.openai-compatible]
   base_url = "https://provider.example/v1"
   ```

2. Pass its key as an environment variable named `KOHARU_SECRET_<NAME>`, with the provider name uppercased and other characters replaced by `_`. For the example above: `KOHARU_SECRET_OPENAI_COMPATIBLE`.

### Runtime notes

- **First run downloads.** The first run on a fresh server store fetches runtimes and weights; it can take a long time and needs disk space. Later runs reuse the store.
- **One lane.** While a run is active, a second run or any stage call gets `409` (`another run is going on` / `another call is going on`). There is no queue.
- **Disconnects stop runs.** Closing the app or dropping the connection stops the run on the server.
- **Remote detection skips style.** Style detection is local-only; a remote detector returns no style kernels.
- **Limits.** Requests carry at most 64 MiB, images up to 8192 px per side and 64 Mpx, and up to 256 OCR crops per call. Client timeouts are 120 s for detect and OCR, 600 s for inpainting.
- **TLS.** The server has no TLS. Terminate HTTPS at a reverse proxy and keep the bearer token private.

For contract details see [Remote execution reference](../dev/remote-execution.md); for the settings layout see [Desktop configuration](desktop-configuration.md).
