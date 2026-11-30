import asyncio
import json
import os
from pathlib import Path

import websockets

EXAMPLES = Path(__file__).parents[3] / "contracts" / "examples"
SESSION = EXAMPLES / "session_start.json"
TIMING = EXAMPLES / "timing_update.json"

BACKEND_WS_URL = os.environ.get("BACKEND_WS_URL", "ws://localhost:3000/ingest")


async def main():
    async with websockets.connect(BACKEND_WS_URL) as ws:
        for path in (SESSION, TIMING):
            message = json.loads(path.read_text())
            await ws.send(json.dumps(message))
            print(f"{path.name} -> {await ws.recv()}")


if __name__ == "__main__":
    asyncio.run(main())
