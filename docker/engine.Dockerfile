# The Bento engine (API with the background worker in the same process) on Debian trixie.
# llama-server-build compiles the smart search runtime; llama-server-none skips it (faster dev images,
# smart search then reports a runtime error and search falls back to text).
ARG LLAMA_SERVER_STAGE=llama-server-build

FROM rust:1.98-slim-trixie AS engine-build
RUN apt-get update \
    && apt-get install -y --no-install-recommends libheif-dev pkg-config \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY VERSION ./VERSION
COPY apps/engine ./apps/engine
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/apps/engine/target \
    cd apps/engine \
    && cargo build --release --locked -p bento-cli --bin bento-sidecar --bin bento \
    && install -D target/release/bento-sidecar target/release/bento -t /opt/bento/

# llama-server (smart search) from the pinned, digest-checked llama.cpp source, with the same script as the
# installers, built on the runtime's own Debian base.
FROM debian:trixie-slim AS llama-server-build
RUN apt-get update \
    && apt-get install -y --no-install-recommends build-essential ca-certificates cmake curl \
    && rm -rf /var/lib/apt/lists/*
COPY scripts/build-llama-server.sh /build/build-llama-server.sh
RUN bash /build/build-llama-server.sh --out /opt/llama-server --cache /tmp/llama-cache \
    && rm -rf /tmp/llama-cache

FROM debian:trixie-slim AS llama-server-none
RUN mkdir -p /opt/llama-server

FROM ${LLAMA_SERVER_STAGE} AS llama-server

FROM debian:trixie-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl ffmpeg libheif1 \
    && rm -rf /var/lib/apt/lists/*
COPY --from=engine-build /opt/bento /usr/local/bin/
COPY --from=llama-server /opt/llama-server /opt/llama-server
ENV BENTO_LLAMA_SERVER_PATH=/opt/llama-server/llama-server \
    DATA_DIR=/app/data
WORKDIR /app
EXPOSE 8000
CMD ["bento-sidecar", "api", "--migrate"]
