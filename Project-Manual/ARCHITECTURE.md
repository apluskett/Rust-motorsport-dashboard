# ARCHITECTURE.md

Where things go. If you're adding a file and aren't sure where it
belongs, check the "if you're adding X" table near the bottom before
asking.

This doc mirrors the System Architecture diagram from the alpha
presentation (Rust Front End / Rust Back End / Python live motorsport
race data server / Postgres database). A few things below are marked
**[open question]** — decide these as a group before they cause two
people to build conflicting assumptions into their code.

---

## Repo layout

Lines marked **[planned]** do not exist in the repo yet — they are where
that code goes when someone writes it. Everything else is on disk today.

```
/
├── frontend/                        # Rust — "Rust Front End" box
│   ├── src/
│   │   ├── main.rs                  # Axum server entrypoint
│   │   ├── routes/                  # HTTP routes serving Maud templates
│   │   ├── templates/               # Maud template functions (.rs, not .html)
│   │   ├── ws_client.rs             # htmx WS extension glue — talks to
│   │   │                            #   backend's API/WebSocket server,
│   │   │                            #   not to the DB directly
│   │   └── login.rs                 # credentials pipeline UI ("login" box)
│   └── Cargo.toml
│
├── backend/                         # Rust — "Rust Back End" box
│   ├── src/
│   │   ├── main.rs
│   │   ├── race_state/              # owns the Race Data Handler + race state
│   │   │                            #   itself — ALL validation/plausibility
│   │   │                            #   checks live here (see CONVENTIONS.md)
│   │   ├── simulation/              # Monte Carlo engine (rayon). Assumes
│   │   │                            #   trusted input — never validates
│   │   ├── db_writer/               # race data + snapshots → Postgres
│   │   └── api/                     # API/WebSocket Server box — serves the
│   │                                #   frontend, handles capture-button /
│   │                                #   credentials pipeline requests
│   └── Cargo.toml
│
├── ingestion/                       # Python — "Python live motorsport race
│   │                                #   data server" box in the diagram
│   ├── pyproject.toml
│   ├── uv.lock                      # uv is the dependency manager here
│   └── src/
│       └── Ingestion/               # note the capital I — import paths are
│           │                        #   case-sensitive, don't "fix" it in
│           │                        #   isolation
│           ├── fastf1_client.py     # the only place in the whole repo that
│           │                        #   talks to FastF1 / the live timing feed
│           └── sanitize.py          # first-pass validation before handing
│                                    #   data to the Rust backend
│
├── migrations/                      # Postgres schema + migrations (see
│   │                                #   "Database" and "Two databases" below)
│   └── 0001_initial_schema.sql      # 9 tables, race data only so far
│
├── scripts/                         # dev/ops SQL and helper scripts
│   └── verify_schema.sql            # schema + constraint check — see
│                                    #   "Running the database" below
│
├── contracts/                       # the Python ↔ Rust wire format. Owned
│   │                                #   jointly — a change here is a change
│   │                                #   to DATA_CONTRACT.md, reviewed by
│   │                                #   both service owners.
│   ├── race_update.schema.json      # the schema both sides are written
│   │                                #   against
│   ├── validate_contract.py         # 17 accept/reject checks. Run before
│   │                                #   merging any change to the schema.
│   └── examples/                    # one valid message per type
│       ├── session_start.json
│       ├── timing_update.json
│       └── heartbeat.json
│
├── docker/                          # all container config lives here, and
│   │                                #   compose runs from here
│   ├── docker-compose.yml           # wires up all containers
│   ├── .env.example                 # copy to docker/.env — compose reads it
│   │                                #   from THIS directory, not the repo
│   │                                #   root. A root .env is ignored.
│   ├── .env                         # gitignored, local only
│   ├── frontend.Dockerfile
│   ├── backend.Dockerfile
│   └── ingestion.Dockerfile
│
├── testing/                         # Epoch 3 fault-injection /
│                                    #   adversarial harness. Dev tooling,
│                                    #   deliberately outside backend/
│                                    #   (see testing/README.md)
│
├── Project-Manual/                  # team process docs
│   ├── ARCHITECTURE.md              # this file
│   ├── CONVENTIONS.md               # code conventions, layer boundaries
│   ├── DATA_CONTRACT.md             # Python → Rust wire format, and who
│   │                                #   validates what
│   ├── AI_POLICY.md                 # where AI tooling is and isn't allowed
│   └── CITATIONS.md                 # how to cite and write up sources
│
├── SOURCES.md                       # running summary of cited
│                                    #   sources — see CITATIONS.md
├── SPRINT.md                        # 9-week sprint plan
├── README.md
├── LICENSE
├── .gitignore
└── .gitattributes                   # forces LF line endings — keeps shell
                                     #   scripts runnable inside containers
```

---

## Two Rust crates, not one

`frontend/` and `backend/` are **separate crates** (either two members
of one Cargo workspace, or two fully separate `Cargo.toml`s —
**[open question]**, decide which before anyone starts scaffolding).
This matches the diagram, which draws them as two distinct boxes
talking to each other over a defined boundary (not one process doing
both jobs), and it matches the fault-isolation design: the frontend
dying shouldn't take the backend down, and vice versa.

If you're not sure whether something belongs in `frontend/` or
`backend/`: **does it touch a browser (HTML, WebSocket-to-client,
htmx)?** → `frontend/`. **Does it touch race data, the simulation, or
the database?** → `backend/`.

---

## Two databases

The diagram shows two separate database boxes: **Postgres database**
(race data + snapshots) and a **companies login database**
(credentials). **[open question]**: are these the same Postgres
instance with two schemas, or genuinely two separate database
containers? Either works, but `migrations/` needs to reflect whichever
answer the group picks — don't let one person's migration assume one
structure while someone else's auth code assumes the other.

---

## Container mapping

Per CONVENTIONS.md, DB/backend/frontend are separate containers for
fault isolation. The ingestion service is its own container too (it's
drawn as its own box, talking to the backend over TCP/WebSocket per
the diagram's "TCP WebSocket, JSON" label) — so in practice that's
**4 containers**, not 3: `db`, `backend`, `frontend`, `ingestion`. If
the auth/login database ends up being a genuinely separate instance
rather than a second schema on the same Postgres, that's a 5th.

---

## Database

Nine tables, all scoped to a session. Schema lives in `migrations/`.
Only `backend/src/db_writer/` writes to Postgres — nothing else in the
repo talks to it directly.

| Table | Holds |
|---|---|
| `sessions` | One row per FP/Quali/Race. Everything else hangs off this. |
| `drivers` | Per session — car numbers and teams change between events. |
| `timing_records` | Planned high-volume ingest table. **Not written yet**: timing updates go to `state_snapshots`. |
| `state_snapshots` | Every validated timing update, whole, as JSONB (`trigger_reason = 'periodic'`). |
| `prediction_runs` | One row per Monte Carlo execution, with `duration_ms`. |
| `position_predictions` | Probability per driver per finishing position. |
| `strategy_options` | Evaluated strategies — feeds the `#strategy` panel. |
| `captures` | The index of snapshot captures: where each file is in the data lake, and a summary. The captures themselves are files (see "Snapshot data lake"). |
| `ingest_events` | Connect / disconnect / malformed. The uptime evidence trail. |

Three choices worth knowing about before you add to this:

**`CHECK` constraints on `timing_records` and `position_predictions`.**
A probability above 1 or a sector of 9 is rejected by Postgres rather
than stored. This is a backstop, **not** a replacement for the
validation in `race_state/` — that boundary still holds. It covers the
case where something writes to the DB on a path we didn't anticipate.

**`prediction_runs.duration_ms`.** The ≤2s delivery objective has to be
measurable from the database, not inferred from logs. The column exists
from day one so Epoch 3 is a query rather than a retrofit.

**`ingest_events`.** Without it, "99.99% uptime" and "recovery under 1%
of session time" are assertions with nothing behind them. Cheap to
write now, impossible to backfill in Week 8.

`state_snapshots.state` is JSONB on purpose — race state will change
shape through Epochs 1–2. Promote fields to real columns once they stop
moving.

**[open question]** — `timing_records` grows fast. Twenty cars at
sector granularity is thousands of rows per session, and the
accelerated simulator replays five weekends. Partitioning by
`session_id` or a retention policy is an Epoch 2 decision, but it
should be a decision and not a discovery during reliability testing.

**[open question]** — the schema currently covers race data only. The
companies login database has no tables yet. This is the same open
question as "Two databases" above: a second schema on this instance
goes in `migrations/` alongside the rest; a separate container needs
its own migration path and a fifth service in
`docker/docker-compose.yml`. Nobody should write auth code until this
is settled.

---

## Snapshot data lake

The dashboard's capture buttons save the last N seconds of race data and
predictions. Those captures are **files**, not database rows:

```
backend POST /snapshots ──> $DATA_LAKE_DIR/season=2026/event=las-vegas-grand-prix/session=r/
                              2026-11-22T04-41-07.123Z_lap-34_15s.json   (created once, never rewritten)
                        └─> captures row: lake_path + summary            (best effort)
```

- **Isolated from the race database.** The lake is its own volume
  (`datalake`); a capture is written there first and indexed second, so
  it still saves when Postgres is down (the reply says it isn't indexed),
  and exporting captures never reads the database the live race writes.
- **Immutable.** Files are created with `create_new`, written to a
  temporary name and renamed into place, and never opened for writing
  again. Two captures in the same millisecond get `-2`, not an overwrite.
- **Partitioned** by season, event and session, the layout lake query
  engines expect.
- **Export**: `GET /snapshots` lists every capture, newest first;
  `GET /snapshots/file?path=...` returns one (only paths inside the lake).

Captures made before migration `0002` are `state_snapshots` rows with
`trigger_reason = 'capture'` and stay there.

---

## Container images

All image references are **fully qualified** —
`docker.io/library/postgres:16-bookworm` rather than
`postgres:16-bookworm`. Docker silently prepends `docker.io/library/`
to a bare name; Podman and nerdctl do not, and under Podman a short
name either prompts for a registry or fails. The full path means
`docker/docker-compose.yml` works on any OCI runtime.

Application containers (`backend`, `frontend`, `ingestion`) build
`FROM docker.io/library/ubuntu:24.04`. That is where the "runs on
Ubuntu Server, CPU-only" claim in the design spec is actually
demonstrated.

The `db` service uses the Debian (bookworm) variant of the official
Postgres image rather than Alpine. Alpine is musl libc; bookworm is
glibc, same as the Ubuntu target, so text collation behaves
identically in dev and on the deployment host.

Canonical does publish an Ubuntu-built Postgres
(`docker.io/ubuntu/postgres:16-24.04_edge`), but it is not a drop-in:
its entrypoint is Pebble, not the standard Postgres entrypoint, and it
does not document `/docker-entrypoint-initdb.d`. That no longer
matters for the schema, since the backend applies migrations itself
(below), so switching is now an image choice only.

---

## Running the database

From the repo root:

```bash
cp docker/.env.example docker/.env
docker compose -f docker/docker-compose.yml up -d db backend
docker compose -f docker/docker-compose.yml exec -T db \
  psql -U msd -d motorsport < scripts/verify_schema.sql
```

`verify_schema.sql` lists the tables, foreign keys and indexes, does a
round-trip insert, then deliberately violates two `CHECK` constraints.
**Two ERRORs at the end of that output are the test passing**, not a
failure.

Compose reads `.env` from the directory holding the compose file, so it
lives at `docker/.env`, not the repo root. A `.env` at the root is
ignored and the file's built-in defaults are used instead — which fails
silently and looks like it worked.

The backend applies `migrations/` when it starts (`sqlx::migrate!`,
compiled into the binary), so the `db` container must be up and the
backend started once before the tables exist. A new migration file
reaches an existing database on the next backend start without wiping
it. See "Database Migrations" in CONVENTIONS.md for the rules.

Containers reach the database at hostname `db`. Anything run from your
own machine — sqlx-cli, psql, a GUI client — uses `localhost`. That
difference is the most common thing to trip over.

### Without Docker

Nothing in `migrations/` is Docker-specific. On an Ubuntu host:

```bash
sudo apt install postgresql-16
sudo -u postgres createuser --superuser msd
sudo -u postgres psql -c "ALTER USER msd PASSWORD 'msd_dev_password';"
sudo -u postgres createdb -O msd motorsport
# start the backend once (it applies migrations/), then:
psql -U msd -d motorsport -f scripts/verify_schema.sql
```

`podman compose -f docker/docker-compose.yml up -d db` also works
as-is, which is what the fully-qualified image names are for.

---

## If you're adding...

| You're building | It goes in |
|---|---|
| A new container or service | docker/docker-compose.yml, plus a docker/<name>.Dockerfile |
| A new Monte Carlo variable/heuristic (tire deg, aero uncertainty, etc.) | `backend/src/simulation/` |
| A new plausibility/sanity check on incoming data (another case like the all-tie check) | `backend/src/race_state/` — **not** in `simulation/`, see CONVENTIONS.md |
| A new dashboard panel (track map, predictions table, strategy chart) | `frontend/src/templates/` + a route in `frontend/src/routes/` |
| Anything that reads FastF1 directly | `ingestion/` — nowhere else should import FastF1 |
| A new DB table/column | `migrations/`, and update `backend/src/db_writer/` to match |
| A new WebSocket message type (frontend ↔ backend) | Define it in `backend/src/api/`, consume it in `frontend/src/ws_client.rs` |
| A new field or message type on the wire (ingestion → backend) | `contracts/race_update.schema.json` and `Project-Manual/DATA_CONTRACT.md` **first**, then both sides. Run `contracts/validate_contract.py` before merging. |
| A shape check on one incoming message in isolation (type, enum, parseable timestamp) | `ingestion/src/Ingestion/sanitize.py` — see "Who validates what" in DATA_CONTRACT.md |
| Fault-injection / adversarial model generation (Epoch 3 harness) | A new top-level `testing/` or `harness/` directory — not inside `backend/`, since it's a dev/test tool, not shipped code |

---

## What NOT to do

- Don't have `frontend/` query Postgres directly. All race data flows
  through `backend/`'s API/WebSocket server — that boundary is what
  keeps the two crates independently restartable.
- Don't have `simulation/` reach back into `race_state/` to re-check
  something it's unsure about. If the simulation engine doesn't trust
  its input, that's a sign the check belongs in `race_state/` instead,
  not that `simulation/` needs its own validation logic.
- Don't put Python anywhere except `ingestion/`. If you find yourself
  wanting a second Python script somewhere else in the repo, that's
  worth a group conversation first — the architecture's single-entry-
  point design for the live timing feed is deliberate.
