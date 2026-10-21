import asyncio
import json
from pathlib import Path

import websockets

MESSAGE = Path(__file__).parents[3] / "contracts" / "examples" / "timing_update.json"


async def main():
    payload = json.loads(MESSAGE.read_text())
    payload["seq"] = "hello"
    async with websockets.connect("ws://localhost:3369/ingest") as ws:
        await ws.send(json.dumps(payload))
        reply = await ws.recv()
        print("server said:", reply)

if __name__ == "__main__":
    asyncio.run(main())
