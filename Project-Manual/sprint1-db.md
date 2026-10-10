# Sprint 1 — Database & Compose (Zack)

Repo layout this assumes:

```
.
├── docker-compose.yml
├── .env.example
├── migrations/
│   └── 0001_initial_schema.sql
├── scripts/
│   └── verify_schema.sql
├── backend/      # Alex — Axum scaffold
└── ingest/       # Jose — Python / FastF1
```

## Run it

```bash
cp .env.example .env
docker compose up -d db
docker compose logs -f db          # wait for "database system is ready"
```

The schema applies automatically on first start, because `migrations/` is
mounted into `/docker-entrypoint-initdb.d`. **This only runs against an empty
volume.** After a schema change:

```bash
docker compose down -v && docker compose up -d db
```

`-v` drops the volume. Fine now, not fine once anyone has data they care about —
which is why Sprint 2 should move to `sqlx migrate run`.

## Verify (Week 1 Definition of Done)

```bash
docker compose exec -T db psql -U msd -d motorsport < scripts/verify_schema.sql
```

Expect: all nine tables listed, foreign keys resolving, a joined read-back
returning one row, and two deliberate constraint errors near the end. Those
errors are the test — they prove bad data is rejected at the DB boundary.

## Schema in one pass

| Table | Holds |
|---|---|
| `sessions` | One row per FP/Quali/Race. Everything is scoped to this. |
| `drivers` | Per session — car numbers and teams change between events. |
| `timing_records` | The high-volume ingest table. Sector times, positions, tyres. |
| `state_snapshots` | What the DB Writer persists from race state. JSONB. |
| `prediction_runs` | One row per Monte Carlo execution, with `duration_ms`. |
| `position_predictions` | Probability per driver per finishing position. |
| `strategy_options` | Evaluated strategies — feeds the `#strategy` panel. |
| `captures` | Pit-wall capture button output. |
| `ingest_events` | Connect / disconnect / malformed. The uptime evidence trail. |

Three decisions worth defending in the inter-sprint:

**`CHECK` constraints on `timing_records` and `position_predictions`.** A
probability above 1 or a sector of 9 is rejected by Postgres, not stored and
hoped about. This is the persistence half of the Core requirement "graceful
fallback on bad data."

**`prediction_runs.duration_ms`.** The 2-second delivery objective needs to be
measurable from the database, not inferred from logs. Having the column from
day one means Epoch 3 is a query, not a retrofit.

**`ingest_events`.** Without it, "99.99% uptime" and "recovery under 1% of
session time" are assertions with nothing behind them. Cheap to write now,
impossible to backfill in Week 8.

**`state_snapshots.state` is JSONB on purpose.** Race state will change shape
through Epochs 1–2. Promote fields to real columns once they stop moving.

## Compose notes

`backend` and `ingest` sit behind the `full` profile, so `docker compose up`
starts only the database until those directories have Dockerfiles. Once Alex
and Jose have code:

```bash
docker compose --profile full up -d
```

Both depend on `db` with `condition: service_healthy`, so nothing races
Postgres on boot. Containers reach the DB at hostname `db`; sqlx-cli run from
your laptop uses `localhost`. That difference is the most common thing to trip
over.

## Hand-off

Alex needs `DATABASE_URL` (already in `.env.example`) and a `backend/Dockerfile`.
Jose needs the ingest service to speak to `ws://backend:8080/ingest` inside the
Compose network.

Open question for the inter-sprint: `timing_records` grows fast. At 20 cars
with sector updates we're looking at thousands of rows per session, and the
accelerated simulator replays five weekends. Partitioning by `session_id`, or
a retention policy, is an Epoch 2 conversation — not a Week 1 one, but worth
raising before it becomes urgent.
