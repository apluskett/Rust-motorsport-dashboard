# DEMO_SCRIPT.md

Runbook for the final demo. Written to be followed literally under
pressure, because that is when it will be used.

---

## The one thing that will sink this

**There is no live F1 session on a weekday.** The demo runs on a recorded
race, and `captures/` is a Docker volume, not a folder in the repo. If no
capture file is on the demo machine's disk, there is no demo.

Get this done first, not last:

```bash
cd ingestion
uv run python src/Ingestion/replay.py archive 2025 "São Paulo Grand Prix" Race \
    --save captures/2025-sao-paulo-race.jsonl --download-only
```

Needs `F1_USERNAME` / `F1_PASSWORD`. Then confirm the file exists, is more
than a few MB, and **replays end to end at least once** before demo day.
A capture that downloads but does not replay is worse than no capture,
because it is discovered on stage.

---

## Before the day

- [ ] Capture file on disk and replayed successfully, start to finish
- [ ] `cp docker/.env.example docker/.env` — a `.env` older than the port
      swap sets `BACKEND_PORT=3369` and collides with the frontend
- [ ] `FOCUS_DRIVER` set in `docker/.env`, or the strategy panels stay empty
- [ ] `docker compose -f docker/docker-compose.yml up --build` once, so
      nothing builds during the demo
- [ ] Disk space checked. Rust target directories are several GB and the
      repo lives in OneDrive
- [ ] Full run-through, timed, with the laptop on its actual demo display

## One hour before

- [ ] `docker compose -f docker/docker-compose.yml up -d` and all four
      containers healthy
- [ ] Dashboard loads at `localhost:3369`, styled
- [ ] OneDrive paused, notifications off, terminal font large enough to
      read from the back of the room
- [ ] Browser zoom set so the timing tower and predictions are both visible

---

## Run order

Three terminals, one browser. Have them open and sized before you start.

| | Where | Command |
|---|---|---|
| T1 | repo root | `docker compose -f docker/docker-compose.yml up -d` |
| T2 | `ingestion/` | the replay, below |
| T3 | repo root | the fault injection, below |

### 1. The stack (30 seconds)

```bash
docker compose -f docker/docker-compose.yml ps
```

> Four containers. Database, backend, frontend, ingestion. That is the
> whole system — no load balancer, no broker, no replica set. Why it is
> four and not eighteen is the last slide.

### 2. The race (2 minutes)

```bash
cd ingestion
uv run python src/Ingestion/replay.py file captures/2025-sao-paulo-race.jsonl \
    --speed 10 --from-lap 2
```

Switch to the browser.

> This is a recorded Sao Paulo race running at ten times real speed,
> through exactly the same code path as the live client.

Let it run. Point at, in this order:

- **Timing tower** — gaps, intervals, tyre compounds, filling in live
- **Track map** — cars moving on F1's real timeline
- **Place predictions** — ten thousand simulated races, recomputed as the
  race state changes
- **Strategy panels** — four more simulations, one per candidate strategy

> Nothing on this page is a refresh. Every panel is swapped over one
> WebSocket connection.

### 3. Fault injection (2 minutes) — the moment

Leave the replay running. In T3:

```bash
cd ingestion
py src/Ingestion/send_faults.py --pause 3
```

Read the terminal out as it goes. Six stages:

| Stage | What is sent | What comes back |
|---|---|---|
| Baseline | A valid session and three cars | `ack` |
| 1 | An envelope that is not JSON | `nack`, `malformed`, seq 0 |
| 2 | A car not in the session roster | `nack`, `unknown_driver_number` |
| 3 | A lap count going backwards | `nack`, `implausible` |
| 4 | P2 to P19 on one lap, no pit stop | `nack`, `implausible` |
| 5 | The same sample repeated | `ack`, then dropped |
| Recovery | A valid update | `ack` |

> Five bad messages on one socket. Watch what did not happen: the
> connection was never closed, the backend never restarted, and the
> dashboard never went blank. The race kept updating the whole time.

On stage 5, say why it is an ack and not a nack:

> A frozen feed and a reconnect resending its buffer look identical on
> the wire. There is no way to tell them apart, so we drop the duplicate
> rather than punish a sender for delivering carefully.

### 4. Kill a container (1 minute)

```bash
docker kill msd-backend
docker compose -f docker/docker-compose.yml ps
```

> Backend gone. Database still healthy — that is the fault isolation the
> four-container split buys.

Wait for the restart policy to bring it back:

```bash
docker compose -f docker/docker-compose.yml ps
```

> Back up, and the race data is still there. It was never in the
> backend's memory alone.

**Rehearse this one.** Know exactly how many seconds the restart takes and
have a sentence ready to fill the silence.

### 5. Close

> Four containers, no replicas, and it stayed up through all of that.

Hand to the container-count slide.

---

## If it breaks

| What breaks | Do this |
|---|---|
| Replay will not start | Switch to `send_test_grid.py` — synthetic 20-car grid, no capture file needed |
| Dashboard blank | Reload once. If still blank, `docker compose restart frontend` and keep talking |
| A container will not come back | Say so, move to the slides. Do not debug on stage |
| The whole stack is down | Screen recording of the full run, made during rehearsal |

**Record a rehearsal run.** It costs twenty minutes and it is the
difference between a demo failure and a demo with a backup.

---

## Timing

| Beat | Target |
|---|---|
| Stack | 0:30 |
| Race | 2:00 |
| Fault injection | 2:00 |
| Container kill | 1:00 |
| Close | 0:30 |
| **Total** | **6:00** |

Rehearse to six minutes. A demo that runs long gets cut off at the
interesting part, which here is the fault injection.
