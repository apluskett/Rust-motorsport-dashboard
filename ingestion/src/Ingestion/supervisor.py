"""Connection supervision: detect dead connections and rebuild them with backoff.

signalrcore's built-in automatic reconnect can get stuck (seen 2026-10-31: a
404 on reconnect, then an AttributeError in deferred_reconnect, then pings
failing forever with on_close never firing). So we don't use it. Instead, each
connection is disposable: watch it, and if it closes or goes quiet, throw it
away and build a fresh one (new negotiate, new cookies, new token).

Layers, each a backstop for the one before:
  close signals (~1s) -> watchdog (STALE_AFTER_S) -> deadman (os._exit) -> Docker restart
"""

import logging
import os
import threading
import time
from collections import Counter
from collections.abc import Callable
from dataclasses import dataclass
from typing import Any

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
    """Tracks when the last message of any kind (data or ping) arrived."""

    def __init__(self, clock: Callable[[], float] = time.monotonic):
        self._clock = clock
        self.last = clock()
        self.received_any = False

    def touch(self) -> None:
        self.last = self._clock()
        self.received_any = True


class Stats:
    """Counts messages per topic between summary lines. Thread-safe."""

    def __init__(self):
        self._lock = threading.Lock()
        self._topics: Counter[str] = Counter()
        self._frames = 0

    def frame(self) -> None:
        """Any incoming SignalR frame (pings included)."""
        with self._lock:
            self._frames += 1

    def topic(self, name: str) -> None:
        with self._lock:
            self._topics[name] += 1

    def take(self) -> tuple[int, Counter[str]]:
        """Return (frames, topic counts) since the last call, and reset."""
        with self._lock:
            frames, topics = self._frames, self._topics
            self._frames, self._topics = 0, Counter()
        return frames, topics


def format_summary(
    frames: int, topics: Counter[str], idle_s: float, threads: int
) -> str:
    top = ", ".join(f"{t}={n}" for t, n in topics.most_common(6)) or "no data"
    return (
        f"[summary] frames={frames} last_msg={idle_s:.0f}s ago "
        f"threads={threads} topics: {top}"
    )


@dataclass
class RunResult:
    reason: str  # "closed" | "stale" | "failed_to_start" | "error" | "auth_upgrade"
    received_data: bool


def watch(
    is_closed: Callable[[], bool],
    activity: Activity,
    stale_after: float,
    clock: Callable[[], float] = time.monotonic,
    sleep: Callable[[float], None] = time.sleep,
    poll: float = 1.0,
    on_tick: Callable[[], None] | None = None,
) -> str:
    """Block until the connection closes or goes stale. Returns the reason.

    on_tick runs once per poll (deadman heartbeat, summary lines).
    """
    while True:
        if on_tick is not None:
            on_tick()
        if is_closed():
            return "closed"
        if is_stale(activity.last, clock(), stale_after):
            return "stale"
        sleep(poll)


class TimedOut(Exception):
    pass


def run_with_timeout(fn: Callable[[], Any], timeout: float, name: str = "call") -> Any:
    """Run fn in a daemon thread; raise TimedOut if it doesn't finish in time.

    On timeout the thread is abandoned (it can't be killed), which is fine for
    the occasional hung network call. The deadman catches the pathological case.
    """
    box: dict[str, Any] = {}

    def target():
        try:
            box["value"] = fn()
        except BaseException as e:  # noqa: BLE001 - re-raised in caller thread
            box["error"] = e

    t = threading.Thread(target=target, name=f"timeout:{name}", daemon=True)
    t.start()
    t.join(timeout)
    if t.is_alive():
        raise TimedOut(f"{name} did not finish within {timeout}s")
    if "error" in box:
        raise box["error"]
    return box.get("value")


def stop_with_timeout(connection, timeout: float = 5.0) -> bool:
    """connection.stop() can hang when the library is stuck; don't let it block us."""
    try:
        run_with_timeout(connection.stop, timeout, "connection.stop")
    except TimedOut:
        logger.warning(
            "connection.stop() did not return within %ss; abandoning it", timeout
        )
        return False
    except Exception as e:  # noqa: BLE001 - a failed stop must never stop recovery
        logger.warning("connection.stop() raised %r; abandoning it", e)
        return False
    return True


class Deadman:
    """Last-resort exit if the main loop stops making progress.

    The main loop calls beat() regularly. A daemon thread checks; if no beat
    for `timeout` seconds, it logs CRITICAL and calls exit_fn (os._exit(1) in
    production) so Docker's restart policy brings up a fresh process.
    """

    def __init__(
        self,
        timeout: float = 300,
        clock: Callable[[], float] = time.monotonic,
        exit_fn: Callable[[int], None] = os._exit,
    ):
        self.timeout = timeout
        self._clock = clock
        self._exit = exit_fn
        self._last = clock()

    def beat(self) -> None:
        self._last = self._clock()

    def expired(self) -> bool:
        return self._clock() - self._last > self.timeout

    def check(self) -> bool:
        """Exit if expired. Returns True if it fired (only observable in tests)."""
        if self.expired():
            logger.critical(
                "Deadman: main loop made no progress for %ss; exiting for restart",
                self.timeout,
            )
            logging.shutdown()  # flush handlers before the hard exit
            self._exit(1)
            return True
        return False

    def start(self, interval: float = 5.0) -> threading.Thread:
        def loop():
            while not self.check():
                time.sleep(interval)

        t = threading.Thread(target=loop, name="deadman", daemon=True)
        t.start()
        return t


def supervise(
    run_once: Callable[[], RunResult],
    backoff: Backoff | None = None,
    sleep: Callable[[float], None] = time.sleep,
    max_runs: int | None = None,
    heartbeat: Callable[[], None] | None = None,
) -> None:
    """Run connections forever, rebuilding after each one ends.

    Ordinary errors are caught, logged and retried with backoff. Anything that
    escapes (BaseException) ends the process, and Docker restarts it.
    max_runs exists for tests; production leaves it as None.
    """
    backoff = backoff or Backoff()
    beat = heartbeat or (lambda: None)
    runs = 0
    while max_runs is None or runs < max_runs:
        beat()
        try:
            result = run_once()
        except Exception:
            logger.exception("run_once raised; treating as a failed run")
            result = RunResult("error", received_data=False)
        runs += 1
        # A deliberate auth upgrade isn't a failure: rebuild at the base delay.
        if result.received_data or result.reason == "auth_upgrade":
            backoff.reset()
        delay = backoff.next()
        logger.warning(
            "Connection ended (%s, received_data=%s); rebuilding in %.0fs",
            result.reason,
            result.received_data,
            delay,
        )
        beat()
        sleep(delay)
