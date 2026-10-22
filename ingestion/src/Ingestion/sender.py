import asyncio
import json
from pathlib import Path

import websockets

EXAMPLES = Path(__file__).parents[3] / "contracts" / "examples"
SESSION = EXAMPLES / "session_start.json"
TIMING = EXAMPLES / "timing_update.json"


async def main():
    async with websockets.connect("ws://localhost:3369/ingest") as ws:
        for path in (SESSION, TIMING):
            message = json.loads(path.read_text())
            await ws.send(json.dumps(message))
            print(f"{path.name} -> {await ws.recv()}")


if __name__ == "__main__":
    asyncio.run(main())