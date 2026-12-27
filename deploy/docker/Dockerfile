# syntax=docker/dockerfile:1
# The MCP server with its Studio web UI, and the `nucleation` command line.
# (Dockerfile.worker builds the compute worker for Minecraft servers.)
#
# Build from the repo root:
#   docker build -f deploy/docker/Dockerfile -t nucleation .
#
# MCP + Studio on http://127.0.0.1:2565, workspaces kept in the volume. There is no
# login, so publish the port on loopback only:
#   docker run -d --name nucleation -p 127.0.0.1:2565:2565 -v nucleation:/data nucleation
#
# One command on files in the current folder:
#   docker run --rm -u "$(id -u):$(id -g)" -v "$PWD:/work" --entrypoint nucleation nucleation info build.litematic

FROM node:22-bookworm-slim AS ui
# Laid out as in the repo: the UI imports the example panels beside it.
WORKDIR /mcp/ui
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/* \
    # The renderer is a dependency from GitHub, and there is no SSH key in here.
    && git config --global url."https://github.com/".insteadOf "ssh://git@github.com/"
COPY services/mcp/ui/package.json services/mcp/ui/package-lock.json ./
RUN npm ci
COPY services/mcp/examples ../examples
COPY services/mcp/ui ./
RUN npm run build

FROM rust:1.92-slim-bookworm AS builder
WORKDIR /src
RUN apt-get update && apt-get install -y --no-install-recommends \
        pkg-config build-essential ca-certificates git \
    && rm -rf /var/lib/apt/lists/*
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY services ./services
COPY tools ./tools
# Fewer parallel compilers for a machine short of memory: --build-arg CARGO_BUILD_JOBS=2
ARG CARGO_BUILD_JOBS
RUN cargo build --release --locked -p nucleation-mcp \
    && cargo build --release --locked -p nucleation-cli --features mcp-http \
    && strip target/release/nucleation-mcp target/release/nucleation

FROM debian:bookworm-slim AS runtime
# Mesa's software Vulkan driver renders pictures without a GPU.
RUN apt-get update && apt-get install -y --no-install-recommends \
        ca-certificates curl ffmpeg libvulkan1 mesa-vulkan-drivers \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --home-dir /data nucleation \
    && install -d -o nucleation -g nucleation /data /work

COPY --from=builder /src/target/release/nucleation-mcp /src/target/release/nucleation /usr/local/bin/
# Where nucleation-mcp looks for it: beside the folder it is in.
COPY --from=ui /mcp/ui/dist /usr/local/ui

ENV NUCLEATION_HOME=/data
VOLUME /data
WORKDIR /work
EXPOSE 2565
USER 10001

HEALTHCHECK --interval=15s --timeout=3s --start-period=10s --retries=3 \
    CMD curl -fsS http://127.0.0.1:2565/health || exit 1

ENTRYPOINT ["/usr/local/bin/nucleation-mcp"]
CMD ["--http", "0.0.0.0:2565"]
