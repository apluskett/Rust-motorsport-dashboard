"""Shape raw F1 captures into contract messages over HTTP, for the backend.

The dashboard's historic mode lets a viewer bring their own race data. A
raw capture (``captures/*.jsonl``: F1's own frames) can only be shaped
here, the one place that understands the F1 feed (see CONVENTIONS.md), so
the backend posts it to this endpoint and replays what comes back:

    POST /shape    body: capture lines    ->  200, one contract envelope per line

Runs on a daemon thread inside the live client's process (started from
fastf1_client.main when SHAPE_PORT is set), so it adds no container. Each
request is shaped in its own FeedState, never the live one, and a bad
upload fails that request only: every error is caught and answered.
"""

from __future__ import annotations

import io
import json
import logging
import threading
from collections.abc import Iterator
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import track_outline
from replay import export_messages

logger = logging.getLogger(__name__)

# Bigger than any race capture so far (a full race with positions is ~40 MB).
MAX_BODY_BYTES = 128 * 1024 * 1024


def _lines(body: bytes) -> Iterator[dict]:
    for raw in body.splitlines():
        if not raw.strip():
            continue
        try:
            line = json.loads(raw)
        except json.JSONDecodeError:
            continue  # same as read_capture: skip a line cut short
        if isinstance(line, dict):
            yield line


# Where uploads' track maps come from (None with TRACK_OUTLINES=off).
_OUTLINES = track_outline.from_env()


def shape(body: bytes) -> tuple[int, str]:
    """(HTTP status, body) for one upload."""
    out = io.StringIO()
    # The outline is cached after the first upload at a circuit.
    sink = export_messages(_lines(body), out, outlines=_OUTLINES)
    if sink.stats["session_start"] == 0:
        return 422, "no session in that capture (is it an F1 capture file?)"
    logger.info(f"Shaped an upload: {dict(sink.stats)}")
    return 200, out.getvalue()


class _Handler(BaseHTTPRequestHandler):
    def do_POST(self) -> None:
        if self.path != "/shape":
            self._reply(404, "not found")
            return
        try:
            length = int(self.headers.get("Content-Length", "0"))
        except ValueError:
            length = -1
        if length <= 0:
            self._reply(400, "empty body")
            return
        if length > MAX_BODY_BYTES:
            self._reply(413, f"capture too large (limit {MAX_BODY_BYTES // 2**20} MB)")
            return
        try:
            status, text = shape(self.rfile.read(length))
        except Exception as e:  # noqa: BLE001 - one bad upload, one failed request
            logger.warning(f"Shaping an upload failed: {e}")
            status, text = 422, f"couldn't shape that capture: {e}"
        self._reply(status, text)

    def _reply(self, status: int, text: str) -> None:
        body = text.encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/x-ndjson; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, format: str, *args) -> None:
        logger.debug("shape server: " + format % args)


def start(port: int, host: str = "0.0.0.0") -> ThreadingHTTPServer:
    """Serve on a daemon thread; returns the server (call .shutdown())."""
    server = ThreadingHTTPServer((host, port), _Handler)
    server.daemon_threads = True
    thread = threading.Thread(
        target=server.serve_forever, name="shape-server", daemon=True
    )
    thread.start()
    logger.info(f"Shaping uploads on http://{host}:{server.server_address[1]}/shape")
    return server
