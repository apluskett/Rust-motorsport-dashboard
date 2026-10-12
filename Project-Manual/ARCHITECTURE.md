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

```
/
├── frontend/                 # Rust — "Rust Front End" box in the diagram
│   ├── src/
│   │   ├── main.rs           # Axum server entrypoint
│   │   ├── routes/           # HTTP routes serving Maud templates
│   │   ├── templates/        # Maud template functions (.rs, not .html)
│   │   ├── ws_client.rs      # htmx WS extension glue — talks to backend's
│   │   │                     #   API/WebSocket server, not to the DB directly
│   │   └── login.rs          # credentials pipeline UI (per diagram's "login" box)
│   └── Cargo.toml
│
├── backend/                  # Rust — "Rust Back End" box in the diagram
│   ├── src/
│   │   ├── main.rs
│   │   ├── race_state/       # owns the Race Data Handler + race state itself
│   │   │                     #   — ALL validation/plausibility checks live
│   │   │                     #   here (see CONVENTIONS.md)
│   │   ├── simulation/       # Monte Carlo engine (rayon). Assumes trusted
│   │   │                     #   input — never validates, only simulates
│   │   ├── db_writer/        # race data + snapshots → Postgres
│   │   └── api/              # API/WebSocket Server box — serves the
│   │                         #   frontend, handles capture-button /
│   │                         #   credentials pipeline requests
│   └── Cargo.toml
│
├── ingestion/                 # Python — "Python live motorsport race data
│   │                          #   server" box in the diagram
│   ├── pyproject.toml
│   └── src/
│       └── <package>/
│           ├── fastf1_client.py   # the only place in the whole repo that
│           │                      #   talks to FastF1 / the live timing feed
│           └── sanitize.py        # first-pass validation before handing
│                                  #   data to the Rust backend
│
├── migrations/                 # Postgres schema + migrations (see "Two
│   │                            #   databases" below)
│   └── 0001_initial_schema.sql
│
├── scripts/                    # dev/ops SQL and helper scripts
│   └── verify_schema.sql       # schema + constraint check, see "Database"
│
├── docker/
│   ├── docker-compose.yml      # wires up all containers
│   ├── .env.example            # copy to docker/.env — compose reads it
│   │                           #   from here, not the repo root
│   ├── frontend.Dockerfile
│   ├── backend.Dockerfile
│   └── ingestion.Dockerfile
│
├── CONVENTIONS.md
├── ARCHITECTURE.md             # this file
└── sprint_plan.md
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
