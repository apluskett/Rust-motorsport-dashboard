"""Shape F1 live-timing frames into the transport contract.

F1 does not send whole records. Each frame is a partial update that has to be
merged into what came before, e.g. a TimingData frame may carry nothing but
``{"Lines": {"44": {"Sectors": {"1": {"Value": "28.431"}}}}}``. So shaping is
two steps:

1. ``FeedState.apply(topic, payload)`` merges a frame into the running state
   and returns the drivers it meaningfully changed, plus anything that just
   *happened* (a sector or lap completed) as a ``LapEvent``.
2. ``shape_timing_update`` / ``shape_session_start`` / ``shape_track_status``
   read that state and build payloads (``shape_car_positions`` shapes one
   compressed ``Position.z`` frame on its own; it needs no merged state) that match ``contracts/race_update.schema.json``. ``envelope``
   wraps a payload for the wire.

Everything here is pure: no network, no clock unless you omit ``sent_at``, and
no encoding. Payloads come back as plain dicts; turning them into bytes (JSON
today) is the sender's job, so the wire encoding can change without touching
this module.

Output is schema-valid by construction. A field F1 sends in a form we can't
parse, or out of the contract's range, becomes ``null`` instead of reaching
the wire (the contract's "Python owns shape" rule). Only problems that make a
whole message meaningless raise ``ShapeError``.

Field meanings that the contract leaves open, decided here:
- ``lap_number`` is laps *completed* (F1's ``NumberOfLaps``), so it pairs
  with ``lap_time_ms``, which is the time of that completed lap.
- ``sector`` / ``sector_time_ms`` / ``lap_time_ms`` are events: set only on the
  update where that sector or lap was completed, ``null`` otherwise. Position,
  gap, tyres and pit flags are state: always the latest known value.
- ``gap_to_leader_ms`` is 0 for the leader and ``null`` for a lapped car
  (F1 sends "1L"; a lap down is not a time gap).
- ``retired`` is true once F1 marks the car ``Retired`` or ``Stopped``: it
  is out of the race even if it still holds a classified position.
"""

from __future__ import annotations

import base64
import json
import re
import zlib
from dataclasses import dataclass
from datetime import UTC, datetime, timedelta
from typing import Any

CONTRACT_VERSION = 1
MESSAGE_TYPES = (
    "session_start",
    "timing_update",
    "track_status",
    "car_positions",
    "race_control",
    "weather",
    "track_outline",
    "heartbeat",
)
DEFAULT_SOURCE = "f1_livetiming"

# SessionInfo "Name" -> contract session_type. F1 renamed Sprint Qualifying
# to Sprint Shootout in 2023 and back again in 2024; both map to SQ.
# "Sprint" (the sprint race itself) has no contract value yet.
SESSION_TYPES = {
    "Practice 1": "FP1",
    "Practice 2": "FP2",
    "Practice 3": "FP3",
    "Qualifying": "Q",
    "Sprint Qualifying": "SQ",
    "Sprint Shootout": "SQ",
    "Race": "R",
}

COMPOUNDS = {"SOFT", "MEDIUM", "HARD", "INTERMEDIATE", "WET"}

# TrackStatus "Status" code -> contract track_status value. F1 has no code 3.
# Codes checked against the 2025 Sao Paulo race archive (1, 2, 4, 6, 7) and
# FastF1's track status docs (5, red flag).
TRACK_STATUSES = {
    "1": "green",
    "2": "yellow",
    "4": "safety_car",
    "5": "red",
    "6": "vsc",
    "7": "vsc_ending",
}

# Fields whose change is worth a timing_update. Anything else in a TimingData
# line (mini-sector Segments, speed traps, BestLapTime...) changes many times a
# lap and would flood the backend with identical records.
_TIMING_STATE_KEYS = (
    "Position",
    "GapToLeader",
    "NumberOfLaps",
    "InPit",
    "PitOut",
    "Retired",
    "Stopped",
)
_STINT_KEYS = ("Compound", "TotalLaps")

# Topics that describe one session. When F1 moves the feed on to the next
# session (qualifying -> race) it sends no new snapshot, only fresh frames,
# and merging those onto the old session's state leaves qualifying's lap
# counts and stints under the race's. These are cleared on a session change;
# DriverList, WeatherData and the like carry over.
_SESSION_SCOPED_TOPICS = (
    "TimingData",
    "TimingAppData",
    "TimingStats",
    "LapCount",
    "SessionData",
    "RaceControlMessages",
    "TrackStatus",
    "TopThree",
    "TeamRadio",
)


class ShapeError(ValueError):
    """The frame can't become a valid message at all (not just a null field)."""


@dataclass(frozen=True)
class LapEvent:
    """What a single frame completed for one driver. All None = state change only."""

    sector: int | None = None  # 1-3
    sector_time_ms: int | None = None
    lap_time_ms: int | None = None


# --- Value parsers ---------------------------------------------------------

_DURATION = re.compile(r"^(?:(\d+):)?(?:(\d+):)?(\d+)(?:\.(\d+))?$")


def parse_duration_ms(value: Any) -> int | None:
    """F1 time string -> integer milliseconds, exactly (no float maths).

    "1:12.345" -> 72345, "28.431" -> 28431, "1:02:03.4" -> 3723400.
    Digits past the millisecond are dropped. Anything else -> None.
    """
    if not isinstance(value, str):
        return None
    m = _DURATION.match(value.strip())
    if m is None:
        return None
    first, second, seconds, frac = m.groups()
    if second is not None:  # h:m:s
        hours, minutes = int(first), int(second)
    else:  # m:s or s
        hours, minutes = 0, int(first) if first is not None else 0
    millis = int((frac or "").ljust(3, "0")[:3])
    return ((hours * 60 + minutes) * 60 + int(seconds)) * 1000 + millis


def parse_gap_ms(value: Any) -> int | None:
    """GapToLeader -> ms. "+1.234" -> 1234, leader's "LAP 23" -> 0, "1L" -> None."""
    if not isinstance(value, str):
        return None
    text = value.strip()
    if text.upper().startswith("LAP"):
        return 0
    return parse_duration_ms(text.removeprefix("+"))


def parse_utc(value: str | datetime) -> datetime:
    """F1 timestamp -> aware UTC datetime.

    F1 sends 'Z' with up to 7 fractional digits, which fromisoformat can't
    always take, so the fraction is cut to microseconds first. Naive values
    are taken as UTC.
    """
    if isinstance(value, datetime):
        dt = value
    else:
        text = value.strip().replace("Z", "+00:00")
        text = re.sub(r"(\.\d{6})\d+", r"\1", text)
        try:
            dt = datetime.fromisoformat(text)
        except ValueError as e:
            raise ShapeError(f"unparseable timestamp {value!r}") from e
    if dt.tzinfo is None:
        dt = dt.replace(tzinfo=UTC)
    return dt.astimezone(UTC)


def format_utc(value: str | datetime) -> str:
    """RFC 3339 UTC with millisecond precision, as the contract requires."""
    dt = parse_utc(value)
    return dt.strftime("%Y-%m-%dT%H:%M:%S.") + f"{dt.microsecond // 1000:03d}Z"


def _int_in(value: Any, lo: int, hi: int | None = None) -> int | None:
    """int(value) if it is a whole number in [lo, hi], else None."""
    if isinstance(value, bool):
        return None
    try:
        n = int(value)
    except (TypeError, ValueError):
        return None
    if isinstance(value, float) and value != n:
        return None
    if n < lo or (hi is not None and n > hi):
        return None
    return n


def _positive(ms: int | None) -> int | None:
    return ms if ms is not None and ms > 0 else None


# --- Merging F1's partial updates ------------------------------------------


def _merge(base: dict, update: dict) -> dict:
    """Recursively merge an F1 delta into base, in place. Returns base.

    Lists become index-keyed dicts ({"0": ..., "1": ...}) because F1 sends
    e.g. Sectors and Stints as a list in the snapshot but as {"1": {...}}
    in later deltas; normalising means both merge the same way. F1's "_kf"
    bookkeeping key is dropped.
    """
    for key, value in update.items():
        if key == "_kf":
            continue
        if isinstance(value, list):
            value = {str(i): item for i, item in enumerate(value)}
        if isinstance(value, dict):
            existing = base.get(key)
            if not isinstance(existing, dict):
                existing = base[key] = {}
            _merge(existing, value)
        else:
            base[key] = value
    return base


def _driver_lines(payload: Any) -> dict[str, dict]:
    """The per-driver lines of a TimingData/TimingAppData frame, keyed "44"."""
    if not isinstance(payload, dict):
        return {}
    lines = payload.get("Lines")
    if not isinstance(lines, dict):
        return {}
    return {k: v for k, v in lines.items() if k.isdigit() and isinstance(v, dict)}


def _latest_stint(stints: Any) -> dict:
    if not isinstance(stints, dict):
        return {}
    keys = [k for k in stints if k.isdigit()]
    if not keys:
        return {}
    stint = stints[max(keys, key=int)]
    return stint if isinstance(stint, dict) else {}


def _timing_event(delta: dict) -> LapEvent:
    """Sector / lap completions carried by one driver's TimingData delta."""
    sector = sector_ms = None
    sectors = delta.get("Sectors")
    if isinstance(sectors, list):
        sectors = {str(i): s for i, s in enumerate(sectors)}
    if isinstance(sectors, dict):
        for key in sorted((k for k in sectors if k.isdigit()), key=int):
            entry = sectors[key]
            idx = int(key)
            ms = (
                _positive(parse_duration_ms(entry.get("Value")))
                if isinstance(entry, dict)
                else None
            )
            if ms is not None and 0 <= idx <= 2:
                sector, sector_ms = idx + 1, ms

    lap_ms = None
    last_lap = delta.get("LastLapTime")
    if isinstance(last_lap, dict):
        lap_ms = _positive(parse_duration_ms(last_lap.get("Value")))

    return LapEvent(sector=sector, sector_time_ms=sector_ms, lap_time_ms=lap_ms)


def _timing_relevant(delta: dict, event: LapEvent) -> bool:
    return event != LapEvent() or any(k in delta for k in _TIMING_STATE_KEYS)


def _stint_relevant(delta: dict) -> bool:
    stints = delta.get("Stints")
    if isinstance(stints, list):
        stints = {str(i): s for i, s in enumerate(stints)}
    if not isinstance(stints, dict):
        return False
    return any(
        isinstance(s, dict) and any(k in s for k in _STINT_KEYS)
        for s in stints.values()
    )


class FeedState:
    """Running merge of every F1 topic, plus what each frame changed.

    Not thread-safe: feed it from one thread (the SignalR handler, or a
    replay loop).
    """

    def __init__(self) -> None:
        self._topics: dict[str, dict] = {}
        # Every topic this feed has carried, across sessions (a live feed
        # carries SessionData; an archive download doesn't).
        self.seen: set[str] = set()

    def session_key(self) -> Any:
        """F1's id for the session the feed is on (SessionInfo.Key); None
        until SessionInfo arrives. Qualifying and the race differ."""
        return self.topic("SessionInfo").get("Key")

    def topic(self, name: str) -> dict:
        """Merged state of one topic; {} if nothing has arrived yet."""
        return self._topics.get(name, {})

    def apply_snapshot(self, snapshot: dict) -> dict[int, LapEvent]:
        """The Subscribe snapshot: full state per topic, replacing what we had.

        Returns every driver in it with an empty LapEvent: the snapshot says
        where things stand, it doesn't mean anyone just finished a sector.
        """
        changed: dict[int, LapEvent] = {}
        for topic, payload in snapshot.items():
            if not isinstance(payload, dict):
                continue
            self.seen.add(topic)
            self._topics[topic] = _merge({}, payload)
            if topic in ("TimingData", "TimingAppData"):
                for key in _driver_lines(payload):
                    changed[int(key)] = LapEvent()
        return changed

    def apply(self, topic: str, payload: Any) -> dict[int, LapEvent]:
        """Merge one feed frame. Returns {driver_number: LapEvent} for drivers
        whose contract-relevant data changed; {} for frames we don't shape
        (compressed .z topics, weather, race control...).
        """
        if not isinstance(payload, dict):
            return {}  # .z topics are base64 strings; nothing to merge
        self.seen.add(topic)

        if topic == "SessionInfo" and self._is_new_session(payload):
            for name in _SESSION_SCOPED_TOPICS:
                self._topics.pop(name, None)
            # A new session's SessionInfo arrives whole; don't keep fields
            # the old one had and this one doesn't.
            self._topics["SessionInfo"] = _merge({}, payload)
            return {}

        changed: dict[int, LapEvent] = {}
        if topic == "TimingData":
            for key, delta in _driver_lines(payload).items():
                event = _timing_event(delta)
                if _timing_relevant(delta, event):
                    changed[int(key)] = event
        elif topic == "TimingAppData":
            for key, delta in _driver_lines(payload).items():
                if _stint_relevant(delta):
                    changed.setdefault(int(key), LapEvent())

        _merge(self._topics.setdefault(topic, {}), payload)
        return changed

    def _is_new_session(self, payload: dict) -> bool:
        old, new = self.session_key(), payload.get("Key")
        return old is not None and new is not None and new != old


# --- Payload shaping -------------------------------------------------------


def shape_timing_update(
    state: FeedState,
    driver_number: int,
    event: LapEvent,
    recorded_at: str | datetime,
) -> dict:
    """A contract ``timing_update`` payload for one driver."""
    number = _int_in(driver_number, 0, 199)
    if number is None:
        raise ShapeError(f"driver number {driver_number!r} outside 0-199")

    line = _driver_lines(state.topic("TimingData")).get(str(number), {})
    stint = _latest_stint(
        _driver_lines(state.topic("TimingAppData")).get(str(number), {}).get("Stints")
    )

    compound = stint.get("Compound")
    if isinstance(compound, str) and compound:
        compound = compound.upper() if compound.upper() in COMPOUNDS else "UNKNOWN"
    else:
        compound = None

    return {
        "driver_number": number,
        "recorded_at": format_utc(recorded_at),
        "lap_number": _int_in(line.get("NumberOfLaps"), 0),
        "position": _int_in(line.get("Position"), 1, 40),
        "sector": event.sector,
        "sector_time_ms": event.sector_time_ms,
        "lap_time_ms": event.lap_time_ms,
        "gap_to_leader_ms": parse_gap_ms(line.get("GapToLeader")),
        "compound": compound,
        "tyre_age_laps": _int_in(stint.get("TotalLaps"), 0),
        "pit_in": line.get("InPit") is True,
        "pit_out": line.get("PitOut") is True,
        "retired": line.get("Retired") is True or line.get("Stopped") is True,
    }


def _session_start_utc(info: dict) -> datetime | None:
    """SessionInfo StartDate is local track time; GmtOffset ("-03:00:00") says how far from UTC."""
    start = info.get("StartDate")
    if not isinstance(start, str):
        return None
    try:
        local = datetime.fromisoformat(start)
    except ValueError:
        return None
    if local.tzinfo is not None:
        return local.astimezone(UTC)
    offset = info.get("GmtOffset")
    m = (
        re.match(r"^(-)?(\d+):(\d+)(?::(\d+))?$", offset)
        if isinstance(offset, str)
        else None
    )
    if m is None:
        return None
    sign = -1 if m.group(1) else 1
    delta = timedelta(
        hours=int(m.group(2)), minutes=int(m.group(3)), seconds=int(m.group(4) or 0)
    )
    return (local - sign * delta).replace(tzinfo=UTC)


def _shape_driver(key: str, entry: dict) -> dict | None:
    number = _int_in(entry.get("RacingNumber", key), 0, 199)
    if number is None:
        return None
    code = entry.get("Tla")
    first, last = entry.get("FirstName"), entry.get("LastName")
    if isinstance(first, str) and isinstance(last, str) and first and last:
        full_name = f"{first} {last}"
    else:
        full_name = (
            entry.get("FullName") if isinstance(entry.get("FullName"), str) else None
        )
    team = entry.get("TeamName")
    return {
        "driver_number": number,
        "code": code if isinstance(code, str) and 0 < len(code) <= 5 else None,
        "full_name": full_name or None,
        "team": team if isinstance(team, str) and team else None,
    }


# F1's SessionStatus values and their contract spelling.
_SESSION_STATUSES = {
    "Inactive": "inactive",
    "Started": "started",
    "Aborted": "aborted",
    "Finished": "finished",
    "Finalised": "finalised",
    "Ends": "ends",
}
# StatusSeries entries older than this before the session's start belong to
# an earlier session: F1 resends the previous session's history when the
# feed moves on (qualifying -> race on one connection).
_STATUS_LOOKBACK = timedelta(hours=6)


def session_status(state: FeedState) -> str | None:
    """The session's status in contract spelling, or None if unknown.

    The newest SessionData.StatusSeries entry from this session (it carries
    every change, red-flag Aborted -> Started included). SessionInfo's own
    SessionStatus is used only on a feed that never carries SessionData (an
    archive download): live, F1 has sent the race's first SessionInfo with
    a stale "Started" an hour before lights out (captures/2026-11-01.jsonl).
    On a feed with SessionData, a session with nothing in the series yet
    hasn't started: F1 adds Started at lights out, and a snapshot taken
    mid-session carries the whole series.
    """
    info = state.topic("SessionInfo")
    start = _session_start_utc(info)
    series = state.topic("SessionData").get("StatusSeries")
    newest: str | None = None
    if isinstance(series, dict):
        entries = sorted(
            (
                (int(k), v)
                for k, v in series.items()
                if k.isdigit() and isinstance(v, dict)
            ),
            key=lambda kv: kv[0],
        )
        for _, entry in entries:
            status = entry.get("SessionStatus")
            if status not in _SESSION_STATUSES:
                continue
            if start is not None:
                try:
                    when = parse_utc(entry.get("Utc"))
                except (TypeError, ValueError):
                    continue
                if when < start - _STATUS_LOOKBACK:
                    continue
            newest = status
    if newest is None:
        if "SessionData" in state.seen:
            return "inactive" if info else None
        newest = info.get("SessionStatus")
    return _SESSION_STATUSES.get(newest) if isinstance(newest, str) else None


def shape_session_start(state: FeedState, source: str = DEFAULT_SOURCE) -> dict:
    """A contract ``session_start`` payload from SessionInfo + DriverList.

    ``total_laps`` comes from LapCount and is null until LapCount arrives
    (and for sessions that have no lap count, like practice).
    """
    info = state.topic("SessionInfo")
    meeting = info.get("Meeting") if isinstance(info.get("Meeting"), dict) else {}

    event_name = meeting.get("Name")
    if not isinstance(event_name, str) or not event_name:
        raise ShapeError("SessionInfo has no meeting name yet")

    name = info.get("Name")
    session_type = SESSION_TYPES.get(name) if isinstance(name, str) else None
    if session_type is None:
        raise ShapeError(f"session {name!r} has no contract session_type")

    started = _session_start_utc(info)
    season = started.year if started else None
    if season is None:  # fall back to the archive path, "2025/2025-11-09_..."
        path = info.get("Path")
        season = (
            _int_in(path.split("/", 1)[0], 1950, 2100)
            if isinstance(path, str)
            else None
        )
    if season is None or not 1950 <= season <= 2100:
        raise ShapeError("can't tell the season from SessionInfo")

    circuit = meeting.get("Circuit")
    circuit_name = circuit.get("ShortName") if isinstance(circuit, dict) else None

    drivers = []
    for key, entry in state.topic("DriverList").items():
        if (
            key.isdigit()
            and isinstance(entry, dict)
            and (d := _shape_driver(key, entry))
        ):
            drivers.append(d)
    if not drivers:
        raise ShapeError("DriverList is empty")
    drivers.sort(key=lambda d: d["driver_number"])

    return {
        "season": season,
        "event_name": event_name,
        "session_type": session_type,
        "circuit": circuit_name
        if isinstance(circuit_name, str) and circuit_name
        else None,
        "started_at": format_utc(started) if started else None,
        "total_laps": _int_in(state.topic("LapCount").get("TotalLaps"), 1),
        "status": session_status(state),
        "source": source,
        "drivers": drivers,
    }


def shape_track_status(state: FeedState, recorded_at: str | datetime) -> dict:
    """A contract ``track_status`` payload: the whole-track flag state.

    Taken from TrackStatus, not RaceControlMessages: TrackStatus is one code
    for the whole track, sent only when it changes, while race control also
    carries sector flags, penalties and track limits.
    """
    code = state.topic("TrackStatus").get("Status")
    status = TRACK_STATUSES.get(str(code)) if code is not None else None
    if status is None:
        raise ShapeError(f"unknown TrackStatus code {code!r}")
    return {"recorded_at": format_utc(recorded_at), "status": status}


# F1's race-control Flag values and their contract spelling. Seen in the
# 2025-2026 captures: CLEAR, YELLOW, DOUBLE YELLOW, GREEN, RED, CHEQUERED,
# BLUE, BLACK AND WHITE; BLACK and BLACK AND ORANGE are F1's other flags.
_FLAGS = {
    "GREEN": "green",
    "YELLOW": "yellow",
    "DOUBLE YELLOW": "double_yellow",
    "CLEAR": "clear",
    "RED": "red",
    "CHEQUERED": "chequered",
    "BLUE": "blue",
    "BLACK AND WHITE": "black_and_white",
    "BLACK": "black",
    "BLACK AND ORANGE": "black_and_orange",
}
_FLAG_SCOPES = {"Track": "track", "Sector": "sector", "Driver": "driver"}


def race_control_messages(payload: Any) -> list[dict]:
    """The messages in a RaceControlMessages frame or snapshot, oldest
    first. The snapshot sends a list, later frames {"12": {...}}."""
    if not isinstance(payload, dict):
        return []
    messages = payload.get("Messages")
    if isinstance(messages, list):
        return [m for m in messages if isinstance(m, dict)]
    if isinstance(messages, dict):
        keyed = [
            (int(k), v)
            for k, v in messages.items()
            if k.isdigit() and isinstance(v, dict)
        ]
        return [v for _, v in sorted(keyed, key=lambda kv: kv[0])]
    return []


def shape_race_control(message: dict) -> dict | None:
    """A contract ``race_control`` payload for a Flag message; None for
    anything else race control says (penalties, track limits, ...).
    Raises ShapeError for a Flag message that can't be shaped."""
    if message.get("Category") != "Flag":
        return None
    flag = _FLAGS.get(str(message.get("Flag", "")).upper())
    scope = _FLAG_SCOPES.get(message.get("Scope"))
    if flag is None or scope is None:
        raise ShapeError(
            f"unknown flag {message.get('Flag')!r} / scope {message.get('Scope')!r}"
        )
    try:
        recorded_at = format_utc(message.get("Utc"))
    except (TypeError, ValueError) as e:
        raise ShapeError(f"race control time {message.get('Utc')!r}: {e}") from e
    driver = _int_in(message.get("RacingNumber"), 0, 199) if scope == "driver" else None
    if scope == "driver" and driver is None:
        raise ShapeError(f"driver flag without a car number: {message!r}")
    return {
        "recorded_at": recorded_at,
        "flag": flag,
        "scope": scope,
        "sector": _int_in(message.get("Sector"), 1, 40) if scope == "sector" else None,
        "driver_number": driver,
        "lap": _int_in(message.get("Lap"), 0),
        "message": str(message.get("Message", ""))[:500],
    }


def _reading(value: Any, low: float, high: float) -> float | None:
    """A weather number F1 sends as text ("11.6"), or None if unusable."""
    try:
        x = float(value)
    except (TypeError, ValueError):
        return None
    return x if low <= x <= high else None


def shape_weather(state: FeedState, recorded_at: str | datetime) -> dict:
    """A contract ``weather`` payload from the merged WeatherData."""
    w = state.topic("WeatherData")
    if not w:
        raise ShapeError("no WeatherData yet")
    rain = w.get("Rainfall")
    direction = _reading(w.get("WindDirection"), 0, 360)
    return {
        "recorded_at": format_utc(recorded_at),
        "air_temp_c": _reading(w.get("AirTemp"), -50, 70),
        "track_temp_c": _reading(w.get("TrackTemp"), -50, 90),
        "humidity_pct": _reading(w.get("Humidity"), 0, 100),
        "pressure_hpa": _reading(w.get("Pressure"), 500, 1100),
        "rainfall": None
        if rain is None
        else str(rain) not in ("0", "False", "false", ""),
        "wind_speed_ms": _reading(w.get("WindSpeed"), 0, 100),
        "wind_direction_deg": None if direction is None else round(direction),
    }


def decode_z(payload: str) -> Any:
    """A compressed ``.z`` topic payload: base64 of raw-deflated JSON."""
    try:
        return json.loads(zlib.decompress(base64.b64decode(payload), -15))
    except (ValueError, zlib.error) as e:
        raise ShapeError(f"undecodable .z payload: {e}") from e


def _position_sample(sample: Any) -> dict | None:
    """One timestamped sample of every car's place, or None if unusable."""
    if not isinstance(sample, dict) or not isinstance(sample.get("Entries"), dict):
        return None
    try:
        recorded_at = format_utc(sample.get("Timestamp"))
    except (TypeError, ValueError):
        return None
    cars = []
    for key, entry in sample["Entries"].items():
        number = _int_in(key, 0, 199)
        if number is None or not isinstance(entry, dict):
            continue
        x, y = entry.get("X"), entry.get("Y")
        if isinstance(x, bool) or isinstance(y, bool):
            continue
        if not isinstance(x, (int, float)) or not isinstance(y, (int, float)):
            continue
        cars.append(
            {
                "driver_number": number,
                "x": int(x),
                "y": int(y),
                "on_track": entry.get("Status") == "OnTrack",
            }
        )
    if not cars:
        return None
    cars.sort(key=lambda c: c["driver_number"])
    return {"recorded_at": recorded_at, "cars": cars}


def shape_car_positions(payload: Any) -> dict:
    """A contract ``car_positions`` payload from one ``Position.z`` frame.

    A frame batches several samples a fraction of a second apart. All of
    them are sent, oldest first, each with its own timestamp: the dashboard
    plays them back a moment behind live, so cars move on F1's real
    timeline instead of jumping from frame to frame. X/Y are F1's own
    coordinates (decimetres), the same system the track outline was built
    in. ``on_track`` is F1's ``Status`` ("OnTrack" vs "OffTrack", e.g. in
    the garage after retiring).
    """
    data = decode_z(payload) if isinstance(payload, str) else payload
    raw = data.get("Position") if isinstance(data, dict) else None
    if not isinstance(raw, list) or not raw:
        raise ShapeError("Position frame has no samples")
    samples = [s for s in map(_position_sample, raw) if s is not None]
    if not samples:
        raise ShapeError("Position frame has no usable samples")
    samples.sort(key=lambda s: s["recorded_at"])
    return {"samples": samples}


def heartbeat_payload() -> dict:
    return {}


def envelope(
    message_type: str,
    seq: int,
    payload: dict,
    sent_at: str | datetime | None = None,
) -> dict:
    """Wrap a payload in the contract envelope. sent_at defaults to now."""
    if message_type not in MESSAGE_TYPES:
        raise ShapeError(f"unknown message type {message_type!r}")
    if isinstance(seq, bool) or not isinstance(seq, int) or seq < 1:
        raise ShapeError(f"seq must be an integer >= 1, got {seq!r}")
    return {
        "v": CONTRACT_VERSION,
        "type": message_type,
        "seq": seq,
        "sent_at": format_utc(sent_at if sent_at is not None else datetime.now(UTC)),
        "payload": payload,
    }
