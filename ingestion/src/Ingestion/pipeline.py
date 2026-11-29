"""F1 frames in, contract messages out: the glue between a frame source
(the live SignalR client, or a replay) and the backend link.

Both sources call the same two methods, so a replay exercises exactly the
code that runs on a race weekend.
"""

from __future__ import annotations

import logging
import threading
from collections import Counter
from datetime import UTC, datetime
from typing import Any, Protocol

from shaping import (
    DEFAULT_SOURCE,
    FeedState,
    LapEvent,
    ShapeError,
    parse_utc,
    race_control_messages,
    shape_car_positions,
    shape_race_control,
    shape_session_start,
    shape_timing_update,
    shape_track_status,
    shape_weather,
)
from track_outline import TrackOutlines, circuit_key

logger = logging.getLogger(__name__)

# A change to any of these may change the session_start payload
# (SessionData carries the session status).
_SESSION_TOPICS = ("SessionInfo", "DriverList", "LapCount", "SessionData")


class Sink(Protocol):
    def set_session(self, payload: dict) -> None: ...
    def submit_timing(self, payload: dict) -> None: ...
    def submit_track_status(self, payload: dict) -> None: ...
    def submit_positions(self, payload: dict) -> None: ...
    def submit_race_control(self, payload: dict) -> None: ...
    def set_weather(self, payload: dict) -> None: ...
    def set_track_outline(self, payload: dict) -> None: ...


class Pipeline:
    def __init__(
        self,
        sink: Sink,
        source: str = DEFAULT_SOURCE,
        outlines: TrackOutlines | None = None,
        background_outlines: bool = True,
    ):
        """outlines: where the circuit's track map comes from (None: no
        outline is sent, and the dashboard learns the map from positions).
        background_outlines: look it up off this thread, so a download
        never holds up the live feed; a file export waits for it instead,
        so the outline sits right after the session_start."""
        self.sink = sink
        self.source = source
        self.outlines = outlines
        self.background_outlines = background_outlines
        self._outline_for: tuple | None = None
        self.state = FeedState()
        self.stats: Counter[str] = Counter()
        self._session_key: tuple | None = None
        self._session_error: str | None = None
        self._track_status: str | None = None
        self._weather: dict | None = None
        # Newest F1 timestamp seen on any frame: F1's own clock.
        self._clock: datetime | None = None

    def snapshot(self, snapshot: dict) -> None:
        """The Subscribe snapshot: full state for every topic."""
        changed = self.state.apply_snapshot(snapshot)
        at = self._snapshot_time(snapshot)
        self._update_session()
        if "TrackStatus" in snapshot:
            self._update_track_status(at)
        if "WeatherData" in snapshot:
            self._update_weather(at)
        self._send_race_control(snapshot.get("RaceControlMessages"))
        self._emit(changed, at)

    def _snapshot_time(self, snapshot: dict) -> str | None:
        """When the snapshot is from, on F1's clock. Its entries carry no
        times, and the wall clock runs about 2 s ahead of F1's timestamps
        (the feed's own delay). Stamped with the wall clock, a reconnect's
        snapshot looked newer than the frames after it, and the backend
        nacked each car's next update as older than the stored one. F1's
        clock here is the snapshot's Heartbeat or the newest frame time
        seen, whichever is later; with neither, the wall clock (None)."""
        times = [self._clock] if self._clock else []
        heartbeat = snapshot.get("Heartbeat")
        utc = heartbeat.get("Utc") if isinstance(heartbeat, dict) else None
        if isinstance(utc, str):
            try:
                times.append(parse_utc(utc))
            except ShapeError:
                pass
        return max(times).isoformat() if times else None

    def frame(self, topic: str, payload: Any, timestamp: str | None = None) -> None:
        """One feed frame. timestamp is F1's, if the frame carried one."""
        if isinstance(timestamp, str):
            try:
                at = parse_utc(timestamp)
            except ShapeError:
                at = None
            if at is not None and (self._clock is None or at > self._clock):
                self._clock = at
        if topic == "Position.z":
            self._send_positions(payload)
            return
        session_before = self.state.session_key()
        changed = self.state.apply(topic, payload)
        if self.state.session_key() != session_before and session_before is not None:
            # FeedState dropped the old session's timing; forget what we
            # last sent so the new session's flag state goes out even if it
            # matches (the backend clears flags on a new session).
            logger.info(
                f"Feed moved to a new session ({session_before} -> "
                f"{self.state.session_key()}); cleared timing state"
            )
            self._track_status = None
            self._weather = None
        if topic in _SESSION_TOPICS:
            self._update_session()
        elif topic == "TrackStatus":
            self._update_track_status(timestamp)
        elif topic == "WeatherData":
            self._update_weather(timestamp)
        elif topic == "RaceControlMessages":
            self._send_race_control(payload)
        self._emit(changed, timestamp)

    def _update_session(self) -> None:
        try:
            payload = shape_session_start(self.state, self.source)
        except ShapeError as e:
            if str(e) != self._session_error:  # log each new reason once
                self._session_error = str(e)
                logger.info(f"No session_start yet: {e}")
            return
        self._session_error = None
        # DriverList changes every time the running order does (its "Line"
        # field); only resend when something the backend stores changes.
        key = (
            payload["season"],
            payload["event_name"],
            payload["session_type"],
            payload["total_laps"],
            payload["status"],
            tuple(sorted(d["driver_number"] for d in payload["drivers"])),
        )
        if key != self._session_key:
            self._session_key = key
            logger.info(
                f"Session: {payload['season']} {payload['event_name']} "
                f"{payload['session_type']}, {len(payload['drivers'])} drivers, "
                f"total_laps={payload['total_laps']}, status={payload['status']}"
            )
            self.sink.set_session(payload)
            self._request_outline(payload)

    def _request_outline(self, session: dict) -> None:
        """Look up the circuit's outline once per event (every session of a
        weekend is the same circuit) and hand it to the sink."""
        if self.outlines is None:
            return
        want = (session["season"], session["event_name"])
        if want == self._outline_for:
            return
        self._outline_for = want
        key = circuit_key(self.state.topic("SessionInfo"))
        outlines = self.outlines

        def work() -> None:
            found = outlines.lookup(
                *want, circuit_key=key, circuit=session.get("circuit")
            )
            # Dropped if the feed moved to another event meanwhile.
            if found is not None and self._outline_for == want:
                self.stats["track_outline"] += 1
                self.sink.set_track_outline(found)

        if self.background_outlines:
            threading.Thread(target=work, name="track-outline", daemon=True).start()
        else:
            work()

    def _update_track_status(self, timestamp: str | None) -> None:
        """Send a track_status when the flag state actually changes."""
        try:
            payload = shape_track_status(self.state, timestamp or datetime.now(UTC))
        except ShapeError as e:
            self.stats["shape_errors"] += 1
            logger.warning(f"[DROPPED] track status: {e}")
            return
        if payload["status"] == self._track_status:
            return
        self._track_status = payload["status"]
        logger.info(f"Track status: {payload['status']} at {payload['recorded_at']}")
        self.stats["track_status"] += 1
        self.sink.submit_track_status(payload)

    def _update_weather(self, timestamp: str | None) -> None:
        """Send a weather reading when it changes (WeatherData resends the
        same values every minute)."""
        if self._session_key is None:
            return
        try:
            payload = shape_weather(self.state, timestamp or datetime.now(UTC))
        except ShapeError as e:
            logger.debug(f"[DROPPED] weather: {e}")
            return
        reading = {k: v for k, v in payload.items() if k != "recorded_at"}
        if reading == self._weather:
            return
        self._weather = reading
        self.stats["weather"] += 1
        self.sink.set_weather(payload)

    def _send_race_control(self, payload: Any) -> None:
        """Race control's flag messages (others aren't sent yet)."""
        if self._session_key is None:
            return
        for message in race_control_messages(payload):
            try:
                shaped = shape_race_control(message)
            except ShapeError as e:
                self.stats["shape_errors"] += 1
                logger.warning(f"[DROPPED] race control: {e}")
                continue
            if shaped is not None:
                self.stats["race_control"] += 1
                self.sink.submit_race_control(shaped)

    def _send_positions(self, payload: Any) -> None:
        """Car X/Y for the track map. Only once the session has started:
        the backend has no cars to place before then."""
        if self._session_key is None:
            return
        try:
            shaped = shape_car_positions(payload)
        except ShapeError as e:
            self.stats["shape_errors"] += 1
            logger.debug(f"[DROPPED] car positions: {e}")
            return
        self.stats["car_positions"] += 1
        self.sink.submit_positions(shaped)

    def _emit(self, changed: dict[int, LapEvent], timestamp: str | None) -> None:
        if not changed:
            return
        recorded_at: str | datetime = timestamp or datetime.now(UTC)
        for number, event in changed.items():
            try:
                payload = shape_timing_update(self.state, number, event, recorded_at)
            except ShapeError as e:
                self.stats["shape_errors"] += 1
                logger.warning(f"[DROPPED] driver {number}: {e}")
                continue
            self.stats["timing_updates"] += 1
            self.sink.submit_timing(payload)
