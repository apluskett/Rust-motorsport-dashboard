
import argparse
import json
from copy import deepcopy
from datetime import datetime, timedelta, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HOST = "127.0.0.1"
PORT = 8000
MAX_REQUEST_BYTES = 4096

SCENARIOS = {
    "all_drivers_tie": "All drivers report the same position.",
    "impossible_position_jump": "A driver jumps from P20 to P1.",
    "frozen_positions": "Positions never change across several updates.",
    "duplicate_updates": "The same timing update is repeated.",
    "invalid_driver_number": "A driver number exceeds the contract limit.",
    "invalid_lap_time": "A lap time is negative.",
}


def timestamp(seconds=0):
    value = datetime.now(timezone.utc) + timedelta(seconds=seconds)
    return value.isoformat(timespec="milliseconds").replace("+00:00", "Z")


def timing(driver, position, lap, seconds=0):
    return {
        "driver_number": driver,
        "recorded_at": timestamp(seconds),
        "lap_number": lap,
        "position": position,
        "sector": 1,
        "sector_time_ms": 30000,
        "lap_time_ms": 90000,
        "gap_to_leader_ms": (position - 1) * 1000,
        "compound": "MEDIUM",
        "tyre_age_laps": lap,
        "pit_in": False,
        "pit_out": False,
    }


def message(sequence, kind, payload):
    return {
        "v": 1,
        "type": kind,
        "seq": sequence,
        "sent_at": timestamp(),
        "payload": payload,
    }


def generate(scenario, drivers=20):
    if scenario not in SCENARIOS:
        raise ValueError("Unknown scenario")

    if isinstance(drivers, bool) or not isinstance(drivers, int):
        raise ValueError("drivers must be an integer")

    if not 2 <= drivers <= 20:
        raise ValueError("drivers must be between 2 and 20")

    numbers = list(range(1, drivers + 1))

    # Keep the generated test session compatible with the
    # ingestion-to-backend message contract.
    session = {
        "season": 2026,
        "event_name": f"Fault Injection: {scenario}",
        "session_type": "R",
        "circuit": "Test Circuit",
        "started_at": timestamp(),
        "total_laps": 60,
        "source": "training_server",
        "drivers": [
            {"driver_number": number, "code": f"D{number}"}
            for number in numbers
        ],
    }

    events = [message(1, "session_start", session)]

    def add(payload):
        events.append(message(len(events) + 1, "timing_update", payload))

    if scenario == "all_drivers_tie":
        for number in numbers:
            add(timing(number, 1, 10))

    elif scenario == "impossible_position_jump":
        # Leave P2 available so moving the leader does not create a tie.
        for number in numbers:
            if number != 2:
                add(timing(number, number, 10))

        # Move the leader to the vacant P2.
        add(timing(1, 2, 10, 1))

        # Driver 20 jumps directly from P20 to P1.
        add(timing(drivers, 1, 10, 1))

    elif scenario == "frozen_positions":
        for seconds in range(5):
            for number in numbers:
                add(timing(number, number, 10, seconds))

    elif scenario == "duplicate_updates":
        update = timing(1, 1, 10)
        add(update)
        add(deepcopy(update))
        add(deepcopy(update))

    elif scenario == "invalid_driver_number":
        update = timing(1, 1, 10)
        update["driver_number"] = 250
        add(update)

    elif scenario == "invalid_lap_time":
        update = timing(1, 1, 10)
        update["lap_time_ms"] = -90000
        add(update)

    return {
        "scenario": scenario,
        "description": SCENARIOS[scenario],
        "expected_behavior": (
            "System remains available, rejects or safely handles "
            "invalid data, and records any fallback event."
        ),
        "messages": events,
    }


class Handler(BaseHTTPRequestHandler):
    def respond(self, status, data):
        encoded = json.dumps(data, indent=2).encode("utf-8")

        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(encoded)))
        self.end_headers()
        self.wfile.write(encoded)

    def do_GET(self):
        if self.path == "/health":
            return self.respond(200, {
                "status": "ok",
                "service": "sprint7-training-server",
            })

        if self.path == "/scenarios":
            return self.respond(200, {"scenarios": SCENARIOS})

        self.respond(404, {"error": "Endpoint not found"})

    def do_POST(self):
        if self.path != "/generate":
            return self.respond(404, {
                "error": "Endpoint not found"
            })

        try:
            length = int(self.headers.get("Content-Length", "0"))

            if not 0 < length <= MAX_REQUEST_BYTES:
                return self.respond(413, {
                    "error": "Invalid request size"
                })

            body = json.loads(self.rfile.read(length))
            if not isinstance(body, dict):
                raise ValueError("Request must be a JSON object")

            result = generate(
                body.get("scenario"),
                body.get("drivers", 20),
            )

            print("Generated scenario:", result["scenario"])
            self.respond(200, result)

        except (ValueError, TypeError, json.JSONDecodeError) as error:
            self.respond(400, {"error": str(error)})


if __name__ == "__main__":
    parser = argparse.ArgumentParser(
        description="Sprint 7 fault-injection training server"
    )
    parser.add_argument("--host", default=HOST)
    parser.add_argument("--port", type=int, default=PORT)
    args = parser.parse_args()

    server = ThreadingHTTPServer((args.host, args.port), Handler)

    print(f"Sprint 7 Training Server: http://{args.host}:{args.port}")
    print("Available endpoints: /health, /scenarios, /generate")

    try:
        server.serve_forever()
    except KeyboardInterrupt:
        print("\nStopping training server")
    finally:
        server.server_close()
