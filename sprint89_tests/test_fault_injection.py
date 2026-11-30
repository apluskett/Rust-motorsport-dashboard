import asyncio
import json
import urllib.request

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
    payload = json.dumps({
        "scenario": scenario,
        "drivers": 20,
    }).encode("utf-8")

    request = urllib.request.Request(
        f"{TRAINING_URL}/generate",
        data=payload,
        headers={"Content-Type": "application/json"},
        method="POST",
    )

    with urllib.request.urlopen(request, timeout=10) as response:
        messages = json.load(response)["messages"]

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

    assert errors == 0, f"{scenario}: {errors} errors"
    assert acks + nacks == len(messages), (
        f"{scenario}: missing responses"
    )
    assert healthy, f"{scenario}: backend unhealthy"

    if scenario in ("invalid_driver_number", "invalid_lap_time"):
        assert nacks >= 1, f"{scenario}: expected rejection"

    print(f"PASS: {scenario}")


async def main():
    failures = 0

    for scenario in SCENARIOS:
        try:
            await test_scenario(scenario)
        except Exception as exc:
            failures += 1
            print(f"\nScenario {scenario} failed: {exc}")

    if failures:
        raise SystemExit(f"{failures} scenario(s) failed")


if __name__ == "__main__":
    asyncio.run(main())
