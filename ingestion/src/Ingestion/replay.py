"""Replay F1 frames through the real pipeline into the backend.

Two sources, one replay path:

  # A capture recorded by fastf1_client.py (captures/YYYY-MM-DD.jsonl)
  python replay.py file captures/2026-11-01.jsonl --speed 10

  # A past session from F1's official archive. Needs your own F1 account:
  # FastF1 signs in with F1_USERNAME / F1_PASSWORD, or prompts. The download
  # is saved in capture format, so later replays run offline from the file.
  python replay.py archive 2025 "São Paulo Grand Prix" Race \\
      --save captures/2025-sao-paulo-race.jsonl --speed 20

Frames before --from-lap are sent without waiting, so a race replay doesn't
spend its first hour on the pre-race build-up. Use --from-lap 2 for a race:
F1's LapCount already says lap 1 before the start, so the default of 1
starts pacing during the build-up. --speed 0 sends everything as fast as
the backend acks it.

  # Shape a capture into contract messages, without a backend: one envelope
  # per line, in the order the backend would receive them. Used by the
  # backend's backtest and as a "bring your own data" file for the
  # dashboard's historic mode.
  python replay.py export captures/2026-11-24.jsonl race.messages.jsonl
"""

from __future__ import annotations

import argparse
import json
import logging
import os
import sys
import time
from collections import Counter
from collections.abc import Callable, Iterable, Iterator
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import Any

import requests
import track_outline
from backend_link import BackendLink
from pipeline import Pipeline
from shaping import envelope, format_utc, parse_utc
from track_outline import TrackOutlines

logger = logging.getLogger(__name__)

# F1's own archive only. (Unofficial mirrors of it are not used.)
ARCHIVE_URL = "https://livetiming.formula1.com/static/"
# An archive download gets every feed the live client subscribes to
# (fastf1_client.TOPICS), so a downloaded file has all the data a live
# capture has. The .z topics (car telemetry, car positions on track) stay
# compressed, exactly as F1 sends them; the pipeline decodes Position.z.
#
# Required: without these there's no race to replay, so a missing one stops
# the download.
REQUIRED_TOPICS = (
    "SessionInfo",
    "DriverList",
    "TimingData",
    "TimingAppData",
    "TrackStatus",
    "RaceControlMessages",
)
# Optional: the archive may not have them (no LapCount outside races and
# sprints, no Position.z or CarData.z for some older sessions). A missing one
# is skipped with a warning, and `--skip TOPIC` leaves one out on purpose.
OPTIONAL_TOPICS = (
    "LapCount",
    "Heartbeat",
    "SessionData",
    "WeatherData",
    "Position.z",
    "CarData.z",
    "TimingStats",
    "ExtrapolatedClock",
    "TopThree",
    "TeamRadio",
)
ARCHIVE_TOPICS = REQUIRED_TOPICS + OPTIONAL_TOPICS
# Only races and sprints count laps: other sessions have no stream for these.
LAP_TOPICS = ("LapCount",)
HEADERS = {"User-Agent": "BestHTTP", "Accept-Encoding": "gzip, identity"}
# A replay waits while more than this many updates are queued for the
# backend (well under BackendLink's queue limit).
REPLAY_MAX_PENDING = 2_000

Frame = tuple[datetime, str, dict]  # (when, "feed" | "snapshot", line)


# --- Reading capture files -------------------------------------------------


def read_capture(path: str | Path) -> Iterator[dict]:
    """Lines of a capture file, skipping any that don't parse (e.g. a line cut
    short by a crash)."""
    with open(path, encoding="utf-8") as f:
        for n, line in enumerate(f, 1):
            try:
                yield json.loads(line)
            except json.JSONDecodeError:
                logger.warning(f"{path}:{n}: skipping unreadable line")


# --- Downloading from the archive ------------------------------------------


def _authed_session() -> requests.Session:
    from fastf1.internals.f1account import get_token

    session = requests.Session()
    session.headers.update(HEADERS)
    session.headers["Authorization"] = get_token().authorization_header
    return session


def _get(session: requests.Session, path: str) -> str:
    r = session.get(ARCHIVE_URL + path, timeout=60)
    if r.status_code == 401:
        raise SystemExit(
            "F1 archive refused the token (401). Sign in again or check the account."
        )
    r.raise_for_status()
    return r.content.decode("utf-8-sig")


def find_session_path(
    session: requests.Session, year: int, event: str, name: str
) -> str:
    index = json.loads(_get(session, f"{year}/Index.json"))
    for meeting in index.get("Meetings", []):
        if meeting.get("Name", "").casefold() != event.casefold():
            continue
        for s in meeting.get("Sessions", []):
            if s.get("Name", "").casefold() == name.casefold() and s.get("Path"):
                return s["Path"]
    names = sorted(m.get("Name", "?") for m in index.get("Meetings", []))
    raise SystemExit(
        f"No {name!r} session for {event!r} in {year}. Events: {', '.join(names)}"
    )


def parse_stream(text: str) -> Iterator[tuple[timedelta, dict | str]]:
    """An archive .jsonStream: one 'HH:MM:SS.mmm{json}' per line. Payloads
    are objects, except .z topics: a JSON string of compressed data."""
    for line in text.splitlines():
        if len(line) < 13:
            continue
        stamp, body = line[:12], line[12:]
        try:
            h, m, s = stamp.split(":")
            offset = timedelta(hours=int(h), minutes=int(m), seconds=float(s))
            payload = json.loads(body)
        except ValueError:
            continue
        if isinstance(payload, (dict, str)):
            yield offset, payload


def stream_anchor(heartbeat: str) -> datetime | None:
    """The real UTC time at offset zero, from the Heartbeat stream.

    Archive offsets count from when the stream opened; each Heartbeat carries
    the wall-clock "Utc" at its offset, so Utc - offset pins offset zero.
    """
    for offset, payload in parse_stream(heartbeat):
        try:
            return parse_utc(payload["Utc"]) - offset  # type: ignore[index]
        except (KeyError, TypeError, ValueError):
            continue
    return None


def archive_lines(
    year: int, streams: dict[str, str], topics: Iterable[str] = ARCHIVE_TOPICS
) -> list[dict]:
    """Archive .jsonStream texts (by topic) as capture lines in time order.

    With a usable Heartbeat stream, recv and the frame timestamp are real UTC,
    so recorded_at matches the race. Without one, recv falls back to a fixed
    base (fine for pacing) and the frame carries no timestamp.
    """
    anchor = stream_anchor(streams.get("Heartbeat", ""))
    if anchor is None:
        logger.warning("No Heartbeat in the archive; timestamps won't be real UTC")
    frames: list[tuple[timedelta, str, dict]] = []
    for topic in topics:
        frames.extend(
            (offset, topic, payload)
            for offset, payload in parse_stream(streams.get(topic, ""))
        )
    frames.sort(key=lambda f: f[0])  # stable: same-time frames keep topic order
    base = anchor or datetime(year, 1, 1, tzinfo=UTC)
    lines = []
    for offset, topic, payload in frames:
        when = base + offset
        stamp = format_utc(when) if anchor else None
        lines.append(
            {"recv": when.isoformat(), "kind": "feed", "msg": [topic, payload, stamp]}
        )
    return lines


def download_archive(
    year: int, event: str, name: str, skip: Iterable[str] = ()
) -> list[dict]:
    """A session from the archive, as capture-format lines in time order.

    Every topic in ARCHIVE_TOPICS except the optional ones in `skip`. A
    required topic the archive lacks stops the download; an optional one
    is skipped with a warning (LapCount quietly: only races have one).
    """
    skip = set(skip)
    if required := skip & set(REQUIRED_TOPICS):
        raise SystemExit(f"Can't skip {', '.join(sorted(required))}: required")
    session = _authed_session()
    path = find_session_path(session, year, event, name)
    logger.info(f"Downloading {path}")
    streams: dict[str, str] = {}
    topics: list[str] = []
    for topic in ARCHIVE_TOPICS:
        if topic in skip:
            continue
        try:
            streams[topic] = _get(session, f"{path}{topic}.jsonStream")
        except requests.RequestException as e:
            if topic in REQUIRED_TOPICS:
                raise
            if topic in LAP_TOPICS:
                logger.info(f"No {topic} stream (not a race session?): {e}")
            else:
                logger.warning(f"{topic} stream unavailable, skipped: {e}")
            continue
        logger.info(f"Downloaded {topic} ({len(streams[topic]) // 1024} KB)")
        topics.append(topic)
    return archive_lines(year, streams, topics)


def save_capture(lines: Iterable[dict], path: str | Path) -> None:
    Path(path).parent.mkdir(parents=True, exist_ok=True)
    with open(path, "w", encoding="utf-8") as f:
        f.writelines(
            json.dumps(line, separators=(",", ":"), default=str) + "\n"
            for line in lines
        )


# --- Replaying ---------------------------------------------------------------


def replay(
    lines: Iterable[dict],
    pipeline: Pipeline,
    speed: float = 1.0,
    from_lap: int = 0,
    sleep: Callable[[float], None] = time.sleep,
    backpressure: Callable[[], None] | None = None,
) -> int:
    """Feed capture lines into the pipeline, paced by their 'recv' times.

    Returns the number of frames fed. Pacing starts once the lap count reaches
    from_lap (0 = from the first frame); speed <= 0 never waits.
    backpressure, if given, is called after every frame and may block until
    the consumer catches up (see main: a replay must not overflow the link).
    """
    fed = 0
    pacing = from_lap <= 0
    last: datetime | None = None
    for line in lines:
        kind, msg = line.get("kind"), line.get("msg")
        try:
            when = parse_utc(line["recv"])
        except (KeyError, TypeError, ValueError):
            when = None

        if pacing and speed > 0 and when is not None and last is not None:
            wait = (when - last).total_seconds() / speed
            if wait > 0:
                sleep(min(wait, 30.0))  # cap gaps such as red flags
        if when is not None:
            last = when

        if kind == "snapshot" and isinstance(msg, dict):
            pipeline.snapshot(msg)
        elif kind == "feed" and isinstance(msg, list) and len(msg) >= 2:
            topic, payload = msg[0], msg[1]
            timestamp = msg[2] if len(msg) > 2 and isinstance(msg[2], str) else None
            pipeline.frame(topic, payload, timestamp)
        else:
            continue
        fed += 1
        if backpressure is not None:
            backpressure()

        if not pacing:
            current = _int(pipeline.state.topic("LapCount").get("CurrentLap"))
            if current is not None and current >= from_lap:
                pacing = True
                logger.info(f"Reached lap {current}; replaying at {speed}x")
    return fed


# --- Exporting contract messages ---------------------------------------------


class FileSink:
    """A pipeline sink that writes contract envelopes instead of sending them.

    Mirrors BackendLink's ordering rules, so the file is what the backend
    would have received on one unbroken connection: nothing before the first
    session_start, flag changes held until there is a session, and a new
    session starts a new flag history. sent_at is the capture's own recv
    time (set through `at`), so a replay of the file keeps the race's
    timeline.
    """

    def __init__(self, out, positions: bool = True):
        self.out = out
        self.positions = positions
        self.at: datetime | None = None
        self.seq = 0
        self.stats: Counter[str] = Counter()
        self._session_key: tuple | None = None
        self._held_track: list[dict] = []

    def _write(self, kind: str, payload: dict) -> None:
        self.seq += 1
        self.out.write(
            json.dumps(envelope(kind, self.seq, payload, self.at), ensure_ascii=False)
            + "\n"
        )
        self.stats[kind] += 1

    def set_session(self, payload: dict) -> None:
        key = (
            payload.get("season"),
            payload.get("event_name"),
            payload.get("session_type"),
        )
        new_session = self._session_key is not None and key != self._session_key
        self._session_key = key
        if new_session:
            self._held_track = []
        self._write("session_start", payload)
        for status in self._held_track:
            self._write("track_status", status)
        self._held_track = []

    def submit_track_status(self, payload: dict) -> None:
        if self._session_key is None:
            self._held_track.append(payload)
        else:
            self._write("track_status", payload)

    def submit_race_control(self, payload: dict) -> None:
        if self._session_key is not None:
            self._write("race_control", payload)

    def set_weather(self, payload: dict) -> None:
        if self._session_key is not None:
            self._write("weather", payload)

    def set_track_outline(self, payload: dict) -> None:
        if self._session_key is not None:
            self._write("track_outline", payload)

    def submit_positions(self, payload: dict) -> None:
        if self.positions and self._session_key is not None:
            self._write("car_positions", payload)

    def submit_timing(self, payload: dict) -> None:
        if self._session_key is None:
            self.stats["dropped_no_session"] += 1
            return
        self._write("timing_update", payload)


def export_messages(
    lines: Iterable[dict],
    out,
    positions: bool = True,
    outlines: TrackOutlines | None = None,
) -> FileSink:
    """Shape capture lines into contract messages written to `out`. With
    `outlines`, each event's track_outline follows its first session_start."""
    sink = FileSink(out, positions=positions)
    pipeline = Pipeline(
        sink, source="replay:export", outlines=outlines, background_outlines=False
    )

    def stamped() -> Iterator[dict]:
        for line in lines:
            try:
                sink.at = parse_utc(line["recv"])
            except (KeyError, TypeError, ValueError):
                pass
            yield line

    replay(stamped(), pipeline, speed=0)
    return sink


def _int(value: Any) -> int | None:
    try:
        return int(value)
    except (TypeError, ValueError):
        return None


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    sub = parser.add_subparsers(dest="source", required=True)
    f = sub.add_parser("file", help="replay a capture file")
    f.add_argument("path")
    a = sub.add_parser(
        "archive", help="download a past session from F1's archive and replay it"
    )
    a.add_argument("year", type=int)
    a.add_argument("event", help='e.g. "São Paulo Grand Prix"')
    a.add_argument("session", help='e.g. Race, Qualifying, "Practice 1"')
    a.add_argument("--save", help="also write the download to this capture file")
    a.add_argument("--download-only", action="store_true")
    a.add_argument(
        "--skip",
        action="append",
        default=[],
        choices=OPTIONAL_TOPICS,
        metavar="TOPIC",
        help="leave out an optional topic (repeatable), e.g. --skip CarData.z; "
        f"optional: {', '.join(OPTIONAL_TOPICS)}",
    )
    # Every topic is downloaded now; accepted so old commands still work.
    a.add_argument("--all-topics", action="store_true", help=argparse.SUPPRESS)
    e = sub.add_parser(
        "export", help="shape a capture into contract messages (no backend needed)"
    )
    e.add_argument("path")
    e.add_argument("out", help="contract messages, one JSON envelope per line")
    e.add_argument(
        "--no-positions",
        action="store_true",
        help="leave out car_positions (much smaller; the backtest doesn't need them)",
    )
    for p in (f, a):
        p.add_argument(
            "--speed", type=float, default=10.0, help="1 = real time, 0 = no waiting"
        )
        p.add_argument(
            "--from-lap",
            type=int,
            default=1,
            help="send frames before this lap without waiting",
        )
        p.add_argument(
            "--url",
            default=os.environ.get("BACKEND_WS_URL", "ws://localhost:3000/ingest"),
        )
    args = parser.parse_args(argv)

    logging.basicConfig(
        level=os.environ.get("LOG_LEVEL", "INFO").upper(),
        format="%(asctime)s [%(levelname)s] %(message)s",
        handlers=[logging.StreamHandler(sys.stdout)],
    )

    if args.source == "export":
        with open(args.out, "w", encoding="utf-8") as out:
            sink = export_messages(
                read_capture(args.path),
                out,
                positions=not args.no_positions,
                outlines=track_outline.from_env(),
            )
        logger.info(f"Wrote {sink.seq} messages to {args.out}: {dict(sink.stats)}")
        return 0

    if args.source == "archive":
        lines: Iterable[dict] = download_archive(
            args.year, args.event, args.session, skip=args.skip
        )
        if args.save:
            save_capture(lines, args.save)
            logger.info(f"Saved {len(lines)} frames to {args.save}")
        if args.download_only:
            return 0
    else:
        lines = read_capture(args.path)

    link = BackendLink(args.url)
    link.start()
    # Connected first, so a session change in the file waits for the old
    # session's updates to go out under it (BackendLink.set_session).
    if not link.connected.wait(30):
        logger.error(f"Backend at {args.url} not reachable")
        link.stop()
        return 1

    def backpressure() -> None:
        # The link's queue drops the oldest update when full, which is
        # right live (newest wins) and wrong for a replay of a file: wait
        # for it instead, so --speed 0 sends every frame.
        while link.pending() > REPLAY_MAX_PENDING and link.connected.is_set():
            time.sleep(0.005)

    pipeline = Pipeline(
        link, source=f"replay:{args.source}", outlines=track_outline.from_env()
    )
    started = time.monotonic()
    fed = replay(
        lines,
        pipeline,
        speed=args.speed,
        from_lap=args.from_lap,
        backpressure=backpressure,
    )
    logger.info(
        f"Fed {fed} frames in {time.monotonic() - started:.0f}s; waiting for the backend to ack"
    )
    drained = link.wait_drained(timeout=60)
    link.stop()
    logger.info(f"Done. pipeline={dict(pipeline.stats)} link={dict(link.stats)}")
    return 0 if drained else 1


if __name__ == "__main__":
    sys.exit(main())
