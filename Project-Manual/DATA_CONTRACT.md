# DATA_CONTRACT.md

The wire format between the Python ingestion service and the Rust
backend. This is the one document both sides are written against — if
Python changes what it sends or Rust changes what it accepts, it
changes here first, in a PR both owners review.

Machine-readable schema: `contracts/race_update.schema.json`.
Example messages: `contracts/examples/`.

---

## Transport

**WebSocket, JSON text frames.** Python is the client, Rust is the
server. This matches the "TCP WebSocket, JSON" label on the System
Architecture diagram.

```
ingestion (client)  ──ws://backend:3000/ingest──>  backend (server)
```

**[decision] Why WebSocket and not HTTP POST per update.** Timing data
arrives as a push from the source, not on request. With POST-per-update
we would pay a TCP and HTTP handshake per sector time, and we would
have no way to tell a quiet race from a dead connection. A long-lived
socket gives us both, and the reliability work in Epoch 3 depends on
being able to detect a dropped connection — which a stateless POST
endpoint cannot do by definition.

**[decision] Why not gRPC.** It would give us a generated, type-checked
contract for free, which is real. It also adds protobuf toolchain and
codegen to both services in a 9-week project where nobody has written
Rust before, and the frontend already speaks JSON over WebSocket to the
backend. One wire format across the whole system is worth more here
than compile-time codegen on one hop.

**Direction is one-way.** Python sends, Rust acknowledges. Rust never
pushes race data back down this socket. Predictions go out over the
separate frontend socket.

---

## Envelope

Every message is a JSON object with a `type` discriminator:

```json
{
  "v": 1,
  "type": "timing_update",
  "seq": 1482,
  "sent_at": "2026-10-17T14:22:31.442Z",
  "payload": { }
}
```

| Field | Type | Notes |
|---|---|---|
| `v` | integer | Contract version. Currently `1`. Rust rejects anything it doesn't know. |
| `type` | string | `session_start`, `timing_update`, `track_status`, `car_positions`, `race_control`, `weather`, `track_outline`, or `heartbeat`. |
| `seq` | integer | Monotonic, starts at 1 on each new connection. |
| `sent_at` | string | RFC 3339 UTC, millisecond precision. When Python sent it. |
| `payload` | object | Shape determined by `type`. |

**[decision] Why a tagged envelope rather than bare payloads.** A
`type` tag maps directly onto a Rust enum with
`#[serde(tag = "type", content = "payload")]`, which means adding a
message type later becomes a compile error at every match site instead
of a silently ignored message. The alternative — a flat object with
optional fields — compiles fine and fails at runtime.

**[decision] Why `seq` exists.** It is how the backend detects that it
missed messages. If `seq` jumps from 1482 to 1485, two updates were
lost and that fact gets written to `ingest_events`. Without it, a gap
in the data is indistinguishable from a quiet period on track, and the
"no dropped or malformed telemetry" item on the evaluation checklist
has nothing behind it. `seq` resets on reconnect because it is
per-connection, not per-session — the reconnect itself is the event
worth logging.

---

## Message types

### `session_start`

Sent once, immediately after the socket opens, before any
`timing_update`. Tells the backend which session the following data
belongs to.

```json
{
  "v": 1,
  "type": "session_start",
  "seq": 1,
  "sent_at": "2026-10-17T14:00:00.000Z",
  "payload": {
    "season": 2026,
    "event_name": "Bahrain Grand Prix",
    "session_type": "R",
    "circuit": "Bahrain International Circuit",
    "started_at": "2026-10-17T14:00:00.000Z",
    "total_laps": 57,
    "source": "fastf1",
    "drivers": [
      {
        "driver_number": 44,
        "code": "HAM",
        "full_name": "Lewis Hamilton",
        "team": "Ferrari"
      }
    ]
  }
}
```

`session_type` is one of `FP1`, `FP2`, `FP3`, `Q`, `SQ`, `R`.

`total_laps` (integer or null, optional) is the scheduled race distance
from F1's `LapCount` feed. The simulator needs it to know how many laps
are left. It is null until `LapCount` arrives, and for sessions without a
lap count. Ingestion sends `session_start` again when it changes (e.g. a
shortened race), and on every reconnect; the backend treats a repeat of
the same session as an update, not a new session. Added after v1 shipped;
as an optional field it does not bump `v` (see Versioning).

`status` (string or null, optional) is F1's `SessionStatus`, lowercased:
`inactive` (before the start), `started` (lights out, and again after a
red-flag restart), `aborted` (red flag: the session is suspended),
`finished`, `finalised`, `ends`. Ingestion reads the newest entry of
`SessionData.StatusSeries` from this session, falling back to
`SessionInfo.SessionStatus` (archive downloads have only the latter), and
sends `session_start` again whenever it changes. Null when unknown. The
backend holds back start-dependent numbers (predictions, strategy, tyre
wear, gaps) until `started`, and freezes them while `aborted`. Added
after v1 shipped; optional, so it does not bump `v`.

The driver roster arrives here rather than being inferred from timing
updates, because `timing_records.driver_id` is a foreign key — the
`drivers` rows have to exist before the first timing row can be
written.

**A `timing_update` received before a `session_start` is a protocol
error.** The backend rejects it and logs to `ingest_events`; it does
not guess a session.

### `timing_update`

The high-volume message. One per timing observation for one driver.

```json
{
  "v": 1,
  "type": "timing_update",
  "seq": 1482,
  "sent_at": "2026-10-17T14:22:31.442Z",
  "payload": {
    "driver_number": 44,
    "recorded_at": "2026-10-17T14:22:31.201Z",
    "lap_number": 32,
    "position": 4,
    "sector": 2,
    "sector_time_ms": 28431,
    "lap_time_ms": null,
    "gap_to_leader_ms": 11204,
    "compound": "MEDIUM",
    "tyre_age_laps": 14,
    "pit_in": false,
    "pit_out": false
  }
}
```

| Field | Type | Required | Maps to |
|---|---|---|---|
| `driver_number` | integer | yes | resolved to `timing_records.driver_id` |
| `recorded_at` | string | yes | `timing_records.recorded_at` |
| `lap_number` | integer \| null | yes | `lap_number` |
| `position` | integer \| null | yes | `position` |
| `sector` | integer \| null | yes | `sector` |
| `sector_time_ms` | integer \| null | yes | `sector_time_ms` |
| `lap_time_ms` | integer \| null | yes | `lap_time_ms` |
| `gap_to_leader_ms` | integer \| null | yes | `gap_to_leader_ms` |
| `compound` | string \| null | yes | `compound` |
| `tyre_age_laps` | integer \| null | yes | `tyre_age_laps` |
| `pit_in` | boolean | yes | `pit_in` |
| `pit_out` | boolean | yes | `pit_out` |
| `retired` | boolean | no | live race state only (not stored) |

`retired` was added after v1, so it is optional and absent means `false`.
It is `true` once F1's `TimingData` marks the car `Retired` or `Stopped`:
the car is out of the race even though it keeps a classified position.
The backend leaves a retired car out of the simulation and off the map.

**[decision] Durations are integer milliseconds, never floats.** FastF1
hands back `timedelta` objects, and the obvious move is to emit seconds
as a float. Two reasons not to. First, the database columns are
`INTEGER` — a float would be converted somewhere, and "somewhere" is
where rounding bugs live. Second, floats make equality and comparison
unreliable in exactly the code that decides whether one strategy beats
another by a tenth. Integer milliseconds are exact, and a millisecond
is finer than the timing resolution we actually get.

**[decision] Nullable fields are present-and-null, never omitted.** A
sector update has no lap time yet; that field is `null`, not missing.
This maps to `Option<T>` in Rust and means `serde` rejects a message
that forgot a field instead of silently filling in `None`. A missing
field is a bug in the sender; a `null` is a real absence. The contract
can tell them apart only if we are strict about it.

**[decision] `driver_number`, not an internal id.** Python has no
knowledge of our database. It sends the number on the car; the backend
resolves it against the `drivers` rows it created from
`session_start`. An unknown `driver_number` is a protocol error, not a
reason to create a driver row on the fly.

### `track_status`

The whole-track flag state, sent each time it changes. Added after v1
shipped; as a new `type` it does not bump `v` (see Versioning).

```json
{
  "v": 1,
  "type": "track_status",
  "seq": 1490,
  "sent_at": "2025-11-09T17:04:58.214Z",
  "payload": {
    "recorded_at": "2025-11-09T17:04:58.190Z",
    "status": "safety_car"
  }
}
```

| Field | Type | Required | Notes |
|---|---|---|---|
| `recorded_at` | string | yes | When the status changed (F1's timestamp). |
| `status` | string | yes | `green`, `yellow`, `safety_car`, `red`, `vsc`, `vsc_ending`. |

`status` comes from F1's `TrackStatus` topic, code by code: 1 `green`,
2 `yellow`, 4 `safety_car`, 5 `red`, 6 `vsc`, 7 `vsc_ending`. F1 has no
code 3. A status lasts until the next `track_status`.

`yellow` here is a yellow somewhere on the track (F1's code 2). It does
not slow the whole field, so the simulator treats it like `green`;
`safety_car`, `vsc`, `vsc_ending` and `red` mean the field is
neutralised and lap times are not race pace.

Ingestion sends the session's whole `track_status` history again after
`session_start` on every new connection. The backend treats a status it
already has (same `recorded_at` and `status`) as a repeat, not a new
change. That way a backend restart or a dropped socket never loses a
safety-car period, and the history arrives in time order.

**[decision] Why `TrackStatus` and not `RaceControlMessages`.** Race
control carries the same safety-car calls with a lap number attached,
but it also carries sector yellows, penalties and track limits, as free
text. `TrackStatus` is one code for the whole track, sent only on a
change, which is exactly the question the simulator asks: was the field
racing during this lap? Race control can feed a message ticker on the
dashboard later without changing this message.

### `car_positions`

Where every car is on track, a few times a second. Added after v1; as a
new `type` it does not bump `v`.

```json
{
  "v": 1,
  "type": "car_positions",
  "seq": 1491,
  "sent_at": "2025-11-09T17:20:01.402Z",
  "payload": {
    "samples": [
      {
        "recorded_at": "2025-11-09T17:20:00.900Z",
        "cars": [{ "driver_number": 1, "x": -4380, "y": 1795, "on_track": true }]
      },
      {
        "recorded_at": "2025-11-09T17:20:01.150Z",
        "cars": [
          { "driver_number": 1, "x": -4512, "y": 1873, "on_track": true },
          { "driver_number": 5, "x": 2093, "y": -655, "on_track": false }
        ]
      }
    ]
  }
}
```

| Field | Type | Required | Notes |
|---|---|---|---|
| `samples` | array | yes | At least one, oldest first. |
| `samples[].recorded_at` | string | yes | F1's timestamp for the sample. |
| `samples[].cars` | array | yes | At least one car. |
| `cars[].driver_number` | integer | yes | 0–199. Cars not in the session's roster are skipped. |
| `cars[].x`, `cars[].y` | integer | yes | F1's own coordinates, decimetres, unrotated. |
| `cars[].on_track` | boolean | yes | F1's `Status` is `OnTrack` (`OffTrack` = e.g. in the garage). |

Comes from F1's compressed `Position.z` topic. One frame batches several
samples a fraction of a second apart; all of them are sent, each with its
timestamp, so the dashboard can play cars back on F1's real timeline
(about a second behind live) instead of jumping from frame to frame.
Samples wait in a short buffer in the link (newest 40 kept if the backend
falls behind) and never crowd out timing data.

The backend keeps each car's latest position plus the last few seconds of
samples for that playback. Positions are not
written to the database or snapshots, and they do not count as a change to
the race (no new simulation run); they only move the cars on the
dashboard's map. The track outline (`frontend/static/tracks/`) is built in
the same coordinate system, so the frontend rotates and flips each point
the same way the outline was and the car lands on the track.

### `race_control`

A flag from F1's race control. Added after v1 shipped; as a new `type`
it does not bump `v`.

```json
{
  "v": 1,
  "type": "race_control",
  "seq": 2210,
  "sent_at": "2025-11-09T17:50:24.512Z",
  "payload": {
    "recorded_at": "2025-11-09T17:50:24.000Z",
    "flag": "blue",
    "scope": "driver",
    "sector": null,
    "driver_number": 44,
    "lap": 35,
    "message": "WAVED BLUE FLAG FOR CAR 44 (HAM) TIMED AT 14:50:23"
  }
}
```

| Field | Type | Required | Notes |
|---|---|---|---|
| `recorded_at` | string | yes | F1's time for the message. |
| `flag` | string | yes | `green`, `yellow`, `double_yellow`, `clear`, `red`, `chequered`, `blue`, `black_and_white`, `black`, `black_and_orange`. |
| `scope` | string | yes | `track`, `sector` (a marshal sector) or `driver` (one car). |
| `sector` | integer or null | yes | The marshal sector, for `scope: sector`. |
| `driver_number` | integer or null | yes | The car, for `scope: driver`. |
| `lap` | integer or null | yes | The leader's lap, when F1 gives one. |
| `message` | string | yes | Race control's own text, for the dashboard. |

Only F1's `RaceControlMessages` with `Category: Flag` are sent; penalties,
track limits and the like are not (yet). The dashboard colours the top
bar with the flag shown to the viewer's car: driver flags (`blue`,
`black_and_white`, ...) are for that car only, and `chequered` ends the
session. Sector yellows name a marshal sector, not a car, so they are
not attributed to a driver; the whole-track `yellow` comes from
`track_status`.

Like `track_status`, ingestion resends the session's whole race-control
history after `session_start` on every new connection, and the backend
treats a message it already has (same `recorded_at` and `message`) as a
repeat.

### `weather`

The latest weather reading at the track, from F1's `WeatherData` (about
once a minute). Added after v1 shipped; as a new `type` it does not bump
`v`.

```json
{
  "v": 1,
  "type": "weather",
  "seq": 2211,
  "sent_at": "2026-11-22T04:41:07.512Z",
  "payload": {
    "recorded_at": "2026-11-22T04:41:07.000Z",
    "air_temp_c": 11.6,
    "track_temp_c": 13.1,
    "humidity_pct": 37.9,
    "pressure_hpa": 945.0,
    "rainfall": false,
    "wind_speed_ms": 1.4,
    "wind_direction_deg": 204
  }
}
```

Every reading is a number (or `rainfall` a boolean), or `null` when F1
didn't send it or sent something unreadable. Ingestion sends `weather`
when the reading changes, and again after `session_start` on every new
connection. Each replaces the last; there is no history.

### `track_outline`

The circuit's shape, for the dashboard's track map: one clean lap of one
car, from an earlier session at the same circuit in F1's archive
(`ingestion/src/Ingestion/track_outline.py`). Added after v1 shipped; as a
new `type` it does not bump `v`.

```json
{
  "v": 1,
  "type": "track_outline",
  "seq": 4,
  "sent_at": "2026-10-11T11:07:38.120Z",
  "payload": {
    "season": 2026,
    "event_name": "Singapore Grand Prix",
    "circuit": "Singapore",
    "circuit_key": 61,
    "source": "F1 archive: 2026 Singapore Grand Prix Qualifying, car 3, 91.1 s lap",
    "lap_ms": 91100,
    "points": [[-1580, 1203], [-1012, 2288], "... 20 to 20000 points"]
  }
}
```

| Field | Type | Notes |
|---|---|---|
| `season`, `event_name` | integer, string | The session's, as in `session_start`: the dashboard matches the outline to the race by these. |
| `circuit` | string or null | F1's short circuit name. |
| `circuit_key` | integer or null | F1's own circuit id (`SessionInfo.Meeting.Circuit.Key`). |
| `source` | string | Where the lap came from, shown nowhere but kept for citing. |
| `lap_ms` | integer or null, optional | How long that lap took. Paces cars with no position feed before they have a lap time of their own. |
| `points` | array of `[x, y]` integers | F1's own position coordinates (decimetres), the same as `car_positions`, starting at the start/finish line in the direction of travel. |

Ingestion sends it once per event, after `session_start`, and again after
every later `session_start` (a new session or a new connection). With no
F1 account, no network, or no earlier session in the archive, it isn't
sent; the dashboard then learns the map from `car_positions` instead.

**[decision] Raw coordinates, not a drawing.** The points are the feed's
own coordinates, unrotated, so a car's `car_positions` sample is on the
outline with no alignment step. Turning the map to fit the panel is the
frontend's business.

### `heartbeat`

Sent every 5 seconds when no `timing_update` has gone out in that
window. Empty payload.

```json
{ "v": 1, "type": "heartbeat", "seq": 1483, "sent_at": "2026-10-17T14:22:36.000Z", "payload": {} }
```

**[decision] Why a heartbeat at all.** WebSocket connections die
quietly — a dropped network, a sleeping laptop, a proxy timing out an
idle socket. Without a heartbeat, a dead connection and a safety-car
period with no sector times look identical to the backend, and the
dashboard would keep showing stale predictions as though they were
current. The heartbeat is what makes "connection is alive" a fact the
backend can assert rather than assume, and it is what `#status` on the
frontend ultimately reflects.

---

## Acknowledgement

The backend replies to each message:

```json
{ "v": 1, "type": "ack", "seq": 1482 }
```

or, on rejection:

```json
{ "v": 1, "type": "nack", "seq": 1482, "reason": "unknown_driver_number" }
```

`reason` is one of: `unsupported_version`, `malformed`,
`unknown_message_type`, `session_not_started`, `unknown_driver_number`,
`failed_validation`, `implausible`, `database_error`.

`failed_validation` and `implausible` answer different questions.
`failed_validation` means the message is not well formed on its own: a
position of 0, a negative lap time. `implausible` means it is well formed
but could not have happened given what the backend already knows about
that car: a lap count that fell, an update older than the stored one, or
a jump through the field with neither a pit stop nor a new lap to explain
it. The first needs only the message; the second needs history.

An update that repeats the stored sample exactly, at the same
`recorded_at`, is **acked, not nacked**, and then dropped. A replay and a
reconnect resending its buffer both look like that on the wire, and a
sender should not be punished for delivering carefully.

A nack for a message whose envelope could not be parsed carries
`seq: 0`, since no sequence number is recoverable from it. Valid
sequences start at 1, so `0` is unambiguous.

**A `nack` does not close the socket.** The backend logs the rejection
to `ingest_events` and carries on with the next message. One bad
record must not take down ingestion — that is the "graceful fallback on
bad data, no crashes" Core requirement stated at the protocol level.

---

## Who validates what

`CONVENTIONS.md` says validation lives in `race_state`, and
`ARCHITECTURE.md` says ingestion does first-pass validation. Those are
not in conflict, but the boundary has to be written down or two people
will implement the same check twice and disagree about which one is
authoritative.

**Python (`ingestion/src/Ingestion/sanitize.py`) owns shape.** Is this
field present, is it the right type, does the enum value exist, is the
timestamp parseable, does the `timedelta` convert to a non-negative
integer. Anything Python cannot turn into a well-formed message is
dropped at the source and logged there — it never reaches the wire.

**Rust (`backend/src/race_state/validation.rs`) owns plausibility.** Is
this position already held by another car, is this lap time physically
possible for this circuit, did this driver's lap number go backwards,
are two cars tied for a position. These need race state to answer, and
Python does not have race state.

The line: **if answering the question requires knowing anything about
other drivers or earlier messages, it is Rust's job.** If it can be
answered by looking at the single message in isolation, it is Python's.

The database `CHECK` constraints are a third layer and a backstop, not
a replacement for either — they catch the case where something writes
on a path we did not anticipate.

---

## Versioning

`v` is incremented for any change that would break an existing reader:
removing a field, changing a type, changing the meaning of a value.
Adding a new optional field or a new `type` does not bump it.

On an unknown `v`, the backend `nack`s with `unsupported_version` and
closes the socket. Failing loudly on a version mismatch is better than
a backend that silently misreads a field it thinks it understands.

---

## Open questions

**[resolved]** Ports: the backend binds `0.0.0.0:3000` (ingestion
connects to `/ingest`, the frontend to `/ws`) and the dashboard
frontend binds `0.0.0.0:3369`, matching `docker/docker-compose.yml`.

**[open question]** `backend/Cargo.toml` has no `serde` or
`serde_json`. Both are needed to implement this contract.

**[open question]** `ARCHITECTURE.md` places the API/WebSocket server
in `backend/src/api/`, which does not exist yet. Does the `/ingest`
endpoint live there, or in `race_state/handler.rs` as the current
scaffold implies? This decides who owns the file.

**[open question]** Replay and backlog on reconnect are Stretch, not
Core. `seq` is specified now so that the backlog work has something to
build on, but nothing in this version of the contract requires the
backend to request missed messages.
