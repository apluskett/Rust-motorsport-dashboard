"""Connection supervision: detect dead connections and rebuild them with backoff.

signalrcore's built-in automatic reconnect can wedge (seen 2026-10-31: a 404 on
reconnect, then an AttributeError in deferred_reconnect, then pings failing
forever with on_close never firing). So we don't use it. Instead, each
connection is disposable: watch it, and if it closes or goes quiet, throw it
away and build a fresh one (new negotiate, new cookies, new token).
"""

import logging
import threading
import time
from collections.abc import Callable
from dataclasses import dataclass

logger = logging.getLogger(__name__)


class Backoff:
    """Exponential backoff with a cap. reset() after a healthy connection."""

    def __init__(self, base: float = 5, factor: float = 2, cap: float = 120):
        self.base = base
        self.factor = factor
        self.cap = cap
        self._attempt = 0

    def next(self) -> float:
        delay = min(self.base * (self.factor**self._attempt), self.cap)
        self._attempt += 1
        return delay

    def reset(self) -> None:
        self._attempt = 0


def is_stale(last_msg: float, now: float, threshold: float) -> bool:
    return now - last_msg > threshold


class Activity:
    """Tracks when the last real message arrived on a connection."""

    def __init__(self, clock: Callable[[], float] = time.monotonic):
        self._clock = clock
        self.last = clock()
        self.received_any = False

    def touch(self) -> None:
        self.last = self._clock()
        self.received_any = True


@dataclass
class RunResult:
    reason: str  # "closed" | "stale" | "failed_to_start"
    received_data: bool


def watch(
    is_closed: Callable[[], bool],
    activity: Activity,
    stale_after: float,
    clock: Callable[[], float] = time.monotonic,
    sleep: Callable[[float], None] = time.sleep,
    poll: float = 1.0,
) -> str:
    """Block until the connection closes or goes stale. Returns the reason."""
    while True:
        if is_closed():
            return "closed"
        if is_stale(activity.last, clock(), stale_after):
            return "stale"
        sleep(poll)


def stop_with_timeout(connection, timeout: float = 5.0) -> bool:
    """connection.stop() can hang when the library is wedged; don't let it block us."""
    t = threading.Thread(target=connection.stop, daemon=True)
    t.start()
    t.join(timeout)
    if t.is_alive():
        logger.warning(
            "connection.stop() did not return within %ss; abandoning it", timeout
        )
        return False
    return True


def supervise(
    run_once: Callable[[], RunResult],
    backoff: Backoff | None = None,
    sleep: Callable[[float], None] = time.sleep,
    max_runs: int | None = None,
) -> None:
    """Run connections forever, rebuilding after each one ends.

    max_runs exists for tests; production leaves it as None.
    """
    backoff = backoff or Backoff()
    runs = 0
    while max_runs is None or runs < max_runs:
        result = run_once()
        runs += 1
        if result.received_data:
            backoff.reset()
        delay = backoff.next()
        logger.warning(
            "Connection ended (%s, received_data=%s); rebuilding in %.0fs",
            result.reason,
            result.received_data,
            delay,
        )
        sleep(delay)
