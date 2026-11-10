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
## frontend/src/bridge.rs + routes.rs debug mode (Sprint 5)
- **Source:** Claude (Claude Code), at the team's request, on top of
  Jose's `live_updates.rs` from #17
- **What it's for:** Keeps one WebSocket connection to the backend's `/ws`,
  turns each prediction into a `DashboardView`, renders Jose's out-of-band
  fragments and pushes them to every browser on the frontend's `/ws`.
  `DASHBOARD_DEBUG=1` switches the page to the simulated `/ws-test` feed
- **PR:** <TODO: link once the PR is opened>; the writeup goes in the PR description
