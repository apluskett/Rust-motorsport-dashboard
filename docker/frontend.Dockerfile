# Rust Front End — the dashboard the browser talks to.
#
# Same shape as backend.Dockerfile: the Rust toolchain exists only in the
# builder, so the shipped image is Ubuntu 24.04 plus one binary and the
# static assets.
#
# Build context is the repo root (see docker-compose.yml), so every COPY
# path below is repo-relative.

FROM docker.io/library/rust:1-slim-bookworm AS builder

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        pkg-config \
        libssl-dev \
        ca-certificates \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /build

COPY frontend/Cargo.toml frontend/Cargo.lock ./
COPY frontend/src ./src

# Needed at BUILD time, not just run time: track.rs embeds
# static/tracks/interlagos.json with include_str!, so the compile fails
# without it.
COPY frontend/static ./static

RUN cargo build --release --locked


FROM docker.io/library/ubuntu:24.04

# curl is for the compose healthcheck.
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        ca-certificates \
        curl \
        libssl3 \
    && rm -rf /var/lib/apt/lists/*

RUN useradd --system --create-home --shell /usr/sbin/nologin msd

COPY --from=builder /build/target/release/frontend /usr/local/bin/frontend
COPY --chown=msd:msd frontend/static /app/static

USER msd

# routes.rs falls back to the compile-time manifest path, which points at
# the builder's /build. This tells the binary where the files actually are.
ENV STATIC_DIR=/app/static
ENV BIND_ADDR=0.0.0.0:3369
EXPOSE 3369

CMD ["/usr/local/bin/frontend"]
