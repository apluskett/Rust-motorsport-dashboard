"""Send shaped messages to the Rust backend's /ingest WebSocket.

The F1 side must never wait on the backend. Callers hand payloads to
``submit_timing`` / ``set_session``, which only touch a bounded queue and
return at once; a worker thread owns the socket. If the backend is slow or
down, the queue fills and the *oldest* updates are dropped (newer timing data
supersedes older), counted in ``stats``.

Per the contract (Project-Manual/DATA_CONTRACT.md):
- ``seq`` starts at 1 on every new connection.
- ``session_start`` goes first on every connection, before any
  ``timing_update``, and again whenever the session changes.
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
        self._inflight: dict | None = None  # a timing payload sent but not answered
        self._stop = threading.Event()
        self._thread: threading.Thread | None = None
        self.stats: Counter[str] = Counter()
        self.connected = threading.Event()

    # --- Producer side (any thread; never blocks) --------------------------

    def set_session(self, payload: dict) -> None:
        """The current session. Sent first on every connection, and right away
        on the current one when it changes."""
        with self._lock:
            self._session = payload
            self._session_version += 1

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

            def send(kind: str, payload: dict) -> None:
                nonlocal seq
                seq += 1
                ws.send(json.dumps(envelope(kind, seq, payload)))
                self._read_reply(ws, seq, kind)

            while not self._stop.is_set():
                with self._lock:
                    session, version = self._session, self._session_version
                if session is not None and version != sent_version:
                    send("session_start", session)
                    sent_version = version

                if self._inflight is None:
                    try:
                        self._inflight = self._queue.get(timeout=self.heartbeat_s)
                    except queue.Empty:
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
