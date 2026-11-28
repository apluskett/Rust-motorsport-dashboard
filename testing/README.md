# Fault-injection harness (Epoch 3)

Dev tooling that tries to break the system, so the reliability claim has
evidence behind it. Not shipped; deliberately outside `backend/`
(ARCHITECTURE.md).

Two halves:

| | What it attacks | How it runs |
|---|---|---|
| **Data streams** (`harness/streams.py`, `harness/run.py`) | the backend's `/ingest` validation, live state and predictions | black-box, against a running backend |
| **Models** (`harness/models.py`, `backend/src/simulation/adversarial.rs`) | the ONNX model loader and the Monte Carlo engine | generated models, loaded by the backend's own code |

```bash
cd testing && uv sync
```

## Data streams

Each scenario is a clean synthetic 20-car race with one fault injected
part-way through, then more clean laps:

| Scenario | Fault |
|---|---|
| `baseline` | none: the control |
| `all_drivers_tie` | every car P1, zero gap, same lap, for three laps |
| `impossible_position_jumps` | last to first and back every 10 seconds |
| `frozen_stream` | one timing update resent 500 times |
| `duplicated_positions` | two cars in every position |
| `time_travel` | timestamps and lap counts going backwards |
| `absurd_values` | 1 ms laps, 30-year laps, P40 of 20, a million-lap tyre... |
| `malformed_envelopes` | not JSON, truncated, binary, 4 MB of junk, 10k-deep nesting |
| `session_chaos` | `session_start` flapping, roster dropping cars mid-race |
| `flag_storm` | 1000 flag changes in a minute |
| `unknown_version` | a contract v2 message (should be nacked and closed) |

**Run it against a throwaway stack**: every scenario is really ingested
and stored as a "Harness GP: …" session.

```bash
uv run python harness/run.py --backend http://localhost:3000 \
    --i-know-this-writes-harness-sessions [--only frozen_stream,...] [--json out/report.json]
```

Verdicts, worst first:

- `CRASH`: `/health` stopped answering, or `/ingest` dropped unexpectedly.
- `INSANE`: predictions came out impossible (probabilities not summing to 1, places outside the field).
- `STALLED`: no predictions from the clean laps after the fault.
- `ACCEPTED`: it survived, but acked faulty messages. A validation gap; the messages are listed.
- `HANDLED`: it survived and rejected every faulty message.

Exit code 1 for any `CRASH`, `INSANE` or `STALLED`. `ACCEPTED` is a
finding for the validation layer (`backend/src/race_state/`), not a
failure to survive.

## Models

```bash
uv run python harness/models.py      # writes out/models/*.onnx + manifest.json
cd ../backend && ADVERSARIAL_MODELS=../testing/out/models \
    cargo test adversarial_models -- --ignored --nocapture
```

16 models with the real model's interface (`race_data` [1, 3] in,
`predicted_lap_time` [1, 1] out), each broken one way: `reject` (corrupt,
empty, wrong names, types or shapes: must fail with an error),
`garbage` (NaN, infinite, negative, 10^30 ms, 0 ms laps: the engine must
fall back to its baseline lap model), `adversarial` (every car the same
lap; lap time swinging with position; tyres getting faster: the engine
must stay sane). The test fails only on a panic.

## Findings so far (2026-11-26)

- **Fixed**: `load_onnx_model` built a new ONNX Runtime environment on
  every call; ONNX Runtime allows one per process, so every model load
  after the first failed. It's now built once (`machine_learning_handler.rs`).
- No `CRASH`, `INSANE` or `STALLED` in any data scenario; no model panics.
- `ACCEPTED` (validation gaps, for the race-state hardening): all drivers
  tied at P1, last-to-first jumps, 500 identical resends, two cars per
  position, time going backwards, absurd values (1 ms lap, P40 of 20,
  lap 4 billion, unknown compound), `session_start` flapping, flag storms.
- **Fixed**: garbage models ran with no fallback (NaN, infinite, negative,
  zero and 10^30 ms lap times reached the engine). The engine now uses its
  tyre model for any lap a model gets wrong: not finite, or outside half to
  double the tyre model's lap (`guarded_lap_time_s`, `monte_carlo.rs`).
  All five garbage models now run sane races. The live backend never
  loaded an ONNX model (it races on the tyre model), so this guards the
  ONNX path for when it's wired in.
