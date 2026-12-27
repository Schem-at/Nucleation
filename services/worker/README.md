# `nucleation-worker` — Standalone Remote Compute Daemon

`nucleation-worker` lets any Fabric or Paper/Spigot Minecraft server running Nucleation offload heavy redstone regions, multi-million-tick warps, and seed fuzzing onto a **separate machine, laptop, home server, or Kubernetes cluster** over a low-overhead binary TCP protocol.

By default, Nucleation always runs regions locally in-process via JNI. `nucleation-worker` is purely opt-in when you want extra CPU cores or isolated compute off the main Minecraft host.

```mermaid
flowchart LR
  G["Minecraft server: nucleation-tick"] -- "binary TCP, 25595" --> W["nucleation-worker"]
  W --> A["Region A"]
  W --> B["Region B"]
  P["Prometheus, Kubernetes probes"] -- "HTTP, 9090" --> W
```

<p align="center">
<img src="../../docs/media/mctick-sim.gif" width="700" alt="A piston door stepped tick by tick, with a chart of blocks changed on each tick">
<br><sub>Each hosted region runs on <a href="../../crates/mc-tick/README.md">mc-tick</a>, the same engine used in-process.</sub>
</p>

## Features

- **Concurrent per-region execution** — each hosted region has its own `Arc<Mutex<FabricRegionEngine>>` running across all CPU cores with Cranelift native JIT.
- **1-RTT TCP pipelining** — player block interactions (`OP_USE_BLOCK`) pipeline with stepping (`OP_STEP_INTO_BUFFER`) in a single round-trip with zero main-thread stalls on the Minecraft server.
- **Production & Kubernetes ready** — built-in HTTP `/healthz`, `/readyz`, and Prometheus `/metrics` endpoints, graceful `SIGTERM` drain, `--max-regions` capacity cap, shared bearer token auth, and automatic orphan region cleanup on disconnect.

---

## Quick Start

### Option 1: Download Prebuilt Binary
Grab `nucleation-worker-<os>-<arch>.{tar.gz,zip}` from **[GitHub Releases](https://github.com/Schem-at/Nucleation/releases)**.

### Option 2: Build from Source
```bash
cargo build --release --locked -p nucleation-worker
./target/release/nucleation-worker \
  --bind 0.0.0.0:25595 \
  --metrics-bind 127.0.0.1:9090 \
  --token "my-secret-token" \
  --max-regions 64
```
> **Security tip:** Bind `--bind` to a private LAN / Tailscale IP (e.g. `100.x.y.z:25595`) and always set `--token` if exposed beyond localhost.

### Option 3: Docker / Kubernetes / systemd
```bash
# Docker
docker build -f deploy/docker/Dockerfile.worker -t nucleation-worker .
docker run -d --name nucleation-worker \
  -p 25595:25595 -p 9090:9090 \
  -e NUCLEATION_WORKER_TOKEN=my-secret-token \
  nucleation-worker

# Kubernetes (Deployment + Service + HPA + probes). Push the image to your registry
# and name it in the manifest first; there is no published one.
kubectl apply -f deploy/k8s/nucleation-worker.yaml

# Linux systemd service
# See deploy/systemd/nucleation-worker.service
```

---

## CLI Options & Environment Variables

| Flag | Env Var | Default | Description |
|---|---|---|---|
| `-b, --bind <addr:port>` | `NUCLEATION_BIND` | `0.0.0.0:25595` | Binary TCP RPC listen address |
| `-m, --metrics-bind <addr\|off>` | `NUCLEATION_METRICS_BIND` | `0.0.0.0:9090` | HTTP `/healthz`, `/readyz`, `/metrics` address |
| `-t, --token <secret>` | `NUCLEATION_WORKER_TOKEN` | *(none)* | Optional shared bearer token required on connect |
| `--max-regions <N>` | `NUCLEATION_MAX_REGIONS` | `0` (unlimited) | Maximum concurrent hosted regions (`/readyz` returns `503` when full) |
| `--max-history-frames <N>` | `NUCLEATION_MAX_HISTORY_FRAMES` | `0` (engine limit, 4096) | Most ticks of history one region may record, whatever the Minecraft server asks for |
| `--drain-timeout <secs>` | `NUCLEATION_DRAIN_TIMEOUT_SECS` | `15` | Graceful `SIGTERM` drain timeout |

## Heartbeats

The Minecraft side sends a heartbeat when a connection has been idle for 15 seconds, so NATs and firewalls do not drop the connection of a paused region, and a worker that disappears is noticed within half a minute. In return, the worker closes a connection that has announced heartbeats and then stays silent for 45 seconds, and frees its regions. Clients that send no heartbeats are never timed out, and newer clients fall back to `OP_PING` with an older worker, so either side can be updated first.

---

## Connecting from Minecraft

Once `nucleation-worker` is running, connect live in-game (Fabric or Paper/Spigot):

```text
/nuc worker connect <host:port> [token]
/nuc worker status
/nuc worker migrate <region> remote   # move an existing region onto the worker
/nuc worker migrate <region> local    # move it back to local JNI
/nuc worker local                     # keep existing remote regions, bind new ones locally
/nuc worker disconnect                # migrate everything back to local JNI and disconnect
```

To auto-connect on server startup, set `NUCLEATION_WORKER_ENDPOINT`, `NUCLEATION_WORKER_TOKEN`, and `NUCLEATION_WORKER_DEFAULT=true` (or configure them in `config/nucleation/config.json`).
