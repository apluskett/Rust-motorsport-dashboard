import asyncio
import websockets


async def main():
    async with websockets.connect("ws://localhost:3369/ingest") as ws:
        await ws.send("hello from python")

if __name__ == "__main__":
    asyncio.run(main())