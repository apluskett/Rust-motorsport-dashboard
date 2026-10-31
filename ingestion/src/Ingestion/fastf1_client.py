import base64
import logging
import zlib

import requests
from fastf1.exceptions import F1AuthError
from fastf1.internals.f1account import get_token
from sanitize import validate_lap_record
from signalrcore.hub_connection_builder import HubConnectionBuilder
from supervisor import Activity, RunResult, stop_with_timeout, supervise, watch

# No data for this long => treat the connection as dead and rebuild it.
STALE_AFTER_S = 60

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

# --- Logging setup: console + file, both from one call ---
logging.basicConfig(
    level=logging.DEBUG,
    format="%(asctime)s [%(levelname)s] %(message)s",
    handlers=[
        logging.StreamHandler(),
        logging.FileHandler("session_log.jsonl"),
    ],
)
logger = logging.getLogger(__name__)
# signalrcore logs every ping at DEBUG, which buried the real error on 2026-10-31.
logging.getLogger("SignalRCoreClient").setLevel(logging.WARNING)


def on_message(message):
    try:
        if not message or len(message) < 2:
            return

        topic, payload = message[0], message[1]

        if topic.endswith(".z"):
            try:
                compressed_bytes = base64.b64decode(payload)
                decompressed_text = zlib.decompress(compressed_bytes, -15).decode(
                    "utf-8"
                )
                logger.debug(f"[DECOMPRESSED] {topic}: {decompressed_text[:100]}...")
            except Exception as e:
                logger.error(f"Failed to decompress {topic}: {e}")
            return

        logger.info(f"[data] {topic}: {payload}")

        if topic == "TimingData":
            if validate_lap_record(payload):
                forward_to_rust(payload)
            else:
                logger.warning(f"[DROPPED] invalid record: {payload}")

    except Exception as e:
        logger.error(f"Unexpected error handling message: {message!r} — {e}")


def forward_to_rust(record: dict):
    # TODO: replace with real transport once Zack's contract lands (HTTP POST? gRPC?)
    logger.info(f"[VALID] would forward: {record}")


def get_f1_connection():
    session = requests.Session()
    session.headers.update(BASE_HEADERS)

    try:
        token = get_token().value
    except F1AuthError as exc:
        logger.warning(f"F1 auth failed, connectiong without auth: {exc}")
        token = None

    if token:
        session.headers.update({"Authorization": f"Bearer {token}"})

    negotiate_url = "https://livetiming.formula1.com/signalrcore/negotiate"
    params = {"clientProtocol": "1.5"}

    res = session.post(negotiate_url, params=params)
    res.raise_for_status()

    cookies_dict = session.cookies.get_dict()
    cookie_header_value = "; ".join([f"{k}={v}" for k, v in cookies_dict.items()])

    headers_dict = dict(session.headers)
    if cookie_header_value:
        headers_dict["Cookie"] = cookie_header_value

    connection = (
        HubConnectionBuilder()
        .with_url(
            "https://livetiming.formula1.com/signalrcore",
            options={
                "headers": headers_dict,
                "access_token_factory": (lambda: get_token().value) if token else None,
            },
        )
        # No .with_automatic_reconnect(): signalrcore 1.0.2's reconnect path can
        # wedge forever. supervisor.py rebuilds the whole connection instead.
        .build()
    )

    return connection


def run_once(get_connection_fn=get_f1_connection) -> RunResult:
    """Build one connection, run it until it closes or goes quiet, then tear it down."""
    activity = Activity()
    closed = {"flag": False}

    try:
        connection = get_connection_fn()
    except Exception as e:
        logger.error(f"Failed to initialize connection: {e}")
        return RunResult("failed_to_start", received_data=False)

    def on_feed(message):
        activity.touch()
        on_message(message)

    def on_subscribe_result(result):
        activity.touch()
        logger.info("Subscribe snapshot received, processing initial state...")
        if result.result:
            for topic, payload in result.result.items():
                on_message([topic, payload])

    def on_close():
        logger.warning("Connection closed.")
        closed["flag"] = True

    connection.on_open(
        lambda: (
            logger.info("Connected! Subscribing to topics..."),
            connection.send("Subscribe", [TOPICS], on_subscribe_result),
        )
    )
    connection.on_close(on_close)
    connection.on_error(lambda data: logger.error(f"SignalR Error: {data}"))
    connection.on("feed", on_feed)

    logger.info("Connecting to F1 Live Timing Hub...")
    try:
        connection.start()
    except Exception as e:
        logger.error(f"Connection start failed: {e}")
        stop_with_timeout(connection)
        return RunResult("failed_to_start", received_data=False)

    reason = watch(lambda: closed["flag"], activity, STALE_AFTER_S)
    if reason == "stale":
        logger.error(f"No data for {STALE_AFTER_S}s; rebuilding connection")
    stop_with_timeout(connection)
    return RunResult(reason, received_data=activity.received_any)


def main():
    supervise(run_once)


if __name__ == "__main__":
    main()
