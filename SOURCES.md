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

## ingestion/src/Ingestion/shaping.py + ingestion_tests/test_shaping.py
- **Source:** Claude (Claude Code), with F1 feed field names checked
  against FastF1's parser (`fastf1/_api.py`)
- **What it's for:** Merges F1's partial live-timing frames and shapes them
  into contract `session_start` / `timing_update` / `heartbeat` messages
- **PR:** <(https://github.com/apluskett/Rust-motorsport-dashboard/pull/18)>

## ingestion/src/Ingestion/backend_link.py, pipeline.py, replay.py + ingestion_tests/test_backend_link.py
- **Source:** Claude (Claude Code). Archive download uses FastF1's F1
  account sign-in (`fastf1.internals.f1account`) against F1's own archive
- **What it's for:** Non-blocking sender to the backend's `/ingest` socket
  (seq, ack/nack, heartbeat, reconnect), the glue from F1 frames to it, and
  replay of captures or archived sessions through the same path
- **PR:** <(https://github.com/apluskett/Rust-motorsport-dashboard/pull/18)>

## backend/src/simulation/monte_carlo.rs — pace uncertainty
- **Source:** Claude (Claude Code), at the team's request, after replaying
  the 2025 São Paulo GP archive showed 100% predictions built on
  safety-car laps
- **What it's for:** `DriverState::base_lap_sd_s`: each iteration draws
  every car's base pace once from Normal(`base_lap_s`, `base_lap_sd_s`), so
  a pace estimated from one or two laps spreads the outcomes instead of
  deciding the race. 0 keeps the old behaviour (and seeded results)
- **PR:** <(https://github.com/apluskett/Rust-motorsport-dashboard/pull/18)>

## track_status message: shaping.py, pipeline.py, backend_link.py, replay.py, backend/src/main.rs, backend/src/race_state/state.rs, contracts/
- **Source:** Claude (Claude Code). F1 TrackStatus codes checked against
  the 2025 São Paulo race archive (codes 1, 2, 4, 6, 7) and FastF1's track
  status docs (code 5)
- **What it's for:** Carries the whole-track flag state (green, yellow,
  safety car, VSC, red) from F1's TrackStatus feed to the backend as a new
  contract message, so laps run behind a safety car or VSC can be left out
  of race pace. The link keeps the session's flag history and resends it on
  every connection so a reconnect never loses a safety-car period
- **PR:** <TODO: link once the PR is opened>; the writeup goes in the PR description

## ingestion/src/Ingestion/send_test_grid.py
- **Source:** Claude
- **What it's for:** Sends a synthetic 20-car grid straight to the backend so
  prediction timings can be measured on a full field without needing a
  replay archive. The single-car contract example makes every probability
  trivially 1.0 and understates the simulation cost by roughly 20x
- **PR:** <TODO: link once the PR is opened>; the writeup goes in the PR description
- **PR:** <(https://github.com/apluskett/Rust-motorsport-dashboard/pull/18)>

## Backend live race + simulation runner (Sprint 5)
- **Files:** `backend/src/race_state/live.rs`, `backend/src/simulation/grid.rs`,
  `backend/src/simulation/runner.rs`, `backend/src/app.rs`,
  `backend/src/api/ws.rs` (rewritten), wiring in `backend/src/main.rs`
- **Source:** Claude (Claude Code), at the team's request (see the PR)
- **What it's for:** Live race state from validated timing updates, live state
  turned into the Monte Carlo grid, the loop that runs the engine and
  publishes each prediction to `predictions.jsonl`, `/ws` and Postgres
- **PR:** <(https://github.com/apluskett/Rust-motorsport-dashboard/pull/23) (replaces #19, merged into the wrong branch)>

## Pace estimate and pit counting on real data (Sprint 5)
- **Files:** `backend/src/simulation/grid.rs` (lap filter, `lap_sample`,
  `shrink`), `backend/src/race_state/live.rs` (`race_started`)
- **Source:** Claude (Claude Code), at the team's request, after replaying
  the 2025 São Paulo GP archive. The shrinkage is the standard
  normal-normal (conjugate Gaussian) update: a car's own pace estimate
  combined with the field median as a prior, weighted by their variances
- **What it's for:** Clean laps measured against the field's best, not the
  car's own; thin evidence pulled toward the field and handed to the engine
  as `base_lap_sd_s`; pre-race pit-lane trips (reconnaissance laps, a
  pit-lane start) no longer counted as stops
- **PR:** <(https://github.com/apluskett/Rust-motorsport-dashboard/pull/23) (replaces #19, merged into the wrong branch)>

## Safety car / VSC laps left out of pace (Sprint 5)
- **Files:** `backend/src/race_state/live.rs` (flag timeline,
  `apply_track_status`, neutralised-lap check), `backend/src/main.rs`
  (`track_status` wiring), `backend/src/simulation/runner.rs`
  (`track_status` in each prediction)
- **Source:** Claude (Claude Code), at the team's request, after the 2025
  São Paulo GP replay showed safety-car laps read as race pace. Timestamps
  parsed with the `chrono` crate
- **What it's for:** Keeps `track_status` changes as a timeline and leaves
  any lap that overlaps a safety car, VSC or red flag out of the pace
  estimate, checked by time so a resent or late flag change still applies
- **PR:** <(https://github.com/apluskett/Rust-motorsport-dashboard/pull/23) (replaces #19, merged into the wrong branch)>

## Late pit stops and missing gaps in the grid builder (Sprint 5)
- **Files:** `backend/src/simulation/grid.rs` (`stop_pays_off`, unknown-gap
  handling), `backend/src/simulation/runner.rs` (lap count to the grid)
- **Source:** Claude (Claude Code), at the team's request, after scoring
  full replays of the 2025 São Paulo GP against the real result
- **What it's for:** A car may stop again only if fresh tyres win back the
  pit loss before the flag (the engine pitted the leader with one lap to
  go). A missing gap means lapped only when the lap count says so (F1 sends
  an empty gap when the leader pits and loses the lead)
- **PR:** <(https://github.com/apluskett/Rust-motorsport-dashboard/pull/23) (replaces #19, merged into the wrong branch)>

## Pace uncertainty floor (Sprint 5)
- **Files:** `backend/src/simulation/grid.rs` (`PACE_SD_FLOOR_S`)
- **Source:** Claude (Claude Code), at the team's request. Value chosen by
  replaying the 2025 São Paulo and Mexico City GPs through the backend and
  scoring every prediction against the real result with position log loss
  (a standard proper scoring rule for probability forecasts)
- **What it's for:** A floor of 0.5 s/lap on each car's pace uncertainty,
  so a few consistent laps can't make the engine certain of a result the
  rest of the race can still change
- **PR:** <(https://github.com/apluskett/Rust-motorsport-dashboard/pull/23) (replaces #19, merged into the wrong branch)>

## frontend/src/bridge.rs + routes.rs debug mode (Sprint 5)
- **Source:** Claude (Claude Code), at the team's request, on top of
  Jose's `live_updates.rs` from #17
- **What it's for:** Keeps one WebSocket connection to the backend's `/ws`,
  turns each prediction into a `DashboardView`, renders Jose's out-of-band
  fragments and pushes them to every browser on the frontend's `/ws`.
  `DASHBOARD_DEBUG=1` switches the page to the simulated `/ws-test` feed
- **PR:** <(https://github.com/apluskett/Rust-motorsport-dashboard/pull/23) (replaces #19, merged into the wrong branch)>

## Live header, gaps and placeholder panels (Sprint 6)
- **Source:** Claude (Claude Code), at the team's request, extending the
  Sprint 5 bridge and Jose's `live_updates.rs`
- **What it's for:** Live updates used to swap only the predictions and
  track map, so the lap, gaps, tyres and session stayed on the page-load
  sample numbers during a race. Each update now also resends the lap,
  tyres (our car's compound, age and stops), session (with the safety car
  or other flag) and gaps panels. Before data arrives, and for the
  recommendation panels that aren't wired yet, the page shows dashes and
  "not live yet" instead of sample numbers. Touches `bridge.rs`,
  `live_updates.rs`, `templates/header.rs`, `templates/panels.rs` and
  `view.rs`
- **PR:** <(https://github.com/apluskett/Rust-motorsport-dashboard/pull/24)>

## Snapshot capture buttons + ring buffer (Sprint 6)
- **Source:** Claude (Claude Code), at the team's request
- **What it's for:** The backend keeps the last 60 s (SNAPSHOT_RETAIN_S)
  of timing updates, track status and predictions in memory
  (`backend/src/snapshots.rs`). `POST /snapshots {"seconds": N}`
  (`backend/src/api/snapshots.rs`) saves the last N seconds as one
  `state_snapshots` row with `trigger_reason = 'capture'`, which keeps
  captures apart from the periodic rows and is what the Sprint 9 data lake
  export will select on. The dashboard's snapshot buttons post to the
  frontend's `/snapshot` (`frontend/src/capture.rs`), which forwards to the
  backend and re-renders the footer saying what was saved. Also touches
  `main.rs`, `app.rs`, `db_writer/mod.rs`, `routes.rs`, `view.rs`,
  `templates/snapshot.rs` and `dashboard.css`; adds `reqwest` (no TLS) to
  the frontend
- **PR:** <(https://github.com/apluskett/Rust-motorsport-dashboard/pull/24)>

## Live board during a safety car (post-beta fix)
- **Source:** Claude (Claude Code), at the team's request
- **What it's for:** When the Monte Carlo run can't happen (no clean lap
  times yet, or every lap so far ran behind a safety car, VSC or red
  flag), the runner used to log the skip and send nothing, so the
  dashboard froze until the first green-flag lap (lap 6 of the São Paulo
  replay). The runner now sends browsers a `board` record instead: the
  live timing board, flag and focus car with no predictions, plus a
  `paused` message saying why (e.g. "Paused under the safety car").
  Board records go to `/ws` only, not the predictions file or the
  database. The frontend bridge renders them like predictions and shows
  the message in the predictions panel. Touches
  `backend/src/simulation/runner.rs`, `frontend/src/bridge.rs`,
  `live_updates.rs`, `view.rs`, `templates/predictions.rs` and
  `templates/layout.rs`
- **PR:** <(https://github.com/apluskett/Rust-motorsport-dashboard/pull/28)>

## Streaming live board between simulation runs (post-beta)
- **Source:** Claude (Claude Code), at the team's request
- **What it's for:** Every dashboard update used to come from a
  simulation run, and the runner waits `SIM_MIN_INTERVAL_MS` (2 s)
  between runs, so the dashboard moved in 2-second jumps. The runner now
  has two loops on the same "race changed" signal: a board loop that
  sends browsers a `board` record within `BOARD_MIN_INTERVAL_MS` (250 ms)
  of new timing data, with the newest simulation's predictions attached
  (or why there are none), and the simulation loop, unchanged in cadence,
  which refreshes those predictions. Predictions from another session are
  never attached. Board records still go to `/ws` only, not the
  predictions file or database. Touches `backend/src/simulation/runner.rs`
- **PR:** <(https://github.com/apluskett/Rust-motorsport-dashboard/pull/29)>

## Full-feed archive downloads (post-beta)
- **Source:** Claude (Claude Code), at the team's request
- **What it's for:** `replay.py archive --all-topics` also downloads
  every other feed the live client subscribes to, including car positions
  on track (`Position.z`) and car telemetry (`CarData.z`), so a
  downloaded race matches a live capture and has the data a moving track
  map needs. Compressed `.z` payloads stay compressed, as in a live
  capture; the pipeline already passes over them. Extra feeds the archive
  lacks are skipped with a warning. The default download is unchanged.
  Touches `ingestion/src/Ingestion/replay.py` and
  `ingestion_tests/test_backend_link.py`
- **PR:** <(https://github.com/apluskett/Rust-motorsport-dashboard/pull/30)>

## Moving track map + retired cars off the map (post-beta)
- **Source:** Claude (Claude Code), at the team's request
- **What it's for:** The track map placed cars from timing gaps, with the
  leader pinned at the start/finish line, so dots never travelled round
  the lap. Ingestion now decodes F1's compressed `Position.z` feed and
  sends a new `car_positions` contract message (newest X/Y of every car,
  single latest-only slot in the link). The backend keeps the latest
  position per car (not persisted, no simulation re-run) and attaches it
  to each live board update, woken by a separate board trigger. The
  frontend rotates/flips each point the way the track outline was built
  and draws cars there. Every position sample is sent with its timestamp;
  the backend keeps the last 4 s per car, and a small page script keeps
  one dot per car and plays the samples back on F1's own timeline a steady
  delay behind live, following the replay's speed, so cars move smoothly
  instead of jumping between updates. The delay is 1 s (`MAP_DELAY_MS`),
  or as much more as the data's lateness needs to never leave a car
  waiting; the clock is steered toward it continuously and the map header
  shows the delay in use. Cars without
  a live position fall back to the old gap-based placement. `timing_update`
  gains an optional `retired` flag (F1 `Retired`/`Stopped`); retired or
  off-track cars are removed from the map and left out of the simulation.
  Touches ingestion `shaping.py`, `pipeline.py`, `backend_link.py`; the
  contract schema, examples and DATA_CONTRACT.md; backend `main.rs`,
  `app.rs`, `race_state/state.rs`, `race_state/live.rs`,
  `simulation/runner.rs`; frontend `bridge.rs`, `track.rs`, `view.rs`,
  `live_updates.rs`, `ws_test.rs`, `templates/{layout,panels,mod}.rs`;
  and `scripts/demo.sh`
- **PR:** <(TBD)>

## Timing tower + our car's sector times (post-beta)
- **Source:** Claude (Claude Code), at the team's request
- **What it's for:** The narrow "Gap to cars" column becomes a timing
  tower: every car in running order with gap to the leader, interval to
  the car ahead (laps down for lapped cars), tyre compound and age, PIT and
  OUT tags, retired cars at the bottom, and our car and its rivals
  highlighted in the map's colours; the ahead/behind gap readout stays on
  top. The "Track stats — sector times" placeholder now shows our car's
  latest S1/S2/S3 and lap beside its personal bests, green for a personal
  best and purple for the session's fastest. The backend keeps each car's
  latest and best sector times and best lap (`race_state/live.rs`) and
  sends them with the board (`simulation/runner.rs`); the frontend builds
  both panels in `bridge.rs` and renders them in `templates/panels.rs`
  (also `view.rs`, `layout.rs`, `live_updates.rs`, `templates/mod.rs`,
  `main.rs`, `dashboard.css`). The offensive/defensive recommendation
  panels are left to their owner (Zack, Sprint 6)
- **PR:** <(TBD)>

## Driver codes in place predictions + sector panel notes (post-beta)
- **Source:** Claude (Claude Code), at the team's request
- **What it's for:** Place predictions showed "Car 1"; each row now shows
  the driver code with the car number beside it ("VER 1"), looked up from
  the live board (the car number alone if the roster has no code). The
  sector-times panel explains its empty S1 and lap cells on the opening
  lap (F1 doesn't time them from a standing start), and while the track is
  neutralised it mutes the latest times and tags them SC / VSC / RED, since
  they aren't race pace. Touches `frontend/src/bridge.rs`, `view.rs`,
  `live_updates.rs`, `templates/predictions.rs`, `templates/panels.rs` and
  `dashboard.css`
- **PR:** <(https://github.com/apluskett/Rust-motorsport-dashboard/pull/32)>

## Timing tower columns: spacing, tyre colours, laps (post-beta)
- **Source:** Claude (Claude Code), at the team's request
- **What it's for:** In the timing tower, the car code column now takes
  the spare width so Gap and Int sit apart on the right with more space
  between them; the tyre shows as the compound's initial in its Pirelli
  colour (red soft, yellow medium, white hard, green inter, blue wet); and
  laps on the current tyres are their own column. Touches
  `frontend/src/view.rs`, `bridge.rs`, `templates/panels.rs` and
  `dashboard.css`
- **PR:** <(https://github.com/apluskett/Rust-motorsport-dashboard/pull/33)>

## Full predicted finishing order in place predictions (post-beta)
- **Source:** Claude (Claude Code), at the team's request
- **What it's for:** With a focus car, place predictions listed only that
  car's few likeliest places (every row "VER"), and without one only the
  likeliest winners, so most of the field never appeared. The panel now
  shows our car's three likeliest places under its own heading, then
  every simulated car in predicted finishing order (by average finishing
  place) with its chance of finishing in exactly that place, our car
  highlighted; retired cars aren't simulated so aren't listed. Touches
  `frontend/src/bridge.rs`, `view.rs`, `live_updates.rs`,
  `templates/predictions.rs`, `templates/layout.rs` and `dashboard.css`
- **PR:** <(https://github.com/apluskett/Rust-motorsport-dashboard/pull/34)>

## backend/src/strategy.rs
- **Source:** Claude, reviewed by Zack
- **What it's for:** Runs the Monte Carlo engine once per candidate strategy
  for the focus driver (stay out, pit now on hard, pit now on medium, leave
  the stop to the engine) and reports what each is worth. Fields match the
  `strategy_options` table columns
- **PR:** <(https://github.com/apluskett/Rust-motorsport-dashboard/pull/35)>

## frontend/src/bridge.rs — recommendation panels
- **Source:** Claude, reviewed by Zack
- **What it's for:** Turns the strategy comparison into the offensive and
  defensive panel text. Offensive is the best option measured against
  leaving the stop to the engine; defensive names the costliest option, so
  the two panels say different things. Confidence is that line's own win
  probability, not a separate model output
- **PR:** <(https://github.com/apluskett/Rust-motorsport-dashboard/pull/35)>

## PR #35 review fixes — strategy candidates, runner wiring, panel ties
- **Source:** Claude, at Alex's request
- **What it's for:** `backend/src/simulation/runner.rs`: board records carry
  the latest strategy comparison (they sent an empty list every 250 ms, so
  the panels kept resetting to "pending"), and the runner passes the focus
  car's stops made into the comparison. `backend/src/strategy.rs`: drops
  "Stay out" and same-compound "Pit now" for a car that still owes its
  two-compound stop, and drops "Stay out" when it would be identical to the
  engine's own plan. `frontend/src/bridge.rs`: ties (< 0.05 places) read as
  "hold" / "about the same" instead of "gains 0.0 places"
- **PR:** <(https://github.com/apluskett/Rust-motorsport-dashboard/pull/35)>

## Track map picked from the session's circuit
- **Source:** Claude, at Alex's request
- **What it's for:** The map was hard-wired to Interlagos. `frontend/src/track.rs`
  `for_event` picks the outline from the session's event name, and a circuit
  with no outline shows no map rather than the wrong one (`view.track` is now
  optional). `frontend/src/bridge.rs` remembers the current circuit so a page
  load draws the right map; the car feed carries `data-circuit` and the page
  script (`layout.rs`) reloads once when the live circuit no longer matches
  the map on screen (at most once every 10 s, so it can't loop). Needed for
  the Las Vegas live test; the Vegas outline itself still has to be built
  with `scripts/build_track_outline.py` and added to `OUTLINES`
- **PR:** TBD

## ingestion/src/Ingestion/fastf1_client.py — live Position.z fix
- **Source:** Claude, at Alex's request
- **What it's for:** The live client decompressed every `.z` frame for a
  debug log and then returned, so `Position.z` never reached the pipeline
  and the track map never moved in a live session (replays worked because
  `replay.py` feeds the pipeline directly). `Position.z` now goes to the
  pipeline, which decodes it; other `.z` topics are still only counted.
  Test: `ingestion_tests/test_process_message.py`
- **PR:** TBD

## frontend/src/bridge.rs — map hides cars in the pits; gap spacing races only
- **Source:** Claude, at Alex's request
- **What it's for:** Found in the Las Vegas FP1 live test. F1 reports cars in
  the pit lane and garage as "on track", so the map drew every garaged car in a
  pile at the pit building; cars the tower marks PIT (`in_pit`) are now left
  off the map. The fallback that places cars by gap to the leader (for
  recordings without positions) now runs in races only: in practice and
  qualifying the gap is to the fastest lap, which put P1 on the start line
- **PR:** TBD
