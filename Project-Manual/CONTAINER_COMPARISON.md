# CONTAINER_COMPARISON.md

How many containers this architecture needs, how many a conventional
redundancy-heavy build of the same system would need, and — the part that
matters — **why** the difference exists and where it does not hold.

The headline number is easy to state and easy to attack. This document is
written to survive the attack.

---

## What this architecture runs

Four containers. Verifiable, not aspirational:

```
docker compose -f docker/docker-compose.yml up -d
docker compose -f docker/docker-compose.yml ps
```

| Container | What it is | Why it is separate |
|---|---|---|
| `db` | Postgres 16 | State outlives every process that touches it |
| `backend` | Rust: ingest, race state, simulation, broadcast | Race data and the simulation never touch a browser |
| `frontend` | Rust: Maud + htmx dashboard | A browser-facing crash must not take ingestion down |
| `ingestion` | Python: F1 live timing client | The only thing that talks to FastF1, and the only part we cannot write in Rust |

Plus four named volumes (`pgdata`, `fastf1cache`, `captures`,
`backenddata`), which are storage, not processes.

Every service carries `restart: unless-stopped`, and `db`, `backend` and
`frontend` have healthchecks that gate startup ordering. Supervision is
Docker's, not a separate process.

---

## What a redundancy-heavy equivalent runs

Below is the same functionality built the conventional way. This is a
**reference design, not a measurement of a specific competitor system** —
no vendor was benchmarked. Every row names the failure mode that justifies
it, so the list can be argued with line by line rather than accepted
wholesale.

| # | Container | Failure mode it exists for |
|---|---|---|
| 1–2 | Load balancer ×2 | LB process or host failure |
| 3–4 | Frontend app ×2 | App crash; zero-downtime deploys |
| 5–7 | API server ×3 | App crash; request throughput; rolling deploys |
| 8–9 | Simulation worker ×2 | A long simulation blocking request serving |
| 10–12 | Message broker ×3 | Quorum, so an ingest frame survives a backend restart |
| 13–14 | Ingestion ×2, active/standby | Ingest process crash, without two clients duplicating frames |
| 15 | Postgres primary | — |
| 16 | Postgres streaming replica | Database host failure |
| 17 | Connection pooler | Connection exhaustion from replicated app tiers |
| 18 | Failover controller | Promoting the replica without a human |

**Roughly 18 containers against our 4.** An older stack would add three
more for ZooKeeper; a newer one folds the failover controller into the
database image. The number moves by several either way, which is exactly
why the ratio is not the argument.

---

## Where the difference actually comes from

This is the part that matters, and it is narrower than "memory safety means
fewer containers."

Replication in the table above is not bought for one reason. It is bought
for five, and they are not equally affected by anything we did:

| Reason to replicate | Does our design remove the need? |
|---|---|
| **Process crashes** | **Yes, by construction.** Both Rust crates are `#![forbid(unsafe_code)]`; the ingest path nacks bad messages without closing the socket; a simulation that cannot run leaves the live board up with a reason instead of taking the service down |
| **Throughput** | **Yes, for this workload specifically.** A 20-car grid at 10,000 iterations simulates in 25–33 ms against a 2-second delivery objective. One process has roughly two orders of magnitude of headroom. There is nothing to spread across replicas |
| **Host or hardware failure** | **No.** A dead host takes all four containers with it |
| **Zero-downtime deployment** | **No.** Restarting `backend` is a brief outage |
| **Network partitions** | **No.** There is nothing to partition, because there is no cluster |

So the claim is: **two of the five reasons to replicate do not apply to this
system, and they happen to be the two that drive most of the container
count.** The broker tier, the worker tier and the app-server replicas in the
table above exist mostly for crash tolerance and throughput. Remove those
two reasons and the tiers collapse into single processes.

The other three reasons still apply, and we did not address them. Our
container count is low partly because the architecture is better suited to
the workload, and partly because it is **less available in ways the legacy
design is not**. Both are true and the second is the honest half.

---

## What we give up

- **Single points of failure throughout.** One `db`, one `backend`, one
  `frontend`, one `ingestion`. A host failure is a total outage. The
  reference design above survives that; we do not.
- **No rolling deployment.** Shipping a backend change means a restart and
  a gap in predictions.
- **No read scaling.** One Postgres. Fine at this size, not a property of
  the design.
- **`forbid(unsafe_code)` covers our code, not our dependencies.** The
  `ort` crate wraps the C++ ONNX Runtime. The crash class we eliminated is
  eliminated in code we wrote, and the compiler cannot make that promise
  for everything we link against.
- **Supervision is Docker's.** `restart: unless-stopped` plus healthchecks
  restart a dead process. Nothing promotes a replacement, because there is
  no replacement to promote.

---

## What the evidence shows, and what it does not

Three different kinds of claim appear in this document and they should not
be read as equally proven.

| Claim | Kind | Status |
|---|---|---|
| This system runs on 4 containers | Architectural, directly verifiable | `docker compose ps` |
| Our code cannot segfault | Compile-time guarantee | `#![forbid(unsafe_code)]` in both crates, dependency caveat above |
| The simulation has throughput headroom | Measured | 25–33 ms, 20-car grid, 10,000 iterations, debug build |
| A conventional build needs ~18 containers | Reference design | Argued from failure modes, not benchmarked |
| Uptime meets 99.99% | Measured, with caveats | Accelerated harness, not a live race weekend — see Jose's Sprint 8 results |

The uptime figure in particular is from an accelerated simulation. It is
evidence that the system survives the failures the harness injects. It is
not evidence of 99.99% over a season, and the write-up should not be read
that way.

**[open question]** The container count is 4 today. If the login database
ends up a separate instance rather than a second schema (see
ARCHITECTURE.md, "Two databases"), it is 5. That decision is still open and
changes the headline number.
