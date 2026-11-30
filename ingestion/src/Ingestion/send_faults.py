"""Fault-injection demo: attack the ingest path and watch it stay up.

Sends a small valid session, then five bad messages of different kinds,
then a good one. The point of the demo is what does NOT happen: the
socket is never closed, the backend never restarts, and the dashboard
never goes blank.

Each stage prints what it is about to send and what came back, with a
pause so an audience can follow. Run it with the stack up:

    uv run python src/Ingestion/send_faults.py

Options:
    --pause SECONDS   time between stages (default 3)
    --tie             finish by tying the whole field on P1, so the
                      simulator refuses to publish a prediction
"""

import argparse
import asyncio
import json
import os
from datetime import datetime, timedelta, timezone

import websockets

BACKEND_WS_URL = os.environ.get("BACKEND_WS_URL", "ws://localhost:3000/ingest")

GRID = [
    (1, "VER", "Max Verstappen", "Red Bull"),
    (44, "HAM", "Lewis Hamilton", "Ferrari"),
    (16, "LEC", "Charles Leclerc", "Ferrari"),
]

START = datetime(2026, 11, 29, 14, 0, 0, tzinfo=timezone.utc)


def stamp(seconds: int) -> str:
    return (START + timedelta(seconds=seconds)).isoformat().replace("+00:00", "Z")


def session_start():
    return {
        "v": 1,
        "type": "session_start",
        "seq": 1,
        "sent_at": stamp(0),
        "payload": {
            "season": 2026,
            "event_name": "Fault Injection Demo",
            "session_type": "R",
            "circuit": "Interlagos",
            "started_at": stamp(0),
            "total_laps": 58,
            "source": "synthetic",
            "drivers": [
                {
                    "driver_number": number,
                    "code": code,
                    "full_name": name,
                    "team": team,
                }
                for number, code, name, team in GRID
            ],
        },
    }


def timing(seq, driver_number, position, lap, at_s, **overrides):
    payload = {
        "driver_number": driver_number,
        "recorded_at": stamp(at_s),
        "lap_number": lap,
        "position": position,
        "sector": 2,
        "sector_time_ms": 28_431,
        "lap_time_ms": 89_500 + position * 25,
        "gap_to_leader_ms": (position - 1) * 1_200,
        "compound": "MEDIUM",
        "tyre_age_laps": 9,
        "pit_in": False,
        "pit_out": False,
    }
    payload.update(overrides)

    return {
        "v": 1,
        "type": "timing_update",
        "seq": seq,
        "sent_at": stamp(at_s),
        "payload": payload,
    }


async def send(ws, message, label, expect):
    """Send one message and report what came back against what we expected."""
    print(f"\n--- {label}")
    print(f"    expecting: {expect}")

    await ws.send(message if isinstance(message, str) else json.dumps(message))
    reply = await ws.recv()

    print(f"    got:       {reply}")
    return json.loads(reply)


async def main(pause: float, tie: bool):
    async with websockets.connect(BACKEND_WS_URL) as ws:
        print(f"connected to {BACKEND_WS_URL}")

        # Baseline: a real session the faults will be measured against.
        await send(ws, session_start(), "A valid session starts", "ack")
        await asyncio.sleep(pause)

        for index, (number, _code, _name, _team) in enumerate(GRID):
            await send(
                ws,
                timing(100 + index, number, index + 1, 32, 10 + index),
                f"Valid timing update, car {number} in P{index + 1}",
                "ack",
            )
        await asyncio.sleep(pause)

        # 1. The envelope itself is not JSON.
        await send(
            ws,
            "{ this is not json",
            "FAULT 1: malformed envelope",
            "nack, reason malformed, seq 0 because no sequence is recoverable",
        )
        await asyncio.sleep(pause)

        # 2. A car that is not in this session's roster.
        await send(
            ws,
            timing(201, 99, 4, 32, 20),
            "FAULT 2: timing update for a car that is not in the session",
            "nack, reason unknown_driver_number",
        )
        await asyncio.sleep(pause)

        # 3. Well formed, but a car cannot un-complete a lap.
        await send(
            ws,
            timing(202, 44, 2, 20, 30),
            "FAULT 3: lap count goes backwards, 32 to 20",
            "nack, reason implausible",
        )
        await asyncio.sleep(pause)

        # 4. Well formed, and no pit stop or new lap to explain it.
        await send(
            ws,
            timing(203, 44, 19, 32, 40),
            "FAULT 4: P2 to P19 on the same lap, no pit stop",
            "nack, reason implausible",
        )
        await asyncio.sleep(pause)

        # 5. The same sample again at the same instant. A frozen feed and a
        #    reconnect resending its buffer look identical on the wire, so
        #    this is acked and dropped rather than punished.
        await send(
            ws,
            timing(101, 44, 2, 32, 11),
            "FAULT 5: frozen feed, the same sample repeated",
            "ack, then dropped without a second write",
        )
        await asyncio.sleep(pause)

        # The socket survived all five.
        await send(
            ws,
            timing(300, 44, 2, 33, 60),
            "A valid update, after five bad ones on the same socket",
            "ack, proving the connection was never closed",
        )

        if tie:
            await asyncio.sleep(pause)
            print("\n--- FAULT 6: every car claims P1")
            print("    expecting: acks, but the dashboard refuses to predict")

            for index, (number, _c, _n, _t) in enumerate(GRID):
                await ws.send(json.dumps(timing(400 + index, number, 1, 33, 70 + index)))
                print(f"    car {number} -> {await ws.recv()}")

            print("\n    Each message is individually well formed, so each is")
            print("    acked. The contradiction is only visible across the")
            print("    whole field, so it is caught where the grid is built:")
            print("    the dashboard keeps the live board and says why there")
            print("    is no prediction, instead of showing a fake one.")

        print("\ndone. The backend did not restart and the socket never closed.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pause", type=float, default=3.0)
    parser.add_argument("--tie", action="store_true")
    args = parser.parse_args()

    asyncio.run(main(args.pause, args.tie))
