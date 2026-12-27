# syntax=docker/dockerfile:1

FROM rust:1.100-slim-bookworm AS builder

WORKDIR /src

RUN apt-get update && apt-get install -y --no-install-recommends \
    build-essential \
    cmake \
    pkg-config \
    && rm -rf /var/lib/apt/lists/*

COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY benches ./benches
COPY docs/assets/logo.png ./docs/assets/logo.png

RUN cargo build --release --locked \
    && strip /src/target/release/whatsapp-mcp-rs

FROM debian:bookworm-slim

LABEL org.opencontainers.image.source="https://github.com/jrsimog/whatsapp-mcp-rs"
LABEL org.opencontainers.image.description="Native Rust WhatsApp daemon and MCP server with WAL+FTS5 search, 14 security layers, and 87 tools."
LABEL org.opencontainers.image.licenses="MIT"
LABEL io.modelcontextprotocol.server.name="io.github.jrsimog/whatsapp-mcp-rs"

RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates \
    ffmpeg \
    poppler-utils \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --uid 65532 --create-home --shell /usr/sbin/nologin wamcp \
    && mkdir -p /data \
    && chown 65532:65532 /data \
    && chmod 0700 /data

COPY --from=builder /src/target/release/whatsapp-mcp-rs /usr/local/bin/whatsapp-mcp-rs

USER 65532:65532
WORKDIR /data
VOLUME ["/data"]

ENV WA_MCP_STORE_DIR=/data
# Bind all interfaces inside the container namespace; keep host exposure loopback-only
# via `-p 127.0.0.1:18785:18785` or dynamic host port `-p 127.0.0.1:0:18785`.
# When running with `--network host`, explicitly override
# `-e WA_MCP_API_BIND=127.0.0.1:18785 -e WA_ALLOW_REMOTE=false` to stay loopback-only on the host namespace.
ENV WA_MCP_API_BIND=0.0.0.0:18785
ENV WA_ALLOW_REMOTE=true
ENV WA_QR_MODE=terminal

EXPOSE 18785

ENTRYPOINT ["whatsapp-mcp-rs"]
CMD ["daemon", "--store-dir", "/data", "--qr-mode", "terminal"]
