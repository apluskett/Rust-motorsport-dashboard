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

## backend/src/race_state/plausibility.rs
- **Source:** Claude, reviewed by Zack
- **What it's for:** Cross-message checks the stateless validator cannot
  make: a lap count that falls, an update older than the stored one, a
  frozen or duplicated stream, and a jump through the field with neither a
  pit stop nor a new lap to explain it. Also a whole-field check for cars
  sharing a place, run at simulation time rather than at ingest
- **PR:** <(https://github.com/apluskett/Rust-motorsport-dashboard/pull/37)>; the writeup goes in the PR description

## docker/frontend.Dockerfile and Project-Manual/CONTAINER_COMPARISON.md
- **Source:** Claude, reviewed by Zack
- **What it's for:** Containerises the frontend, which had never been built
  as an image, so the four-container claim is something that actually runs.
  The comparison document sets the container count against a conventional
  redundancy-heavy build and argues which reasons to replicate this design
  removes and which three it does not
- **PR:** <(https://github.com/apluskett/Rust-motorsport-dashboard/pull/40)>; the writeup goes in the PR description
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
- **PR:** #38

## ingestion/src/Ingestion/fastf1_client.py — live Position.z fix
- **Source:** Claude, at Alex's request
- **What it's for:** The live client decompressed every `.z` frame for a
  debug log and then returned, so `Position.z` never reached the pipeline
  and the track map never moved in a live session (replays worked because
  `replay.py` feeds the pipeline directly). `Position.z` now goes to the
  pipeline, which decodes it; other `.z` topics are still only counted.
  Test: `ingestion_tests/test_process_message.py`
- **PR:** #38

## frontend/src/bridge.rs — map hides cars in the pits; gap spacing races only
- **Source:** Claude, at Alex's request
- **What it's for:** Found in the Las Vegas FP1 live test. F1 reports cars in
  the pit lane and garage as "on track", so the map drew every garaged car in a
  pile at the pit building; cars the tower marks PIT (`in_pit`) are now left
  off the map. The fallback that places cars by gap to the leader (for
  recordings without positions) now runs in races only: in practice and
  qualifying the gap is to the fastest lap, which put P1 on the start line
- **PR:** #38

## backend/src/main.rs, build.rs, docker/ — sqlx migrations at startup
- **Source:** Claude (Claude Code), at Alex's request (TODO 0.1.0)
- **What it's for:** The backend runs `sqlx::migrate!("../migrations")` before
  serving, so a new `000N_*.sql` reaches a database that keeps its data; the
  `db` container no longer mounts `migrations/`. `build.rs` makes cargo rebuild
  when a migration changes. Rules for writing migrations are in CONVENTIONS.md.
  A database built the old way needs one wipe (no `_sqlx_migrations` table)
- **PR:** #38

## backend/src/simulation/tyre_fit.rs, monte_carlo.rs (TyreParams), grid.rs, runner.rs, race_state/live.rs (lap history)
- **Source:** Claude (Claude Code), at Alex's request; the team approved
  agent-written code in `simulation/` and `race_state/` for this
- **What it's for:** Tyre wear, compound pace gaps, fuel effect, dirty-air
  penalty and per-driver wear fitted to the race before every simulation run:
  one ridge regression (Bayesian posterior mean with the old constants as
  priors) over every clean lap. Tyre life is a detected wear cliff, else a
  Kaplan-Meier median of this race's stint lengths. The overtake margin is
  the threshold that best explains which close laps became passes (probit
  likelihood under the engine's lap noise). `TYRE_FIT=off` restores the fixed
  priors. Kaplan-Meier and ridge regression are textbook methods; the normal
  CDF uses Abramowitz & Stegun 7.1.26
- **PR:** #38

## backend/src/simulation/backtest.rs, ingestion replay.py export
- **Source:** Claude (Claude Code), at Alex's request
- **What it's for:** `replay.py export` shapes a capture into contract messages
  with no backend; the backtest plays whole races through `LiveRace` and the
  runner and scores predictions (position log loss, place error, winner log
  loss, pit-lap error) against the result. On 2025 São Paulo, 2026 Mexico City
  and 2026 Las Vegas: log loss 2.569 -> 2.466, place error 2.42 -> 2.34,
  winner log loss 1.78 -> 1.27, pit-lap error 6.5 -> 6.5 laps
- **PR:** #38

## Session status: contracts/, shaping.py, pipeline.py, backend race_state/state.rs, live.rs, runner.rs, frontend
- **Source:** Claude (Claude Code), at Alex's request (TODO, Las Vegas follow-ups);
  F1 SessionStatus values checked against captures/2026-11-01.jsonl and
  2026-11-22.jsonl
- **What it's for:** `session_start.status`; the backend holds predictions,
  strategy, tyre wear and gaps until lights out and freezes them under a red
  flag (Aborted or TrackStatus 5). Ingestion trusts `SessionData.StatusSeries`
  over `SessionInfo`, which F1 sent with a stale "Started" an hour early
- **PR:** #38

## Settings menu and historic mode: frontend header.rs, layout.rs, historic.rs, bridge.rs, routes.rs, dashboard.css; backend replays.rs, api/replays.rs, race_state/feed.rs; ingestion shape_server.py
- **Source:** Claude (Claude Code), at Alex's request (TODO 1)
- **What it's for:** A gear menu with a system/dark/light theme and a
  live/historic switch. Historic mode replays a viewer's own file (a raw
  capture, shaped by ingestion's `/shape`, or contract messages) through a
  private `Feed`/`LiveRace` and the same engine, for that viewer only, with
  nothing written to the database; an orange banner marks it not live
- **PR:** #38

## backend/src/datalake.rs, api/snapshots.rs, migrations/0002 — snapshot data lake
- **Source:** Claude (Claude Code), at Alex's request (Sprint 9)
- **What it's for:** Captures are immutable files partitioned by
  season/event/session in their own volume (temp file, fsync, rename; never
  overwritten), indexed in `captures` afterwards, so a capture survives a
  database outage and exports never read the race database
- **PR:** #38

## testing/ and backend/src/simulation/adversarial.rs — fault-injection harness
- **Source:** Claude (Claude Code), at Alex's request (Sprint 7)
- **What it's for:** 11 adversarial data scenarios run against a backend
  (CRASH/INSANE/STALLED/ACCEPTED/HANDLED verdicts), and 16 malformed ONNX models
  run through the real loader and engine. Found the ONNX environment bug below
- **PR:** #38

## backend/src/simulation/machine_learning_handler.rs — one ONNX environment
- **Source:** Claude (Claude Code); behaviour checked in ort 2.0.0-rc.15's
  `environment.rs` (`CURRENT_ENV` is a `OnceLock`)
- **What it's for:** ONNX Runtime allows one environment per process, ever;
  the loader built one per call, so every load after the first failed. It is
  now built once in a `LazyLock`
- **PR:** #38

## backend/src/integration_tests.rs, frontend routes.rs tests — Sprint 8
- **Source:** Claude (Claude Code), at Alex's request; `#[sqlx::test]` from
  the sqlx docs
- **What it's for:** The real app on a local port against a fresh Postgres per
  test: ingest/ack/persist, every nack, browser predictions, snapshots and the
  lake, historic replays writing nothing, migrations idempotent; the frontend
  against a stub backend
- **PR:** #38

## ingestion backend_link.py, replay.py — lossless --speed 0 replays
- **Source:** Claude (Claude Code), found in the Sprint 9 bug bash
- **What it's for:** A session change waits for the old session's queued
  updates; replays wait for the connection and apply backpressure instead of
  letting the link's queue drop the oldest
- **PR:** #38

## Top bar: driver menu, weather, flag colours; per-viewer focus — frontend bridge.rs, header.rs, layout.rs, dashboard.css; backend app.rs (Watched), api/ws.rs, runner.rs; contracts race_control + weather; ingestion shaping.py, pipeline.py, backend_link.py
- **Source:** Claude (Claude Code), at Alex's request. Flag and weather
  fields checked against F1's RaceControlMessages and WeatherData in the
  2025-2026 captures
- **What it's for:** Each viewer picks their own car in the top-left menu;
  the bridge renders every update around it and tells the backend which cars
  are watched, so strategy is compared for them too (up to 4). The top bar
  takes the colour of the flag that car is seeing (red, black, safety car,
  VSC, black-and-orange, black-and-white, blue, yellow, chequered), and
  shows air/track temperature and the rest of the weather. Lap moved beside
  the circuit name; corner numbers and the tyre stat removed
- **PR:** #38

## Top bar: the settings gear stays put — frontend dashboard.css
- **Source:** Claude (Claude Code), at Alex's request
- **What it's for:** The gear is pinned to the bar's last grid column, and a
  green flag keeps its (empty) cell instead of `display: none`. Before, the
  flag leaving the grid pulled the gear one column left, so in a replay,
  where flags come and go, the gear jumped about
- **PR:** #38

## Track maps for any circuit — frontend track_builder.rs, track.rs (from_points), bridge.rs
- **Source:** Claude (Claude Code), at Alex's request. Principal-axis
  rotation is the textbook 2×2 covariance angle, ½·atan2(2σxy, σxx − σyy)
- **What it's for:** A circuit with no committed outline gets one learned from
  the session's own position feed: a car's trail from one line crossing (its
  lap count ticks over) to the next, while it stays on track and out of the
  pits, with no hole over 2 s, closing into a 2–8 km loop. A fast replay with
  holes uses the least gappy of its first 3 rough laps. Turned so the long
  side runs across the panel; cars use the same rotation, so they run along
  it. Checked against the committed Interlagos outline using the recorded
  2025 São Paulo records: mean 4.4 m, worst 19 m from FastF1's line. Learned
  maps last for the life of the frontend process, one per event name
- **PR:** #38

## Track maps from F1's archive — contracts (track_outline), ingestion track_outline.py, pipeline.py, backend_link.py, replay.py, shape_server.py; backend race_state (state.rs, validation.rs, live.rs, feed.rs), main.rs, api/ws.rs, replays.rs; frontend track_builder.rs (register), bridge.rs
- **Source:** Claude (Claude Code), at Alex's request; the team approved
  agent-written code in `race_state/`. Data from F1's own live-timing archive
  (`livetiming.formula1.com/static/`, signed in with FastF1's F1 account
  support, as `replay.py archive` already does)
- **What it's for:** On each event's first `session_start`, ingestion looks
  the circuit up (F1's `Meeting.Circuit.Key`) in the archive: this meeting's
  qualifying first, then the other sessions, then the same circuit a year
  earlier. It takes the fastest lap that ran line to line on track, out of
  the pits and with no hole in the samples, and sends it as a new contract
  message, `track_outline` (raw F1 coordinates). The backend validates it,
  keeps it for the event and sends it to every dashboard, first thing on
  connect. The frontend draws it at once, even for a recording with no car
  positions (cars then placed by gap). Outlines are cached on disk, so each
  circuit is downloaded once. Background lookups never prompt for a sign-in;
  `TRACK_OUTLINES=off` turns it off. Checked on the 2026 Singapore race file:
  a 348-point, 4.8 km lap from qualifying (car 3, 91.1 s), accepted by the
  schema and the backend
- **PR:** #38

## Cars move on a timing-only map — backend race_state/live.rs (lap_started_ms), simulation/runner.rs (clock_ms); frontend bridge.rs (cars_on_track)
- **Source:** Claude (Claude Code), at Alex's request; the team approved
  agent-written code in `race_state/` and `simulation/`
- **What it's for:** With no position feed (archive downloads made without
  `Position.z`), cars were placed by gap behind a leader fixed on the line,
  so the map never moved. Each car's line crossing is now timed from the
  update that raised its lap count, records carry the race's own clock, and
  a car is drawn (clock − crossing) / last lap time of the way round,
  waiting just short of the line until timing says it crossed. A crossing
  we didn't see (joined mid-lap) falls back to the gap behind the leader.
  Checked on the 2026 Singapore race file: all 22 cars timed from lap 2
- **PR:** #38

## Chequered flag clears for the next qualifying part — backend race_state/live.rs (chequered)
- **Source:** Claude (Claude Code), at Alex's request; the team approved
  agent-written code in `race_state/`
- **What it's for:** Qualifying is one session with three parts, and each
  ends in a chequered flag. `chequered()` was true once any track chequered
  had been shown, so after Q1 the dashboard treated Q2 and Q3 as finished.
  It now looks at race control's latest track-wide chequered or green flag
  (by race clock), and the "GREEN LIGHT - PIT EXIT OPEN" at the start of the
  next part takes the chequered in. Races are unchanged: nothing green comes
  after their chequered flag. Covered by a unit test; not yet checked
  against a real qualifying feed
- **PR:** #38

## Fallback for nonsense model lap times — backend simulation/monte_carlo.rs (guarded_lap_time_s), simulation/adversarial.rs
- **Source:** Claude (Claude Code), at Alex's request; the team approved
  agent-written code in `simulation/` and the fallback work
- **What it's for:** The fault-injection harness found that a broken ONNX
  model's lap times (NaN, infinite, zero, negative, 10^30 ms) went straight
  into the Monte Carlo engine. Each lap a model predicts is now checked
  against the built-in tyre model's lap for the same car: if it isn't a
  finite number, or is under half or over double that, the engine uses the
  tyre model's lap instead. Covered by unit tests, and all five garbage
  models in `testing/` now run sane races. The live backend races on the
  tyre model today, so this protects the ONNX path for when it's wired in
- **PR:** #38

## Position-jump check skips updates with no lap number — backend race_state/plausibility.rs (same_lap)
- **Source:** Claude (Claude Code), at Alex's request; the team approved
  agent-written code in `race_state/`. Found in the #37 review
- **What it's for:** #37's check rejects a jump of more than 6 places on the
  same lap. "Same lap" was `previous.lap_number == update.lap_number`, which
  is also true when both are missing, as they are for every car before its
  first line crossing. Updates at the start of a race were then nacked as
  `implausible` (car 55 in the 2026 Las Vegas replay). The jump is now
  judged only when both lap numbers are known and equal. Covered by two unit
  tests
- **PR:** #38

## Position-jump check only where a jump is odd — backend race_state/plausibility.rs (check), live.rs (order_settled, pit_lane_ms), main.rs
- **Source:** Claude (Claude Code), at Alex's request; the team approved
  agent-written code in `race_state/`. Exemptions chosen by Alex
- **What it's for:** #37's check nacked real data. In the 2026 Qatar race
  (lap 11, VSC) the seven cars ahead of Leclerc pitted and F1 moved him P8
  to P1 in one update; the check rejected him for 85 s, which would also
  have stopped predictions (two cars claiming one place). In qualifying,
  where places follow lap times, it rejected 52 updates in São Paulo and 21
  in Singapore. The jump is now judged only in a race, from the third lap
  on, with no safety car, VSC or red flag and no car in the pit lane in the
  last 2 minutes, and not for a retired car. Replayed over 8 sessions (5
  races, 2 qualifying, 1 practice): no jumps rejected. Known gap: a spin
  under green is still rejected until the car next crosses the line
- **PR:** #38

## Snapshots stamped on F1's clock — ingestion pipeline.py (_snapshot_time)
- **Source:** Claude (Claude Code), at Alex's request. Found replaying the
  2026 Qatar race capture through #37's plausibility check
- **What it's for:** The Subscribe snapshot carries no times, so its timing
  updates, track status and weather were stamped with the wall clock, which
  runs about 2 s ahead of F1's own timestamps. After a reconnect (Qatar,
  16:40) each car's next updates then looked older than the snapshot's and
  were nacked as `implausible`; an export of a capture was worse, stamped
  with the time of the export. Snapshots now take the later of their
  Heartbeat time and the newest frame time seen. On the Qatar export:
  11,454 such nacks before, none after. Covered by two tests
- **PR:** #38

## ingestion/src/Ingestion/send_faults.py and Project-Manual/DEMO_SCRIPT.md
- **Source:** Claude, reviewed and rehearsed by Zack
- **What it's for:** The fault-injection demo. Sends five bad messages of
  different kinds down one ingest socket and reports what came back, so the
  demo shows the validation layers working rather than describing them. The
  demo script is the runbook: prerequisites, run order, what to say, timings
  and what to do when something breaks
- **PR:** <(https://github.com/apluskett/Rust-motorsport-dashboard/compare/sprint9/demo?expand=1)>
