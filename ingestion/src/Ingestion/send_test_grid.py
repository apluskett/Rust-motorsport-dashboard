"""Send a full 20-car grid to the backend so prediction timings are realistic.

sender.py replays the single-car contract examples, which is enough to prove
the wire format but makes every probability trivially 1.0 and the simulation
roughly 20x cheaper than a real race. Run this instead when measuring the
delivery objective.

    py ingestion/src/Ingestion/send_test_grid.py
"""

import asyncio
import json
import os

import websockets

BACKEND_WS_URL = os.environ.get("BACKEND_WS_URL", "ws://localhost:3000/ingest")

# driver_number, code, full_name, team
GRID = [
    (1, "VER", "Max Verstappen", "Red Bull"),
    (44, "HAM", "Lewis Hamilton", "Ferrari"),
    (16, "LEC", "Charles Leclerc", "Ferrari"),
    (4, "NOR", "Lando Norris", "McLaren"),
    (81, "PIA", "Oscar Piastri", "McLaren"),
    (63, "RUS", "George Russell", "Mercedes"),
    (12, "ANT", "Kimi Antonelli", "Mercedes"),
    (14, "ALO", "Fernando Alonso", "Aston Martin"),
    (18, "STR", "Lance Stroll", "Aston Martin"),
    (10, "GAS", "Pierre Gasly", "Alpine"),
    (7, "DOO", "Jack Doohan", "Alpine"),
    (23, "ALB", "Alexander Albon", "Williams"),
    (55, "SAI", "Carlos Sainz", "Williams"),
    (22, "TSU", "Yuki Tsunoda", "RB"),
    (6, "HAD", "Isack Hadjar", "RB"),
    (27, "HUL", "Nico Hulkenberg", "Sauber"),
    (5, "BOR", "Gabriel Bortoleto", "Sauber"),
    (31, "OCO", "Esteban Ocon", "Haas"),
    (87, "BEA", "Oliver Bearman", "Haas"),
    (30, "LAW", "Liam Lawson", "Red Bull"),
]

COMPOUNDS = ["SOFT", "MEDIUM", "HARD"]

SESSION_START = {
    "v": 1,
    "type": "session_start",
    "seq": 1,
    "sent_at": "2026-11-11T14:00:00.000Z",
    "payload": {
        "season": 2026,
        "event_name": "Grid Load Test",
        "session_type": "R",
        "total_laps": 58,
        "circuit": "Bahrain International Circuit",
        "started_at": "2026-11-11T14:00:00.000Z",
        "source": "synthetic",
        "drivers": [
            {
                "driver_number": number,
                "code": code,
                "full_name": full_name,
                "team": team,
            }
            for number, code, full_name, team in GRID
        ],
    },
}


def timing_update(index, driver):
    """One car on lap 32, spread down the order about 1.2s apart."""
    number, _code, _name, _team = driver

    return {
        "v": 1,
        "type": "timing_update",
        "seq": 1000 + index,
        "sent_at": "2026-11-11T14:22:31.442Z",
        "payload": {
            "driver_number": number,
            "recorded_at": "2026-11-11T14:22:31.201Z",
            "lap_number": 32,
            "position": index + 1,
            "sector": 2,
            "sector_time_ms": 28431,
            # Base pace drifts half a second across the field so the
            # simulation has something to separate the cars with.
            "lap_time_ms": 89_500 + index * 25,
            "gap_to_leader_ms": index * 1_200,
            "compound": COMPOUNDS[index % len(COMPOUNDS)],
            "tyre_age_laps": 8 + (index % 7),
            "pit_in": False,
            "pit_out": False,
        },
    }


async def main():
    async with websockets.connect(BACKEND_WS_URL) as ws:
        await ws.send(json.dumps(SESSION_START))
        print(f"session_start -> {await ws.recv()}")

        for index, driver in enumerate(GRID):
            await ws.send(json.dumps(timing_update(index, driver)))
            response = json.loads(await ws.recv())

            if response.get("type") != "ack":
                print(f"driver {driver[0]} rejected: {response}")

        print(f"sent {len(GRID)} timing updates")


if __name__ == "__main__":
    asyncio.run(main())
