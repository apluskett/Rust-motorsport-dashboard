# Python live motorsport race data server — the only place in the repo
# that talks to FastF1, and the sender that feeds the Rust backend.
#
# Build context is the repo root (see docker-compose.yml).

FROM docker.io/library/ubuntu:24.04

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        python3 \
        python3-venv \
        ca-certificates \
    && rm -rf /var/lib/apt/lists/*

# CONVENTIONS.md says uv, not pip, so the lock file stays the source of
# truth inside the image too. Pulling the binary from its own image is
# faster and more reproducible than installing it through pip.
COPY --from=ghcr.io/astral-sh/uv:0.13.1 /uv /usr/local/bin/uv

# Dependencies first, in their own layer: they only change when
# pyproject.toml or uv.lock change, so editing Python source does not
# trigger a reinstall.
WORKDIR /app/ingestion
COPY ingestion/pyproject.toml ingestion/uv.lock ./
RUN uv sync --frozen --no-dev --no-install-project

# sender.py finds the contract examples with
#   Path(__file__).parents[3] / "contracts" / "examples"
# From /app/ingestion/src/Ingestion/sender.py that resolves to /app, so
# these two COPY targets have to keep exactly this layout or the examples
# will not be found at run time.
WORKDIR /app
COPY ingestion/ /app/ingestion/
COPY contracts/ /app/contracts/

ENV PATH="/app/ingestion/.venv/bin:$PATH"

RUN useradd --system --create-home --shell /usr/sbin/nologin msd \
    && mkdir -p /captures /cache \
    && chown -R msd:msd /app /captures /cache
USER msd

# Live F1 client: captures raw frames to /captures and sends shaped messages
# to the backend. To replay a saved capture instead:
#   docker compose -f docker/docker-compose.yml run --rm ingestion \
#     python /app/ingestion/src/Ingestion/replay.py file /captures/<file>.jsonl
ENV CAPTURE_DIR=/captures
CMD ["python", "/app/ingestion/src/Ingestion/fastf1_client.py"]
