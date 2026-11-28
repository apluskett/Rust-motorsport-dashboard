"""Track outlines from F1's archive, for the dashboard's track map.

When a session starts, the pipeline asks for the circuit's outline here. It
comes from an earlier session at the same circuit in F1's own archive: one
clean lap of one car's ``Position.z`` samples, from the moment its lap count
ticks over (it crossed the line) to the next, on track and out of the pits
the whole way. The fastest such lap wins (a slow one is an in/out lap or a
lap behind the safety car). Points stay in F1's own coordinates
(decimetres), the same ones ``car_positions`` sends, so the dashboard's
car dots run along the outline with no alignment.

Each outline is saved under the cache directory, so a circuit is downloaded
once; later sessions, replays and restarts read the file, with no account
and no network.

    # Fetch and cache one ahead of time (e.g. on the host, where you're
    # signed in), then copy the file into the container's cache:
    python track_outline.py 2026 "Singapore Grand Prix"

Sessions tried, in order: this meeting's qualifying, sprint qualifying,
race, sprint and practice sessions, then the same circuit a year earlier.
A session still running (live, this weekend) isn't in the archive yet and
is skipped. With no account, or no archive session, there's no outline and
the dashboard learns the map from the live positions instead.
"""

from __future__ import annotations

import argparse
import json
import logging
import os
import re
import threading
from collections.abc import Callable, Iterable
from dataclasses import dataclass, field
from datetime import datetime
from itertools import pairwise
from pathlib import Path
from typing import Any

import requests
from shaping import ShapeError, decode_z, parse_utc

logger = logging.getLogger(__name__)

# Sessions to take a lap from, best first: qualifying laps are flat out and
# clean, races have the most laps.
SESSION_PREFERENCE = (
    "Qualifying",
    "Sprint Qualifying",
    "Sprint Shootout",
    "Race",
    "Sprint",
    "Practice 3",
    "Practice 2",
    "Practice 1",
)
# Downloads tried per lookup before giving up (each is a few MB).
MAX_SESSIONS_TRIED = 4
# A clean lap has no hole longer than this between samples; F1 sends a
# car's place several times a second.
MAX_SAMPLE_GAP_S = 2.0
# Believable lap length, decimetres (Monaco 3.3 km, Spa 7.0 km).
MIN_LAP_DM = 20_000.0
MAX_LAP_DM = 80_000.0
# Samples closer than this to the last one kept add nothing.
MIN_STEP_DM = 5.0


def default_cache_dir() -> Path:
    """TRACK_CACHE_DIR, else next to FastF1's cache, else ~/.cache."""
    if os.environ.get("TRACK_CACHE_DIR"):
        return Path(os.environ["TRACK_CACHE_DIR"])
    if os.environ.get("FASTF1_CACHE"):
        return Path(os.environ["FASTF1_CACHE"]) / "track_outlines"
    return Path.home() / ".cache" / "msd-track-outlines"


# --- One lap out of a session's streams ---------------------------------------


@dataclass
class _CarLap:
    laps: int | None = None
    recording: bool = False
    spoiled: bool = False
    started: datetime | None = None
    last_at: datetime | None = None
    max_gap_s: float = 0.0
    points: list[list[float]] = field(default_factory=list)


@dataclass
class Lap:
    driver: int
    seconds: float
    points: list[list[float]]


def _distance(a: list[float], b: list[float]) -> float:
    return ((a[0] - b[0]) ** 2 + (a[1] - b[1]) ** 2) ** 0.5


def is_a_lap(points: list[list[float]]) -> bool:
    """A closed loop of believable length: the way back from the last point
    to the first is no longer than the longest step (plus a little)."""
    if len(points) < 20:
        return False
    steps = [_distance(a, b) for a, b in pairwise(points)]
    closing = _distance(points[-1], points[0])
    length = sum(steps) + closing
    return MIN_LAP_DM <= length <= MAX_LAP_DM and closing <= max(steps) * 1.5 + 200


def _events(
    positions: str, timing: str, anchor: datetime
) -> list[tuple[datetime, int, str, Any]]:
    """Every car's samples and lap/pit changes, in time order:
    (when, driver, "pos" | "laps" | "pit", value)."""
    from replay import parse_stream

    events: list[tuple[datetime, int, str, Any]] = []
    for _offset, payload in parse_stream(positions):
        try:
            data = decode_z(payload) if isinstance(payload, str) else payload
        except ShapeError:
            continue
        for sample in data.get("Position") or []:
            try:
                at = parse_utc(sample["Timestamp"])
                entries = sample["Entries"]
            except (KeyError, TypeError, ValueError):
                continue
            for key, entry in entries.items():
                if not key.isdigit() or not isinstance(entry, dict):
                    continue
                x, y = entry.get("X"), entry.get("Y")
                if not isinstance(x, (int, float)) or not isinstance(y, (int, float)):
                    continue
                on_track = entry.get("Status") == "OnTrack"
                # 0, 0 is F1 having no fix on the car, not a place.
                if x == 0 and y == 0:
                    on_track = False
                events.append((at, int(key), "pos", (float(x), float(y), on_track)))
    for offset, payload in parse_stream(timing):
        lines = payload.get("Lines") if isinstance(payload, dict) else None
        if not isinstance(lines, dict):
            continue
        at = anchor + offset
        for key, line in lines.items():
            if not key.isdigit() or not isinstance(line, dict):
                continue
            laps = line.get("NumberOfLaps")
            if isinstance(laps, int) and not isinstance(laps, bool):
                events.append((at, int(key), "laps", laps))
            if line.get("InPit") is True or line.get("PitOut") is True:
                events.append((at, int(key), "pit", True))
            if line.get("Stopped") is True or line.get("Retired") is True:
                events.append((at, int(key), "pit", True))
    events.sort(key=lambda e: e[0])
    return events


def clean_laps(positions: str, timing: str, heartbeat: str) -> list[Lap]:
    """Every clean lap in one session's archive streams, fastest first."""
    from replay import stream_anchor

    anchor = stream_anchor(heartbeat)
    if anchor is None:
        # Without real UTC on the timing, lap counts can't be matched to
        # the positions' own timestamps.
        raise ShapeError("no Heartbeat: can't line timing up with positions")
    cars: dict[int, _CarLap] = {}
    laps: list[Lap] = []
    for at, driver, kind, value in _events(positions, timing, anchor):
        car = cars.setdefault(driver, _CarLap())
        if kind == "laps":
            if value == car.laps:
                continue
            if (
                car.recording
                and not car.spoiled
                and car.max_gap_s <= MAX_SAMPLE_GAP_S
                and car.started is not None
                and car.last_at is not None
                and is_a_lap(car.points)
            ):
                seconds = (car.last_at - car.started).total_seconds()
                laps.append(Lap(driver, seconds, car.points))
            # The lap we first see a car on was joined part way round.
            car.recording = car.laps is not None and value == car.laps + 1
            car.laps = value
            car.spoiled = False
            car.started = None
            car.last_at = None
            car.max_gap_s = 0.0
            car.points = []
        elif kind == "pit":
            car.spoiled = True
        elif car.recording:
            x, y, on_track = value
            if not on_track:
                car.spoiled = True
                continue
            if car.last_at is not None:
                car.max_gap_s = max(car.max_gap_s, (at - car.last_at).total_seconds())
            else:
                car.started = at
            car.last_at = at
            if not car.points or _distance(car.points[-1], [x, y]) >= MIN_STEP_DM:
                car.points.append([x, y])
    laps.sort(key=lambda lap: lap.seconds)
    return laps


# --- Finding a session and caching ----------------------------------------------


def _slug(text: str) -> str:
    return re.sub(r"[^a-z0-9]+", "-", text.casefold()).strip("-") or "circuit"


def _meeting(index: dict, event_name: str, circuit_key: int | None) -> dict | None:
    meetings = [m for m in index.get("Meetings", []) if isinstance(m, dict)]
    if circuit_key is not None:
        for m in meetings:
            if (m.get("Circuit") or {}).get("Key") == circuit_key:
                return m
    for m in meetings:
        if str(m.get("Name", "")).casefold() == event_name.casefold():
            return m
    return None


def _sessions_in_order(meeting: dict) -> list[dict]:
    sessions = [s for s in meeting.get("Sessions", []) if s.get("Path")]
    rank = {name: i for i, name in enumerate(SESSION_PREFERENCE)}
    return sorted(sessions, key=lambda s: rank.get(s.get("Name"), len(rank)))


class TrackOutlines:
    """Finds, caches and hands out ``track_outline`` payloads.

    ``fetch`` reads one archive file by path (``2026/Index.json``); the
    default signs in to F1's archive the way ``replay.py archive`` does.
    Lookups that found nothing aren't retried in the same process.
    """

    def __init__(
        self,
        cache_dir: Path | None = None,
        fetch: Callable[[str], str] | None = None,
    ):
        self.cache_dir = cache_dir or default_cache_dir()
        self._fetch = fetch
        self._lock = threading.Lock()
        self._failed: set[tuple[int, str]] = set()

    def _get(self, path: str) -> str:
        if self._fetch is None:
            from replay import _authed_session, _get

            if not _can_sign_in_quietly():
                # Signing in would prompt in a terminal, mid-replay, from a
                # background thread. No map download; positions still work.
                raise ShapeError(
                    "no stored F1 token and no F1_USERNAME/F1_PASSWORD; "
                    "run `python track_outline.py <season> <event>` once to sign in"
                )
            session = _authed_session()
            self._fetch = lambda p: _get(session, p)
        return self._fetch(path)

    def _cache_paths(
        self, season: int, circuit_key: int | None, event: str
    ) -> list[Path]:
        """Where an outline may be saved: by F1's circuit key when known
        (it survives a renamed event), and by event name."""
        names = [f"circuit-{circuit_key}"] if circuit_key is not None else []
        names.append(_slug(event))
        return [self.cache_dir / f"{season}-{name}.json" for name in names]

    def cached(
        self, season: int, event_name: str, circuit_key: int | None
    ) -> dict | None:
        """A saved outline for this circuit: this season's, else last's."""
        for year in (season, season - 1):
            for path in self._cache_paths(year, circuit_key, event_name):
                try:
                    payload = json.loads(path.read_text(encoding="utf-8"))
                except (OSError, ValueError):
                    continue
                if isinstance(payload, dict) and payload.get("points"):
                    return {**payload, "season": season, "event_name": event_name}
        return None

    def lookup(
        self,
        season: int,
        event_name: str,
        circuit_key: int | None = None,
        circuit: str | None = None,
    ) -> dict | None:
        """The outline for a session's circuit, or None."""
        with self._lock:
            found = self.cached(season, event_name, circuit_key)
            if found is not None:
                return found
            key = (season, event_name)
            if key in self._failed:
                return None
            try:
                found = self._download(season, event_name, circuit_key, circuit)
            # Signing in can fail many ways (no account, no network, a
            # prompt with no terminal, replay._get's SystemExit on a 401);
            # none may stop the feed.
            except (Exception, SystemExit) as e:  # noqa: BLE001
                logger.warning(f"Track outline for {season} {event_name}: {e}")
                found = None
            if found is None:
                self._failed.add(key)
                return None
            for path in self._cache_paths(season, found.get("circuit_key"), event_name):
                try:
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_text(json.dumps(found), encoding="utf-8")
                except OSError as e:
                    logger.warning(f"Track outline not cached at {path}: {e}")
            return found

    def _download(
        self,
        season: int,
        event_name: str,
        circuit_key: int | None,
        circuit: str | None,
    ) -> dict | None:
        tried = 0
        for year in (season, season - 1):
            try:
                index = json.loads(self._get(f"{year}/Index.json"))
            except (requests.RequestException, ValueError) as e:
                logger.info(f"No {year} archive index: {e}")
                continue
            meeting = _meeting(index, event_name, circuit_key)
            if meeting is None:
                continue
            for s in _sessions_in_order(meeting):
                if tried >= MAX_SESSIONS_TRIED:
                    return None
                tried += 1
                path = s["Path"]
                try:
                    streams = {
                        t: self._get(f"{path}{t}.jsonStream")
                        for t in ("Position.z", "TimingData", "Heartbeat")
                    }
                    laps = clean_laps(
                        streams["Position.z"],
                        streams["TimingData"],
                        streams["Heartbeat"],
                    )
                # Not in the archive yet (a session still running), or unreadable.
                except (requests.RequestException, ValueError, ShapeError) as e:
                    logger.info(f"No outline from {path}: {e}")
                    continue
                if not laps:
                    logger.info(f"No clean lap in {path}")
                    continue
                best = laps[0]
                source = (
                    f"F1 archive: {year} {meeting.get('Name')} {s.get('Name')}, "
                    f"car {best.driver}, {best.seconds:.1f} s lap"
                )
                logger.info(f"Track outline: {source}, {len(best.points)} points")
                return {
                    "season": season,
                    "event_name": event_name,
                    "circuit": circuit
                    or (meeting.get("Circuit") or {}).get("ShortName"),
                    "circuit_key": circuit_key
                    if circuit_key is not None
                    else (meeting.get("Circuit") or {}).get("Key"),
                    "source": source,
                    "lap_ms": round(best.seconds * 1000),
                    "points": [[round(x), round(y)] for x, y in best.points],
                }
        return None


def _can_sign_in_quietly() -> bool:
    """A valid stored token, or credentials to sign in with: no prompt."""
    if os.environ.get("F1_USERNAME") and os.environ.get("F1_PASSWORD"):
        return True
    try:
        from fastf1.internals.f1account import token_manager

        token = token_manager.get_stored()
    except Exception:  # noqa: BLE001 - a broken token cache just means "no token"
        return False
    return token is not None and token.is_valid()


def from_env() -> TrackOutlines | None:
    """The outlines source for a service, or None with TRACK_OUTLINES=off
    (no downloads; the dashboard learns maps from positions)."""
    if os.environ.get("TRACK_OUTLINES", "").strip().lower() in (
        "off",
        "0",
        "false",
        "no",
    ):
        return None
    return TrackOutlines()


def circuit_key(session_info: dict) -> int | None:
    """F1's circuit key from a SessionInfo topic (61 is Marina Bay)."""
    meeting = session_info.get("Meeting")
    circuit = meeting.get("Circuit") if isinstance(meeting, dict) else None
    key = circuit.get("Key") if isinstance(circuit, dict) else None
    return key if isinstance(key, int) and not isinstance(key, bool) else None


def main(argv: Iterable[str] | None = None) -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("season", type=int)
    parser.add_argument("event", help='e.g. "Singapore Grand Prix"')
    parser.add_argument("--cache", type=Path, help="cache directory")
    args = parser.parse_args(list(argv) if argv is not None else None)
    logging.basicConfig(level=logging.INFO, format="%(message)s")
    from replay import _authed_session, _get

    # Run by hand, so signing in may prompt.
    session = None

    def fetch(path: str) -> str:
        nonlocal session
        session = session or _authed_session()
        return _get(session, path)

    outlines = TrackOutlines(args.cache, fetch=fetch)
    found = outlines.lookup(args.season, args.event)
    if found is None:
        raise SystemExit("No outline found.")
    print(
        f"{found['source']}: {len(found['points'])} points, "
        f"saved in {outlines.cache_dir}"
    )


if __name__ == "__main__":
    main()
