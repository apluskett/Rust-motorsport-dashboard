"""Send shaped messages to the Rust backend's /ingest WebSocket.

The F1 side must never wait on the backend. Callers hand payloads to
``submit_timing`` / ``set_session``, which only touch a bounded queue and
return at once; a worker thread owns the socket. If the backend is slow or
down, the queue fills and the *oldest* updates are dropped (newer timing data
supersedes older), counted in ``stats``.

``submit_track_status`` is kept apart from that queue. Flag changes are rare
(about ten a race) and each one matters: losing a safety-car start would let
neutralised laps count as race pace. So the session's whole track-status
history is kept and sent in full on every connection, after
``session_start``; the backend treats a repeat as the same change.

``submit_positions`` is also apart from the queue: car position samples
collect in a short buffer and go out together in the next
``car_positions`` message, so they never crowd out timing data. If the
backend falls behind, only the newest ``MAX_POSITION_SAMPLES`` are kept.

Per the contract (Project-Manual/DATA_CONTRACT.md):
- ``seq`` starts at 1 on every new connection.
- ``session_start`` goes first on every connection, before any
  ``timing_update`` or ``track_status``, and again whenever the session
  changes.
- A ``heartbeat`` goes out after ``heartbeat_s`` with nothing else sent.
- Every message is acked or nacked. A nack is logged and counted; it does not
  stop the link. A message whose reply never arrives is resent on the next
  connection, so a dropped socket loses nothing that was in flight.
"""

from __future__ import annotations

import json
import logging
import queue
import threading
import time
from collections import Counter
from collections.abc import Callable
from typing import Any

from shaping import envelope, heartbeat_payload
from supervisor import Backoff
from websockets.sync.client import connect as ws_connect

logger = logging.getLogger(__name__)


# How long the worker waits for timing data before checking positions again.
POLL_S = 0.05
# Position samples held while the backend is slow or down: about 10 s.
MAX_POSITION_SAMPLES = 40


# How long a session change waits for the old session's queued updates to
# be sent under it (see set_session).
SESSION_DRAIN_S = 10.0


class LinkClosed(Exception):
    """The connection ended; the worker reconnects."""


class BackendLink:
    def __init__(
        self,
        url: str,
        max_queue: int = 10_000,
        heartbeat_s: float = 5.0,
        ack_timeout_s: float = 10.0,
        connect: Callable[..., Any] = ws_connect,
        backoff: Backoff | None = None,
        sleep: Callable[[float], None] = time.sleep,
    ):
        self.url = url
        self.heartbeat_s = heartbeat_s
        self.ack_timeout_s = ack_timeout_s
        self._connect = connect
        self._backoff = backoff or Backoff(base=1, cap=30)
        self._sleep = sleep
        self._queue: queue.Queue[dict] = queue.Queue(maxsize=max_queue)
        self._lock = threading.Lock()
        self._session: dict | None = None
        self._session_version = 0
        self._session_key: tuple | None = None
        # Every track_status this session, oldest first. The epoch changes when
        # the list is cleared for a new session, so a connection that was
        # part-way through the old list starts over.
        self._track: list[dict] = []
        self._track_epoch = 0
        # Race-control flags this session, oldest first; resent on every
        # connection like _track (the backend drops repeats).
        self._race_control: list[dict] = []
        # The newest weather reading, and its version (sent when it changes).
        self._weather: dict | None = None
        self._weather_version = 0
        # The circuit's outline for the track map (track_outline.py), and its
        # version. Sent after every session_start, since a new session or a
        # new connection starts the backend's race afresh. Kept across
        # sessions of the same event: it's the same circuit.
        self._track_outline: dict | None = None
        self._outline_version = 0
        # Car position samples not yet sent, oldest first (see module doc).
        self._positions: list[dict] = []
        self._inflight: dict | None = None  # a timing payload sent but not answered
        self._stop = threading.Event()
        self._thread: threading.Thread | None = None
        self.stats: Counter[str] = Counter()
        self.connected = threading.Event()

    # --- Producer side (any thread; never blocks) --------------------------

    def set_session(self, payload: dict) -> None:
        """The current session. Sent first on every connection, and right away
        on the current one when it changes.

        A *different* session first waits (up to SESSION_DRAIN_S, and only
        while connected) for the updates already queued to be sent: they
        belong to the old session, and the worker sends every update under
        whichever session is current when it gets to it. Live, sessions are
        an hour apart and the queue is empty; a replay at --speed 0 moved
        straight from qualifying to the race, and qualifying's timing went
        out under the race's session_start.
        """
        key = (
            payload.get("season"),
            payload.get("event_name"),
            payload.get("session_type"),
        )
        with self._lock:
            changing = self._session_key is not None and key != self._session_key
        if changing and self.connected.is_set():
            deadline = time.monotonic() + SESSION_DRAIN_S
            while (
                self.pending()
                and self.connected.is_set()
                and time.monotonic() < deadline
            ):
                time.sleep(0.01)
            if self.pending():
                logger.warning(
                    f"Session changed with {self.pending()} updates of the old one unsent"
                )
        with self._lock:
            if self._session_key is not None and key != self._session_key:
                # A different session: the old flag history doesn't apply.
                # (Not on the first session: F1 sends TrackStatus before the
                # driver list, so statuses from before it are this session's.)
                self._track = []
                self._race_control = []
                self._weather = None
                self._track_epoch += 1
                self._positions = []
                if key[:2] != self._session_key[:2]:
                    # Another event: another circuit.
                    self._track_outline = None
            self._session_key = key
            self._session = payload
            self._session_version += 1

    def submit_track_status(self, payload: dict) -> None:
        """A change in the whole-track flag state. Never dropped; see module
        doc. One that arrives before the session is held until it starts."""
        with self._lock:
            self._track.append(payload)

    def submit_race_control(self, payload: dict) -> None:
        """A race-control flag. Kept for the session and resent on every
        connection; never dropped."""
        with self._lock:
            self._race_control.append(payload)

    def set_weather(self, payload: dict) -> None:
        """The newest weather reading; only the latest is kept."""
        with self._lock:
            self._weather = payload
            self._weather_version += 1

    def set_track_outline(self, payload: dict) -> None:
        """The circuit's outline. Any thread (it's looked up off the feed's
        thread); goes out after the current session_start."""
        with self._lock:
            self._track_outline = payload
            self._outline_version += 1

    def submit_positions(self, payload: dict) -> None:
        """Car position samples, sent with the next car_positions message."""
        if self._session is None:
            self.stats["dropped_no_session"] += 1
            return
        with self._lock:
            self._positions.extend(payload["samples"])
            excess = len(self._positions) - MAX_POSITION_SAMPLES
            if excess > 0:
                del self._positions[:excess]
                self.stats["position_samples_dropped"] += excess

    def submit_timing(self, payload: dict) -> None:
        if self._session is None:
            # The backend would nack it (session_not_started); don't bother.
            self.stats["dropped_no_session"] += 1
            return
        while True:
            try:
                self._queue.put_nowait(payload)
                return
            except queue.Full:
                try:
                    self._queue.get_nowait()
                    self.stats["dropped_queue_full"] += 1
                except queue.Empty:
                    pass

    def pending(self) -> int:
        """Updates queued or in flight."""
        return self._queue.qsize() + (1 if self._inflight is not None else 0)

    # --- Lifecycle ----------------------------------------------------------

    def start(self) -> threading.Thread:
        self._thread = threading.Thread(
            target=self.run, name="backend-link", daemon=True
        )
        self._thread.start()
        return self._thread

    def stop(self, timeout: float = 5.0) -> None:
        self._stop.set()
        if self._thread is not None:
            self._thread.join(timeout)

    def wait_drained(self, timeout: float) -> bool:
        """Block until everything submitted has been answered (for replays)."""
        deadline = time.monotonic() + timeout
        while self.pending() and time.monotonic() < deadline:
            time.sleep(0.05)
        return self.pending() == 0

    # --- Worker -------------------------------------------------------------

    def run(self, max_connections: int | None = None) -> None:
        """Connect, send until the connection fails, reconnect with backoff.
        max_connections exists for tests."""
        attempts = 0
        while not self._stop.is_set() and (
            max_connections is None or attempts < max_connections
        ):
            attempts += 1
            try:
                self._run_connection()
            except Exception as e:  # noqa: BLE001 - any failure => reconnect
                self.connected.clear()
                self.stats["reconnects"] += 1
                delay = self._backoff.next()
                logger.warning(f"Backend link down ({e}); reconnecting in {delay:.0f}s")
                self._sleep(delay)

    def _run_connection(self) -> None:
        with self._connect(self.url, open_timeout=10, close_timeout=2) as ws:
            logger.info(f"Connected to backend at {self.url}")
            self.connected.set()
            self._backoff.reset()
            seq = 0
            sent_version = None
            track_epoch, track_sent = None, 0
            race_control_sent, weather_sent = 0, None
            outline_sent: tuple[int, int] | None = None
            last_sent = time.monotonic()

            def send(kind: str, payload: dict) -> None:
                nonlocal seq, last_sent
                seq += 1
                last_sent = time.monotonic()
                ws.send(json.dumps(envelope(kind, seq, payload)))
                self._read_reply(ws, seq, kind)

            while not self._stop.is_set():
                with self._lock:
                    session, version = self._session, self._session_version
                if session is not None and version != sent_version:
                    send("session_start", session)
                    sent_version = version

                if sent_version is not None:
                    with self._lock:
                        if self._track_epoch != track_epoch:
                            track_epoch, track_sent = self._track_epoch, 0
                            race_control_sent, weather_sent = 0, None
                        unsent = self._track[track_sent:]
                        flags = self._race_control[race_control_sent:]
                        weather, weather_version = self._weather, self._weather_version
                    for status in unsent:
                        send("track_status", status)
                        track_sent += 1
                    for flag in flags:
                        send("race_control", flag)
                        race_control_sent += 1
                    if weather is not None and weather_version != weather_sent:
                        send("weather", weather)
                        weather_sent = weather_version
                    with self._lock:
                        outline = self._track_outline
                        outline_at = (sent_version, self._outline_version)
                    if outline is not None and outline_at != outline_sent:
                        send("track_outline", outline)
                        outline_sent = outline_at

                    with self._lock:
                        samples, self._positions = self._positions, []
                    if samples:
                        send("car_positions", {"samples": samples})

                if self._inflight is None:
                    try:
                        # Short wait, so new positions go out promptly.
                        self._inflight = self._queue.get(timeout=POLL_S)
                    except queue.Empty:
                        if time.monotonic() - last_sent >= self.heartbeat_s:
                            send("heartbeat", heartbeat_payload())
                        continue
                if sent_version is None:
                    # No session yet: hold the update until there is one.
                    self._stop.wait(0.1)
                    continue
                send("timing_update", self._inflight)
                self._inflight = None
            self.connected.clear()

    def _read_reply(self, ws, seq: int, kind: str) -> None:
        try:
            raw = ws.recv(timeout=self.ack_timeout_s)
        except TimeoutError as e:
            raise LinkClosed(
                f"no reply to seq {seq} within {self.ack_timeout_s}s"
            ) from e
        try:
            reply = json.loads(raw)
        except (TypeError, ValueError):
            self.stats["bad_replies"] += 1
            logger.error(f"Unreadable reply from backend: {raw!r}")
            return
        if reply.get("type") == "ack" and reply.get("seq") == seq:
            self.stats[f"acked_{kind}"] += 1
        elif reply.get("type") == "nack":
            self.stats[f"nacked_{kind}"] += 1
            logger.warning(f"Backend nacked {kind} seq={seq}: {reply.get('reason')}")
        else:
            self.stats["bad_replies"] += 1
            logger.error(f"Unexpected reply to seq {seq}: {reply!r}")
