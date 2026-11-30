import logging
import os
import sys
import threading
import time
from typing import Any

import requests
import track_outline
from backend_link import BackendLink
from capture import CaptureWriter
from fastf1.exceptions import F1AuthError
from fastf1.internals.f1account import get_token, token_manager
from pipeline import Pipeline
from signalr_hooks import observe_all_incoming, start_client_pings
from signalrcore.hub_connection_builder import HubConnectionBuilder
from supervisor import (
    Activity,
    Deadman,
    RunResult,
    Stats,
    TimedOut,
    format_summary,
    run_with_timeout,
    stop_with_timeout,
    supervise,
    watch,
)

# --- Tunables -------------------------------------------------------------
# Nothing at all from the server (data *or* pings) for this long => dead.
# F1 pings about every 15 s, so 45 s is about three missed pings.
STALE_AFTER_S = 45
# Main loop made no progress for this long => exit and let Docker restart us.
DEADMAN_S = 300
SUMMARY_EVERY_S = 30
# More threads than this means abandoned connections are piling up.
MAX_THREADS = 200

NEGOTIATE_TIMEOUT = (5, 15)  # (connect, read) seconds
TOKEN_TIMEOUT_S = 30
# While connected WITHOUT auth, look for a usable token this often. A sign-in
# that outlived TOKEN_TIMEOUT_S keeps running in the background and caches its
# token when it finishes; once it does, we rebuild once to connect with auth.
AUTH_RECHECK_S = 15
START_TIMEOUT_S = 30
STOP_TIMEOUT_S = 5

# Compressed topics the pipeline uses; other .z topics are only counted.
PIPELINE_Z_TOPICS = {"Position.z"}

TOPICS = [
    "Heartbeat",
    "SessionInfo",
    "SessionData",
    "DriverList",
    "ExtrapolatedClock",
    "TeamRadio",
    "TimingData",
    "TimingAppData",
    "TimingStats",
    "WeatherData",
    "TrackStatus",
    "RaceControlMessages",
    "TopThree",
    "LapCount",
    "CarData.z",
    "Position.z",
]

BASE_HEADERS = {
    "User-Agent": "BestHTTP",
    "Accept-Encoding": "gzip, identity",
}

# --- Logging: stdout only (Docker collects and rotates it) ----------------
logging.basicConfig(
    level=os.environ.get("LOG_LEVEL", "INFO").upper(),
    format="%(asctime)s [%(levelname)s] %(message)s",
    handlers=[logging.StreamHandler(sys.stdout)],
)
logger = logging.getLogger(__name__)
# signalrcore logs every ping at DEBUG, which buried the real error on 2026-10-31.
logging.getLogger("SignalRCoreClient").setLevel(logging.WARNING)

stats = Stats()
# Set in main(). None in tests and when CAPTURE=0.
capture: CaptureWriter | None = None
# Set in main(). None in tests and when BACKEND_WS_URL is empty.
link: BackendLink | None = None
pipeline: Pipeline | None = None


def _preview(obj, n: int = 120) -> str:
    text = str(obj)
    return text if len(text) <= n else text[:n] + "..."


def on_message(message):
    """Handler for live "feed" frames: record raw, then process."""
    if capture is not None and message:
        capture.feed(message)  # raw, before any processing
    process_message(message)


def process_message(message):
    try:
        if not message or len(message) < 2:
            return

        topic, payload = message[0], message[1]
        stats.topic(topic)

        # Compressed topics. Position.z feeds the track map; the pipeline
        # decodes it (shaping.decode_z). Nothing uses CarData.z yet.
        # Position.z used to be dropped here, so the live map never moved
        # (replays worked: replay.py feeds the pipeline directly).
        if topic.endswith(".z") and topic not in PIPELINE_Z_TOPICS:
            return

        logger.debug(f"[data] {topic}: {_preview(payload)}")

        if pipeline is not None:
            # Shapes and queues; never blocks on the backend (see backend_link.py).
            timestamp = (
                message[2] if len(message) > 2 and isinstance(message[2], str) else None
            )
            pipeline.frame(topic, payload, timestamp)

    except Exception as e:  # noqa: BLE001 - the SignalR handler must never raise
        logger.error(f"Unexpected error handling message: {_preview(message)} — {e}")


# Whether the current connection was built with a token. Set by get_f1_connection.
_connected_with_auth = False


def _sign_in_in_progress() -> bool:
    """True while an earlier get_token() that timed out is still running."""
    return any(
        t.name == "timeout:get_token" and t.is_alive() for t in threading.enumerate()
    )


def _stored_token() -> str | None:
    """A valid cached token, without signing in (no network, can't hang)."""
    try:
        token = token_manager.get_stored()
    except Exception:  # noqa: BLE001 - a broken token cache just means "no token"
        return None
    if token is not None and token.is_valid():
        return token.value
    return None


def auth_upgrade_available() -> bool:
    """Connected without auth, but a valid token now exists."""
    return not _connected_with_auth and _stored_token() is not None


def _fetch_token() -> str | None:
    if _sign_in_in_progress():
        # Don't start a second sign-in on top of the first. The auth recheck in
        # run_once will pick up its token once it finishes.
        logger.warning(
            "Earlier F1 sign-in still running; connecting WITHOUT auth for now"
        )
        return None
    try:
        return run_with_timeout(lambda: get_token().value, TOKEN_TIMEOUT_S, "get_token")
    except F1AuthError as exc:
        logger.error(f"F1 auth failed; connecting WITHOUT auth: {exc}")
    except TimedOut as exc:
        logger.error(f"F1 token fetch hung; connecting WITHOUT auth: {exc}")
    return None


def get_f1_connection():
    global _connected_with_auth
    session = requests.Session()
    session.headers.update(BASE_HEADERS)

    token = _fetch_token()
    _connected_with_auth = bool(token)
    if token:
        session.headers.update({"Authorization": f"Bearer {token}"})
        logger.info("Using F1 account token (authenticated connection)")
    else:
        logger.warning(
            f"No F1 token: some topics may be missing; rechecking every {AUTH_RECHECK_S}s"
        )

    negotiate_url = "https://livetiming.formula1.com/signalrcore/negotiate"
    params = {"clientProtocol": "1.5"}

    res = session.post(negotiate_url, params=params, timeout=NEGOTIATE_TIMEOUT)
    res.raise_for_status()

    cookies_dict = session.cookies.get_dict()
    cookie_header_value = "; ".join([f"{k}={v}" for k, v in cookies_dict.items()])

    headers_dict = dict(session.headers)
    if cookie_header_value:
        headers_dict["Cookie"] = cookie_header_value

    # Mixed value types: a headers dict and, with auth, a token callable.
    options: dict[str, Any] = {"headers": headers_dict}
    if token:
        # Reuse the token fetched above: a fresh fetch inside start() could
        # block, and each rebuild gets a new token anyway. Only set the key when
        # there is a token: signalrcore rejects access_token_factory=None.
        options["access_token_factory"] = lambda: token

    connection = (
        HubConnectionBuilder()
        .with_url("https://livetiming.formula1.com/signalrcore", options=options)
        # No .with_automatic_reconnect(): signalrcore 1.0.2's reconnect path can
        # get stuck forever. supervisor.py rebuilds the whole connection instead.
        .build()
    )

    return connection


def _hard_exit(reason: str) -> None:
    logger.critical(f"{reason}; exiting for a clean restart")
    logging.shutdown()
    os._exit(1)


def run_once(
    get_connection_fn=get_f1_connection,
    heartbeat=None,
    upgrade_available=None,
) -> RunResult:
    """Build one connection, run it until it closes or goes quiet, then tear it down.

    Also ends the run (reason "auth_upgrade") when the connection has no auth
    but a token has since become available, so the rebuild can use it.
    """
    activity = Activity()
    closed = {"flag": False}
    upgrade = {"flag": False}
    check_upgrade = upgrade_available or auth_upgrade_available
    beat = heartbeat or (lambda: None)

    try:
        connection = get_connection_fn()
    except Exception as e:  # noqa: BLE001 - any setup failure => rebuild
        logger.error(f"Failed to initialize connection: {e}")
        return RunResult("failed_to_start", received_data=False)

    # Every frame from the server, server pings included, proves the link is alive.
    def on_frame(_messages):
        activity.touch()
        stats.frame()

    observe_all_incoming(connection, on_frame)

    def on_subscribe_result(result):
        logger.info("Subscribe snapshot received, processing initial state...")
        if capture is not None and result.result:
            capture.snapshot(result.result)
        if result.result:
            # Already captured as one "snapshot" line; don't record it again.
            for topic in result.result:
                stats.topic(topic)
            if pipeline is not None:
                try:
                    pipeline.snapshot(result.result)
                except Exception as e:  # noqa: BLE001 - a bad snapshot must not end the run
                    logger.error(f"Failed to process subscribe snapshot: {e}")

    def on_open():
        logger.info("Connected! Subscribing to topics...")
        try:
            start_client_pings(connection)
        except Exception as e:  # noqa: BLE001 - pings are best-effort; watchdog still protects us
            # The watchdog still protects us; F1 may just drop us sooner.
            logger.error(f"Could not start client keep-alive pings: {e}")
        connection.send("Subscribe", [TOPICS], on_subscribe_result)

    def on_close():
        logger.warning("Connection closed.")
        closed["flag"] = True

    connection.on_open(on_open)
    connection.on_close(on_close)
    connection.on_error(lambda data: logger.error(f"SignalR Error: {data}"))
    connection.on("feed", on_message)

    logger.info("Connecting to F1 Live Timing Hub...")
    try:
        started = run_with_timeout(
            connection.start, START_TIMEOUT_S, "connection.start"
        )
    except Exception as e:  # noqa: BLE001 - any start failure => rebuild
        logger.error(f"Connection start failed: {e}")
        stop_with_timeout(connection, STOP_TIMEOUT_S)
        return RunResult("failed_to_start", received_data=False)
    if started is False:
        logger.error("Connection start returned False")
        stop_with_timeout(connection, STOP_TIMEOUT_S)
        return RunResult("failed_to_start", received_data=False)

    next_summary = {"at": time.monotonic() + SUMMARY_EVERY_S}
    next_auth_check = {"at": time.monotonic() + AUTH_RECHECK_S}

    def on_tick():
        beat()
        now = time.monotonic()
        if now >= next_auth_check["at"]:
            next_auth_check["at"] = now + AUTH_RECHECK_S
            try:
                upgrade["flag"] = check_upgrade()
            except Exception as e:  # noqa: BLE001 - a failed check must not end a working run
                logger.error(f"Auth recheck failed: {e}")
        if now >= next_summary["at"]:
            next_summary["at"] = now + SUMMARY_EVERY_S
            frames, topics = stats.take()
            threads = threading.active_count()
            logger.info(format_summary(frames, topics, now - activity.last, threads))
            if link is not None:
                logger.info(f"[link] pending={link.pending()} {dict(link.stats)}")
            if threads > MAX_THREADS:
                _hard_exit(f"{threads} threads alive (max {MAX_THREADS})")

    reason = watch(
        lambda: closed["flag"] or upgrade["flag"],
        activity,
        STALE_AFTER_S,
        on_tick=on_tick,
    )
    if upgrade["flag"] and not closed["flag"]:
        reason = "auth_upgrade"
        logger.warning("F1 token now available; rebuilding to connect with auth")
    elif reason == "stale":
        logger.error(
            f"Nothing from the server (no data, no pings) for {STALE_AFTER_S}s; "
            "rebuilding connection"
        )
    stop_with_timeout(connection, STOP_TIMEOUT_S)
    return RunResult(reason, received_data=activity.received_any)


def main():
    global capture, link, pipeline
    if os.environ.get("CAPTURE", "1") != "0":
        capture = CaptureWriter(os.environ.get("CAPTURE_DIR", "captures"))
    backend_url = os.environ.get("BACKEND_WS_URL", "ws://localhost:3000/ingest")
    if backend_url:
        link = BackendLink(backend_url)
        link.start()
        # The circuit's track map, from F1's archive (track_outline.py).
        pipeline = Pipeline(link, outlines=track_outline.from_env())
    else:
        logger.warning(
            "BACKEND_WS_URL is empty; capturing only, not sending to the backend"
        )
    shape_port = os.environ.get("SHAPE_PORT", "")
    if shape_port:
        # Historic mode's raw-capture uploads (shape_server.py). Its own
        # thread and FeedState per request; never touches the live pipeline.
        import shape_server

        shape_server.start(int(shape_port))
    deadman = Deadman(timeout=DEADMAN_S)
    deadman.start()
    supervise(lambda: run_once(heartbeat=deadman.beat), heartbeat=deadman.beat)


if __name__ == "__main__":
    main()
