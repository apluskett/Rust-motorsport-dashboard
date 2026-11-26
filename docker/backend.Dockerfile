# Rust Back End — race_state, simulation, db_writer, api.
#
# Multi-stage: the Rust toolchain only exists in the builder, so the
# shipped image is Ubuntu 24.04 plus one compiled binary. That matches the
# platform claimed in the design spec and keeps the runtime surface small.
#
# Build context is the repo root (see docker-compose.yml), so every COPY
# path below is repo-relative.

FROM docker.io/library/rust:1-slim-bookworm AS builder

# native-tls (pulled in via ort's downloader) links against system OpenSSL
# on Linux, so the builder needs pkg-config and the dev headers.
#
# g++ is here because the ort crate links against ONNX Runtime, which is
# C++. The slim Rust image ships cc but no libstdc++ development files, so
# without g++ the link step fails with "unable to find library -lstdc++"
# after a full successful compile — a confusing place to find out.
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        g++ \
        pkg-config \
        libssl-dev \
        ca-certificates \
    && rm -rf /var/lib/apt/lists/*

# There is no database during an image build. This tells the sqlx query
# macros to verify against the committed backend/.sqlx cache instead of
# opening a connection. Without it the build fails with
# "error communicating with database" — which is also what happens locally
# if you run cargo without Postgres up.
ENV SQLX_OFFLINE=true

WORKDIR /build

COPY backend/Cargo.toml backend/Cargo.lock ./
COPY backend/.sqlx ./.sqlx
COPY backend/src ./src
COPY backend/build.rs ./build.rs
# sqlx::migrate!("../migrations") embeds the schema at compile time,
# relative to the crate (/build), so the files sit at /migrations here.
COPY migrations /migrations

RUN cargo build --release --locked


FROM docker.io/library/ubuntu:24.04

# curl is here for the compose healthcheck; libstdc++6 for the ONNX
# runtime that the ort crate links against.
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        ca-certificates \
        curl \
        libssl3 \
        libstdc++6 \
    && rm -rf /var/lib/apt/lists/*

# Run as an unprivileged user. Nothing here needs root, and a container
# that cannot write outside its own process is one less thing to worry
# about during a race weekend.
RUN useradd --system --create-home --shell /usr/sbin/nologin msd \
    && mkdir -p /data /lake && chown msd:msd /data /lake

COPY --from=builder /build/target/release/backend /usr/local/bin/backend

USER msd

ENV BIND_ADDR=0.0.0.0:3000
# One JSON line per Monte Carlo run (see backend/src/simulation/runner.rs).
ENV PREDICTIONS_FILE=/data/predictions.jsonl
EXPOSE 3000

CMD ["/usr/local/bin/backend"]
