import base64
import logging
import time
import zlib

import requests
from fastf1.exceptions import F1AuthError
from fastf1.internals.f1account import get_token
from sanitize import validate_lap_record
from signalrcore.hub_connection_builder import HubConnectionBuilder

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
        .with_automatic_reconnect(
            {
                "type": "interval",
                "keep_alive_interval": 10,
                "intervals": [1, 3, 5, 7, 87, 3],
            }
        )
        .build()
    )

    return connection


def start_with_retry(connection, max_attempts=5, delay=5):
    for attempt in range(1, max_attempts + 1):
        try:
            connection.start()
            logger.info(f"Connected on attempt {attempt}")
            return True
        except Exception as e:
            logger.warning(f"Attempt {attempt}/{max_attempts} failed: {e}")
            if attempt < max_attempts:
                time.sleep(delay)
    logger.error("All connection attempts failed.")
    return False


def run_forever_with_prompt(get_connection_fn, max_attempts=5, delay=5):
    while True:
        try:
            connection = get_connection_fn()
        except Exception as e:
            logger.error(f"Failed to initialize connection: {e}")
        else:
            disconnected = {"flag": False}

            def on_close_handler():
                logger.warning("Connection closed.")
                disconnected["flag"] = True

            def on_subscribe_result(result):
                logger.info("Subscribe snapshot received, processing initial state...")
                if result.result:
                    for topic, payload in result.result.items():
                        on_message([topic, payload])

            connection.on_open(
                lambda: (
                    logger.info("Connected! Subscribing to topics..."),
                    connection.send("Subscribe", [TOPICS], on_subscribe_result),
                )
            )
            connection.on_close(on_close_handler)
            connection.on_error(lambda data: logger.error(f"SignalR Error: {data}"))
            connection.on("feed", on_message)

            logger.info("Connecting to F1 Live Timing Hub...")
            if start_with_retry(connection, max_attempts=max_attempts, delay=delay):
                while not disconnected["flag"]:
                    time.sleep(1)
                logger.warning("Lost connection (automatic reconnect exhausted).")

        choice = (
            input("Connection down. Attempt to reconnect? (yes/no): ").strip().lower()
        )
        if choice not in ("y", "yes"):
            logger.info("Giving up on connection.")
            return None
        logger.info("Retrying...")


def main():
    run_forever_with_prompt(get_f1_connection)


if __name__ == "__main__":
    main()
