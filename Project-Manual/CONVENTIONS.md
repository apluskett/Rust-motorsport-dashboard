# CONVENTIONS.md

Read this before asking in the group chat. If the answer's in here, the
answer is "read the doc."

---

## Rust Toolchain

Install Rust via **rustup** (not a package manager, not a one-off binary):

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

Use the **default profile** when prompted (this is also rustup's actual
default if you don't touch anything, so just accept the defaults). This
gives you:

- `rustc` — the compiler
- `cargo` — package manager / build tool
- `rust-std` — standard library
- `rust-docs` — offline docs (`rustup doc`)
- **`rustfmt`** — the formatter
- **`clippy`** — the linter

Do **not** use `--profile minimal` — that strips out `rustfmt` and
`clippy`, which we need precisely because nobody on this team has
written Rust before. Do **not** use `--profile complete` either — the
Rust team itself warns against it; it tries to grab every component
ever published and tends to just fail.

### rust-analyzer

Not included in any rustup profile — it's the language server that
powers live linting/autocomplete in your editor, separate from the
toolchain itself. In Zed, it should auto-detect and prompt you to
install it when you open a `.rs` file. If it doesn't, check Zed's
extension panel directly.

### Before you push

```bash
cargo fmt
cargo clippy -- -D warnings
```

Run both. If Clippy's complaining, fix it or ask in the group chat
*why* it's complaining before silencing it — don't blanket
`#[allow(...)]` something you don't understand, since the whole reason
we're using Clippy is to catch exactly the kind of mistake that looks
fine but isn't idiomatic/safe Rust.

---

## Python Toolchain (ingestion service)

We use **`uv`** for dependency management, not raw `pip`.

```bash
uv sync          # installs everything, including dev dependencies
uv sync --dev     # same thing, explicit
```

**If imports show as unresolved in your editor** (red squiggles on
things that are clearly installed), the first thing to check is
whether your editor's Python interpreter is actually pointed at the
project's `.venv`, not some global/system Python. In Zed, check the
interpreter selector in the top-right of the editor — it should read
your project's `.venv` path, not "(global)".

**If Ruff isn't linting/formatting at all** (no squiggles, no
errors, nothing), check two things in order:
1. Is `ruff` actually installed? Run `uv run ruff check .` directly in
   the terminal. If you get `Failed to spawn: ruff`, it's not
   installed in this project's environment — run `uv sync` (it's
   listed under `[dependency-groups] dev` in `pyproject.toml`, it just
   might not be synced into your local `.venv` yet).
2. Is **format-on-save** actually on? Zed enables this by default for
   Python, but it's a real setting that can get switched off. Check
   `.zed/settings.json` (project) and `~/.config/zed/settings.json`
   (global) for `"format_on_save"` — it should not say `"off"`.

### A known Ruff quirk on Python 3.14

If you're on Python 3.14+ (we are — `requires-python = ">=3.14"`),
Ruff will auto-strip parentheses from multi-exception `except` clauses:

```python
# Ruff will rewrite this:
except (ConnectionRefusedError, socket.gaierror):

# into this:
except ConnectionRefusedError, socket.gaierror:
```

**This is not a bug, and your code is not broken.** Python 3.14 added
[PEP 758](https://peps.python.org/pep-0758/), which makes the
unparenthesized form valid syntax for the first time ever in Python 3.
Ruff is formatting toward the new style on purpose, since our target
version allows it. If you want to keep the parens (e.g. because you're
also binding the exception with `as e:`, which keeps the parens), add
`as e:` and actually use the bound variable — don't fight the
formatter on this one.

---

## Naming Conventions

**Unused unpacked variables get prefixed with `_`.** This isn't
optional style — Ruff will flag it as `RUF059` if you don't. If
you're unpacking a struct/tuple and only need some of the fields:

```python
(
    _magic,
    _version,
    msgtype,       # actually used below
    flags,         # actually used below
    ...
) = header_unpack
```

Same idea applies to a `receive_response()`-style call where you don't
care about one of the return values:

```python
_flag, data = receive_response(sock)   # flag ignored on purpose
```

---

## Architecture Rules (don't violate these without a group conversation first)

- **DB, backend, and frontend run in three separate containers.** Not
  one shared container. This is load-bearing for the whole reliability
  pitch — don't "simplify" it back into one container for local dev
  convenience without talking to the group first.
- **Validation lives in `race_state`, not in the Monte Carlo engine.**
  The simulation engine should always be able to assume it's working
  with trusted, already-validated data. If you're adding a new
  plausibility check (timing resolution, position-collision, whatever),
  it goes in the validation layer, not scattered into simulation logic.
- **The Python ingestion service is the only place touching the
  FastF1/live-timing feed.** It validates and sanitizes before handing
  anything to the Rust core. Don't add a second place in the codebase
  that talks to the external feed directly.
- **Sockets get closed via `try/finally`, not scattered manual
  `.close()` calls.** If you're opening a new connection somewhere,
  initialize the variable as `None` before the `try`, and close it in
  `finally` with a `None` check. See `echo_client.py` from Assignment 2
  for the reference pattern if you need an example.

---

## Running the Tests

| What | Where | Command | Needs |
|---|---|---|---|
| Unit tests | `backend/`, `frontend/` | `cargo test` | nothing |
| Ingestion tests | `ingestion/` | `uv run pytest` | nothing |
| Contract checks | `ingestion/` | `uv run python ../contracts/validate_contract.py` | nothing |
| Backend integration tests | `backend/` | `cargo test integration -- --ignored` | `DATABASE_URL` to a Postgres the tests can create databases in (each test gets its own) |
| Prediction backtest | `backend/` | `BACKTEST_FILES=... cargo test --release backtest -- --ignored --nocapture` | race files from `replay.py export` |
| Fault-injection harness | `testing/` | see `testing/README.md` | a throwaway backend |
| Malformed models | `backend/` | `ADVERSARIAL_MODELS=../testing/out/models cargo test adversarial_models -- --ignored --nocapture` | `testing/harness/models.py` run once |

`cargo test` stays database-free on purpose: anything needing Postgres,
race files or a running stack is `#[ignore]`d and says what it needs.

---

## Database Migrations

The backend applies `migrations/` itself at startup (`sqlx::migrate!` in
`backend/src/main.rs`). sqlx keeps a `_sqlx_migrations` table: an empty
database gets every file, an up-to-date one runs nothing, and a new file
runs just that file and keeps the data. Postgres no longer runs anything
from `/docker-entrypoint-initdb.d`.

1. **Never edit a migration that has run anywhere.** sqlx checksums each
   file, and the backend refuses to start if an applied one has changed.
   Add a new file instead.
2. **Number in order, no duplicates** (`0002_add_x.sql`, `0003_...`). If
   two branches both add `0004`, whoever merges second renumbers theirs.
3. **After a schema change the code queries, run `cargo sqlx prepare`**
   (in `backend/`, with Postgres up) and commit `backend/.sqlx`. The
   Docker build compiles against that cache (`SQLX_OFFLINE=true`) and
   fails without it.
4. **There is no undo.** A wrong migration is fixed by another migration,
   so review them like code.

What to expect: a bad migration stops the backend on purpose, its
healthcheck fails, and nothing downstream starts. Running the backend
from your laptop migrates whatever `DATABASE_URL` points at, so check it
before you `cargo run`. A database built the old way (by the Postgres
entrypoint) has no `_sqlx_migrations` table, so sqlx would try `0001`
again and fail on the existing tables: wipe it once
(`compose down -v`).

---

## Feature Tiers (so we don't over-promise)

- **Core (must ship):** live ingestion + validation, Monte Carlo
  predictions, the dashboard UI, graceful fallback on bad data (no
  crashes), the final demo.
- **Stretch (cut first if a sprint runs behind):** snapshot/replay,
  reconnect/backlog handling, the strategy comparison chart, the full
  adversarial fault-injection harness.

If you're behind on a sprint, cut Stretch, don't quietly extend hours
to cover it and don't let Core slip. Raise it at the next check-in.

---

## When in doubt

Ask in the group chat *with* what you already tried, not instead of
trying something. This doc exists so "did you check CONVENTIONS.md"
is a fair response to being asked something that's answered above.
