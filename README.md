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
docker/podman compose -f (docker/docker)/(podman/podman)-compose.yml up --build
```

### Run just one piece locally (while developing)

```bash
# Ingestion service
cd ingestion && uv run python -m <package>.main

# Backend
cd backend && cargo run

# Frontend
cd frontend && cargo run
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
