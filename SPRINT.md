# Motorsport Dashboard — Sprint Plan (9 Weeks / 3 Epochs)

**Team:** Alex Pluskett, Jose Ocampo, Zack Ellis
**Structure:** 3 epoch sprints (3 weeks each), 1 weekly inter-sprint per week (9 total)
**Shared goal:** everyone gets real hands-on time in every piece of the
stack — nobody walks away only knowing Rust, or only knowing the frontend
— and the project actually ships. Roles rotate sprint to sprint; pair on
anything genuinely new rather than having one person push through it
solo.

**Exposure check (across all 9 sprints):**
| | Rust backend | Python / data | Frontend / UI | Reliability / testing |
|---|---|---|---|---|
| Alex | S1, S3 | S2 | S4, S5, S6 | S7, S8, S9 |
| Jose | S2 | S1, S3 | S4, S5 | S7, S8, S9 |
| Zack | S2, S3 | S2 | S4, S5, S6 | S7, S8, S9 |

Everyone touches all four areas at least once by the end of Epoch 1/2,
and everyone is hands-on in the reliability epoch together rather than
splitting it by layer — that one's a team effort, not a rotation.

**Feature tiers (Risk 3 mitigation, made concrete):** the Risks slide
promises "clear tiers of inclusion" to prevent over-promising. Here's
what that actually means for this plan — if an epoch runs behind, cut
from Stretch first, never from Core, and the demo always shows Core
cleanly rather than Stretch half-working.

| Tier | What it covers |
|---|---|
| **Core** (must ship) | Live data ingestion + validation, Monte Carlo predictions, the dashboard UI showing positions/predictions/strategy calls, graceful fallback on bad data (no crashes), the final demo |
| **Stretch** (cut first if behind) | Snapshot/ring-buffer replay, reconnect/backlog handling, strategy comparison chart, the full adversarial fault-injection harness (a smaller hand-built version of "bad data causes fallback" still proves the thesis if the full harness doesn't land in time) |

---

## Sprint 0 (before Week 1) — Rust Warm-Up

Your own Risk 1 mitigation says "constantly working on mini-projects" to
learn Rust — this sprint is where that actually happens, before the real
scaffold work in Sprint 1 is on the clock. All three of you, together:

- Pick one tiny, throwaway exercise (a CLI tool, a small struct + trait,
  anything with no bearing on the real codebase) and each implement it
  independently.
- Compare solutions as a group — this is where borrow-checker confusion,
  `Result`/`Option` handling, and ownership questions get worked out
  *before* they show up in Sprint 1's real scaffold and slow that sprint
  down.

This sprint has no "owner" — it's explicitly shared, since the whole
point is building a common baseline before splitting up real work.

---

## Epoch 1 — Weeks 1–3: Core Engine

**Epoch goal:** data flows end-to-end — Python ingests live timing data,
Rust race state validates and holds it, the Monte Carlo engine can run on
it — even if the prediction logic inside is still a stub.

### Sprint 1 (Week 1) — Foundations
| Owner | Focus |
|---|---|
| Alex | Rust workspace scaffold: Axum server boots, basic routing, project structure for `race_state`/`simulation` modules |
| Jose | Python ingestion service skeleton: connects to FastF1, pulls a sample session, prints raw data (no validation yet) |
| Zack | Postgres schema design + migrations; Docker Compose skeleton for the 3 planned containers (db/backend/frontend) |

**Definition of done:** `cargo run` boots an empty Axum server; Python
script successfully pulls one real FastF1 session; Postgres container
runs with the initial schema applied.

### Sprint 2 (Week 2) — Data Pipeline
| Owner | Focus |
|---|---|
| Alex | Python ingestion pipeline: real validation/sanitization layer (tuple-sequence sanity checks, pairwise position-collision check) |
| Jose | Rust `race_state`: struct definitions, DB writer (race state → Postgres), basic tokio async handler for incoming data |
| Zack | Define the Python→Rust handoff contract (JSON shape, or gRPC/HTTP boundary) and wire the two services together end to end |

**Definition of done:** a validated data point from Python actually lands
in `race_state` in Rust and gets persisted to Postgres.

### Sprint 3 (Week 3) — Simulation Core + Containers
| Owner | Focus |
|---|---|
| Alex | Monte Carlo engine skeleton with `rayon` parallelization; runs N simulations on a fixed test input |
| Jose | **ONNX integration (not PyO3 — see note below):** export the frozen-weight prediction model to `.onnx` format, load it in Rust via the `ort` crate, confirm Rust can run inference on it and get output back |
| Zack | Full containerization of all 3 services (not shared, per the fault-isolation design); confirm `docker compose up` runs the whole stack; first pass memory-safety review (`#![forbid(unsafe_code)]` check) |

**Epoch 1 demo checkpoint:** live data → validated race state → Monte
Carlo engine produces *some* output (accuracy doesn't matter yet) → all
three containers run independently and can be killed/restarted without
taking each other down.

> **Why ONNX instead of PyO3:** the original plan called for PyO3
> (embedding a Python interpreter in the Rust backend to call the trained
> model directly). Since the actual need here is inference only — load an
> already-trained, frozen model and get predictions back, not run
> arbitrary Python or train in Rust — ONNX is a better fit. The model
> still gets trained in Python like planned, just exported once to the
> `.onnx` format at the end instead of being called live. The backend
> then runs inference in pure Rust via the `ort` crate, no embedded
> Python runtime at all. This matters for the reliability thesis
> specifically: PyO3 means a second language runtime (with its own GIL
> and its own way to crash) living inside the "memory-safe,
> crash-resistant" backend. ONNX removes that risk surface entirely and
> keeps the deployed backend as a single compiled Rust binary.

---

## Epoch 2 — Weeks 4–6: Dashboard

**Epoch goal:** a working, live-updating UI showing real predictions.

### Sprint 4 (Week 4) — Web Server + UI Scaffold
| Owner | Focus |
|---|---|
| Alex | htmx + Maud base templates: static layout matching the mockup (track map, stats panel, predictions panel) |
| Jose | Axum HTTP routes serving the Maud templates; wire up static asset serving |
| Zack | WebSocket server skeleton: connection handling, a basic "hello" message round-trip to the browser |

**Definition of done:** loading the page in a browser shows the static
layout; a WebSocket connects and can send/receive a test message.

### Sprint 5 (Week 5) — Live Data + Predictions
| Owner | Focus |
|---|---|
| Alex | Wire the Monte Carlo engine's real output into the WebSocket feed — predictions actually reach the browser |
| Jose | Build the live-updating probability table and track map UI (htmx swaps on incoming WebSocket data) |
| Zack | Wire race state updates → simulation engine → broadcast loop (the "race state" box in the architecture diagram actually pushing to clients) |

**Definition of done:** running a real (or replayed) session shows live,
updating predictions on the dashboard without a page refresh.

### Sprint 6 (Week 6) — Interactivity + Resilience
| Owner | Focus |
|---|---|
| Alex | Snapshot capture buttons + ring buffer (save last N seconds of race data/predictions) |
| Jose | Reconnect / backlog-replay handling — a client that drops and reconnects catches up cleanly |
| Zack | Strategy comparison chart/offensive-defensive recommendation panel (per the functional spec) |

**Epoch 2 demo checkpoint:** full dashboard, live predictions, snapshot
capture works, a dropped WebSocket connection recovers without a crash.

---

## Epoch 3 — Weeks 7–9: Reliability

**Epoch goal:** prove the reliability thesis — the system survives bad
data, model edge cases, and crash scenarios that a legacy stack wouldn't.

### Sprint 7 (Week 7) — Fault Injection Harness
| Owner | Focus |
|---|---|
| Alex | Build the adversarial test harness: malformed model generator (all-drivers-tie case, impossible position jumps, frozen/duplicated position streams) |
| Jose | The quick internal "training server" so the team can generate adversarial models on demand |
| Zack | Harden the race-state validation layer against everything the harness throws at it; confirm graceful fallback to the neutral baseline model, not a crash |

**Definition of done:** running the adversarial harness against the
system produces logged fallback events, not crashes.

### Sprint 8 (Week 8) — Testing & Validation
| Owner | Focus |
|---|---|
| Alex | Unit + integration test suite across Rust modules |
| Jose | Run the accelerated 5-weekend simulation harness; collect uptime numbers against the 99.99%+ target |
| Zack | Container-count comparison write-up: document how many containers this architecture needs vs. a redundancy-heavy legacy equivalent (the core of the pitch) |

### Sprint 9 (Week 9) — Polish + Demo Prep
| Owner | Focus |
|---|---|
| Alex | Data lake isolation for snapshots; final bug fixes from testing |
| Jose | Final bug bash across the whole stack; cross-check functional spec against actual behavior |
| Zack | Demo script, slide deck, live-demo rehearsal (including the fault-injection demo moment) |

**Epoch 3 demo checkpoint:** the actual final presentation — live demo,
reliability numbers, container-count comparison, fault-injection proof.

---

## Notes on the rotation

- Every person touches Rust backend work, Python/data work, and
  frontend/UI work at least once across the 9 weeks — nobody is
  permanently siloed to one layer.
- Since nobody on the team has prior Rust or htmx experience, treat
  Sprints 1 and 4 (the first sprint touching each new technology) as
  pairing-heavy rather than solo — the goal there is shared
  understanding, not just a shipped feature.
- Epoch boundaries are checkpoints, not hard deadlines — if a sprint
  slips, the decision to extend vs. descope should happen at the epoch
  boundary, not mid-sprint.
- Each sprint's "Definition of done" is the bar for the weekly
  inter-sprint review, not the full epoch's bar.
- **Risk 2 mitigation, made concrete:** at each weekly inter-sprint
  check-in, explicitly ask "is anyone's sprint running heavier than the
  others right now?" and rebalance the *next* sprint's assignments if
  so — the rotation table above is a starting plan, not a contract. The
  goal is steady, sustainable weeks, not three people burning out to
  hit a date.
- If a sprint's scope turns out to be bigger than expected, that's a
  signal to trim from the Stretch tier above, not to quietly extend
  someone's hours to cover it.
