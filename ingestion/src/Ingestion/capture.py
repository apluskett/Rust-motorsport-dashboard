"""Raw capture: every frame from F1, saved as JSON lines for replay.

One file per UTC day, e.g. captures/2026-11-01.jsonl. Each line is:
  {"recv": "<UTC time we received it>", "kind": "feed" | "snapshot", "msg": <raw>}

"feed" lines hold the raw SignalR feed arguments, e.g. [topic, payload, ts].
"snapshot" lines hold the full Subscribe snapshot ({topic: payload}).
.z payloads are kept compressed, exactly as F1 sent them, so a replay sees
what the live client saw.

Capture must never break ingestion: write errors are logged and swallowed, and
capture switches itself off (loudly) if free disk space gets low.
"""

import json
import logging
import shutil
import threading
from collections.abc import Callable
from datetime import UTC, datetime
from pathlib import Path
from typing import TextIO

logger = logging.getLogger(__name__)


def _utc_now() -> datetime:
    return datetime.now(UTC)


class CaptureWriter:
    def __init__(
        self,
        directory: str | Path,
        min_free_bytes: int = 1_000_000_000,
        check_every: int = 1000,
        now: Callable[[], datetime] = _utc_now,
        disk_free: Callable[[Path], int] | None = None,
    ):
        self.dir = Path(directory)
        self.min_free = min_free_bytes
        self.check_every = check_every
        self._now = now
        self._disk_free = disk_free or (lambda p: shutil.disk_usage(p).free)
        self._lock = threading.Lock()
        self._file = None
        self._day = None
        self._lines = 0
        self._errors = 0
        self.enabled = True
        self.dir.mkdir(parents=True, exist_ok=True)

    @property
    def path(self) -> Path | None:
        return None if self._file is None else Path(self._file.name)

    def feed(self, message) -> None:
        self._write("feed", message)

    def snapshot(self, result: dict) -> None:
        self._write("snapshot", result)

    def _write(self, kind: str, msg) -> None:
        if not self.enabled:
            return
        try:
            now = self._now()
            line = json.dumps(
                {"recv": now.isoformat(), "kind": kind, "msg": msg},
                separators=(",", ":"),
                default=str,
            )
            with self._lock:
                f = self._roll(now)
                f.write(line + "\n")
                self._lines += 1
                if self._lines % self.check_every == 0:
                    self._check_disk()
        except Exception as e:  # noqa: BLE001 - capture must never break ingestion
            self._errors += 1
            if self._errors <= 5 or self._errors % 1000 == 0:
                logger.error(f"Capture write failed ({self._errors} so far): {e}")

    def _roll(self, now: datetime) -> TextIO:
        """Return the open file for now's UTC day, opening a new one if needed."""
        day = now.date().isoformat()
        if day == self._day and self._file is not None:
            return self._file
        if self._file is not None:
            self._file.close()
        path = self.dir / f"{day}.jsonl"
        # Line-buffered: each frame hits the OS as soon as it's written, so a
        # crash loses at most the line in flight.
        f = open(path, "a", buffering=1, encoding="utf-8")  # noqa: SIM115
        self._file = f
        self._day = day
        self._check_disk()
        logger.info(f"Capturing raw frames to {path}")
        return f

    def _check_disk(self) -> None:
        free = self._disk_free(self.dir)
        if free < self.min_free:
            self.enabled = False
            logger.error(
                f"Capture stopped: only {free / 1e9:.2f} GB free in {self.dir} "
                f"(minimum {self.min_free / 1e9:.2f} GB). Live ingestion continues."
            )

    def close(self) -> None:
        with self._lock:
            if self._file is not None:
                self._file.close()
                self._file = None
