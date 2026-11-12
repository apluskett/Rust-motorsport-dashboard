# SOURCES.md

Running summary of cited sources. See Project-Manual/CITATIONS.md for
the format and the explanation requirement.

## contracts/race_update.schema.json
- **Source:** Claude
- **What it's for:** JSON Schema both services validate the wire format against
- **PR:** <https://github.com/apluskett/Rust-motorsport-dashboard/pull/7>

## contracts/validate_contract.py
- **Source:** Claude
- **What it's for:** 18 accept/reject checks that fail if the schema is weakened
- **PR:** <https://github.com/apluskett/Rust-motorsport-dashboard/pull/7>

## Project-Manual/DATA_CONTRACT.md
- **Source:** Claude, edited and extended by Zack
- **What it's for:** The Python-to-Rust wire format spec and the validation boundary between services
- **PR:** <https://github.com/apluskett/Rust-motorsport-dashboard/pull/8>

## migrations/0001_initial_schema.sql
- **Source:** Claude
- **What it's for:** Initial Postgres schema, 9 tables covering ingest, race state, predictions, and ingest health
- **PR:** <https://github.com/apluskett/Rust-motorsport-dashboard/pull/8>

## docker/docker-compose.yml
- **Source:** Claude
- **What it's for:** Four-container stack with health-gated startup ordering
- **PR:** <https://github.com/apluskett/Rust-motorsport-dashboard/pull/8>

## backend/src/main.rs — ingest handler
- **Source:** Written by Zack; reviewed with Claude, which caught the
  serde `Option` leniency, the missing `timestamptz` cast, and the
  reconnect failure on the unique constraint
- **What it's for:** WebSocket ingest endpoint, contract parsing, ack/nack, persistence
- **PR:** <(https://github.com/apluskett/Rust-motorsport-dashboard/pull/8)>

## backend/src/api/ws.rs
- **Source:** Written by Zack from pseudocode by Claude, which also
  verified the handler against axum 0.8.9 and clippy
- **What it's for:** Browser-facing WebSocket endpoint — server sends a
  greeting on connect, then echoes what the client sends
- **PR:** <(https://github.com/apluskett/Rust-motorsport-dashboard/pull/16)>

## backend/src/race_state/store.rs
- **Source:** Written by Zack; Claude described the shape and flagged the
  missing `Default` impl
- **What it's for:** Holds the latest timing update per driver so the
  prediction loop has a current grid to simulate
- **PR:** <(https://github.com/apluskett/Rust-motorsport-dashboard/pull/21)>

## backend/src/api/broadcast.rs
- **Source:** Claude, reviewed by Zack
- **What it's for:** Timer loop that snapshots race state, runs the Monte
  Carlo simulation off the async runtime, and publishes results to all
  connected browsers
- **PR:** <(https://github.com/apluskett/Rust-motorsport-dashboard/pull/21)>

## backend/src/api/ws.rs — prediction fan-out
- **Source:** Written by Zack; Claude supplied the `tokio::select!` skeleton
  and the three `RecvError` cases to handle
- **What it's for:** Subscribes each browser to the prediction broadcast and
  forwards messages, skipping ahead rather than stalling when a client lags
- **PR:** <(https://github.com/apluskett/Rust-motorsport-dashboard/pull/21)>

## ingestion/src/Ingestion/send_test_grid.py
- **Source:** Claude
- **What it's for:** Sends a synthetic 20-car grid so prediction timings are
  measured against a realistic field rather than the single-car example
- **PR:** <(https://github.com/apluskett/Rust-motorsport-dashboard/pull/21)>
