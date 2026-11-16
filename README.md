# Motorsport Dashboard

A real-time motorsport strategy dashboard: live race data in, Monte
Carlo + ML-driven predictions out. Built as a senior capstone project
(CS 4360) with a deliberate focus on reliability — the system is
designed to stay up and degrade gracefully under bad data, rather than
crash, using a memory-safe Rust core.

**Team:** Alex Pluskett, Jose Ocampo, Zack Ellis

> Everything below is a starting draft — adjust freely as the real repo
> takes shape. Treat this as scaffolding, not gospel.

---

## What this is

- Live race data (driver positions, timing) ingested from a public F1
  data source.
- A Monte Carlo simulation engine, guided by a pre-trained ML model,
  produces strategy predictions and outcome probabilities.
- A live-updating dashboard shows positions, predictions, and
  offensive/defensive strategy recommendations as the race unfolds.
- Reliability is a first-class goal, not an afterthought: the system
  is built to validate incoming data, fall back gracefully on anything
  implausible, and survive crash/fault scenarios a typical legacy
  stack wouldn't.

See `ARCHITECTURE.md` for how the pieces fit together, and
`CONVENTIONS.md` for toolchain setup and coding standards.

---

## Tech stack

| Layer | Technology |
|---|---|
| Frontend | htmx + WebSocket extension, server-rendered HTML fragments, Maud (compile-time checked templates) |
| Backend | Rust — Axum web server, tokio async runtime |
| Prediction | PyO3 (Rust ↔ Python bindings), pre-trained ML model (frozen weights), Monte Carlo engine (rayon) |
| Data ingestion | Python, FastF1 |
| Persistence | PostgreSQL |
| Deployment | Docker/Podman (separate containers per service — see `ARCHITECTURE.md`) |

---

## Getting started

> These commands are a best guess at the real setup — confirm/update
> once the repo structure is actually scaffolded in Sprint 0/1.

### Prerequisites

- [Rust via rustup](https://rustup.rs) (default profile — see
  `CONVENTIONS.md`)
- [uv](https://docs.astral.sh/uv/) for Python dependency management
- Docker/Podman + Docker/Podman Compose

### Clone and set up

```bash
git clone <repo-url>
cd motorsport-dashboard

# Python ingestion service
cd ingestion
uv sync
cd ..

# Rust frontend + backend
cd frontend && cargo build && cd ..
cd backend && cargo build && cd ..
```

### Run everything

```bash
cp docker/.env.example docker/.env    # once; adjust ports or add an F1 account
docker compose -f docker/docker-compose.yml up --build    # or: podman compose ...
```

That starts the database, the backend (port 3000) and the live ingestion
client. The frontend sits behind the `frontend` profile until its
Dockerfile exists (`--profile frontend`). If something else already
uses port 5432, set `POSTGRES_PORT` in `docker/.env`.

### Run just one piece locally (while developing)

Run Python commands from `ingestion/`, not `ingestion/src/Ingestion`.

```bash
# Database only
docker compose -f docker/docker-compose.yml up -d db

# Backend (needs the database)
cd backend
DATABASE_URL=postgres://msd:msd_dev_password@localhost:5432/motorsport cargo run

# Live ingestion client (needs the backend). Records every frame to
# captures/<date>.jsonl; CAPTURE=0 turns that off.
cd ingestion
BACKEND_WS_URL=ws://localhost:3000/ingest uv run python src/Ingestion/fastf1_client.py

# Frontend
cd frontend && cargo run
```

### Replay a past race (demos and testing)

There is no live F1 session on a weekday, so demos run on a recorded
race. `replay.py` feeds it through exactly the same code path as the
live client: shaping, the backend link, `/ingest`.

```bash
cd ingestion

# Replay a capture file at 10x real time
uv run python src/Ingestion/replay.py file captures/2025-sao-paulo-race.jsonl \
    --speed 10 --from-lap 2

# Or download a past race from F1's archive first. Needs an F1 account
# in F1_USERNAME / F1_PASSWORD. --save keeps it for next time.
uv run python src/Ingestion/replay.py archive 2025 "São Paulo Grand Prix" Race \
    --save captures/2025-sao-paulo-race.jsonl --speed 10 --from-lap 2
```

- `--from-lap 2`, not 1: F1 reports lap 1 before the start, so
  `--from-lap 1` spends the replay on the pre-race. Frames before the
  chosen lap are sent without waiting.
- `--speed 0` sends everything as fast as possible; `--download-only`
  saves without replaying; `--url` points at a backend other than
  `ws://localhost:3000/ingest`.
- `captures/` is gitignored (each race is ~12 MB), so each machine
  downloads its own.
- A healthy replay ends with a line like
  `Done. pipeline={...} link={'acked_timing_update': ..., 'acked_track_status': 10, ...}`
  and no `nacked_` counts.

### Tests

```bash
cd ingestion && uv run pytest                    # ingestion
uv run --with jsonschema python contracts/validate_contract.py   # contract, from the repo root
cd backend && cargo test                         # backend
```

---

## Project structure

See `ARCHITECTURE.md` for the full breakdown and the "if you're adding
X, it goes in Y" lookup table. Quick summary:

```
frontend/    Rust — Axum + htmx/Maud, talks to the browser
backend/     Rust — race state, validation, Monte Carlo engine, DB writer
ingestion/   Python — FastF1 pull, first-pass sanitization
migrations/  Postgres schema
(docker/podman)/      (Docker/podman)files + compose config
```

---

## Development workflow

- Sprints and epoch structure: see `sprint_plan.md`
- Coding conventions, linting/formatting setup, and troubleshooting:
  see `CONVENTIONS.md`
- Before pushing: `cargo fmt && cargo clippy -- -D warnings` (Rust),
  `uv run ruff check .` (Python)

---

## Status

Early development — Epoch 1 (core engine) in progress.
