import asyncio
import json
import urllib.request

import requests
import websockets

TRAINING_URL = "http://127.0.0.1:8000"
BACKEND_WS = "ws://localhost:3100/ingest"
BACKEND_HEALTH = "http://localhost:3100/health"

SCENARIOS = [
    "all_drivers_tie",
    "impossible_position_jump",
    "frozen_positions",
    "duplicate_updates",
    "invalid_driver_number",
    "invalid_lap_time",
]


async def test_scenario(scenario):
    response = requests.post(
        f"{TRAINING_URL}/generate",
        json={"scenario": scenario, "drivers": 20},
        timeout=10,
    )
    response.raise_for_status()
    messages = response.json()["messages"]

    acks = 0
    nacks = 0
    errors = 0

    async with websockets.connect(BACKEND_WS) as ws:
        for message in messages:
            await ws.send(json.dumps(message))

            try:
                reply = json.loads(
                    await asyncio.wait_for(ws.recv(), timeout=10)
                )

                if reply.get("type") == "ack":
                    acks += 1
                elif reply.get("type") == "nack":
                    nacks += 1
                else:
                    errors += 1

            except Exception as exc:
                print("Error:", exc)
                errors += 1
                break

    with urllib.request.urlopen(BACKEND_HEALTH, timeout=5) as response:
        healthy = response.status == 200

    print(f"\nScenario: {scenario}")
    print(f"Messages: {len(messages)}")
    print(f"ACK: {acks} | NACK: {nacks} | Errors: {errors}")
    print(f"Backend healthy: {healthy}")


async def main():
    for scenario in SCENARIOS:
        try:
            await test_scenario(scenario)
        except Exception as exc:
            print(f"\nScenario {scenario} failed: {exc}")


asyncio.run(main())
