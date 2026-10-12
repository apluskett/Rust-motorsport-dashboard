-- 0001_initial_schema.sql
-- Motorsport Dashboard - initial Postgres schema
-- Applied by sqlx-cli:  sqlx migrate run

-- ---------------------------------------------------------------------------
-- Session and driver reference data
-- ---------------------------------------------------------------------------

-- One row per session (FP1, Qualifying, Race...). Everything else hangs off this.
CREATE TABLE sessions (
    id              BIGSERIAL PRIMARY KEY,
    season          SMALLINT    NOT NULL,
    event_name      TEXT        NOT NULL,
    session_type    TEXT        NOT NULL,   -- FP1 | FP2 | FP3 | Q | SQ | R
    circuit         TEXT,
    started_at      TIMESTAMPTZ,
    source          TEXT        NOT NULL DEFAULT 'fastf1',
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (season, event_name, session_type)
);

-- Scoped per session: car numbers and teams change between events.
CREATE TABLE drivers (
    id              BIGSERIAL PRIMARY KEY,
    session_id      BIGINT      NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    driver_number   SMALLINT    NOT NULL,
    code            TEXT,                   -- VER, HAM, NOR
    full_name       TEXT,
    team            TEXT,
    UNIQUE (session_id, driver_number)
);

-- ---------------------------------------------------------------------------
-- Ingest: the high-volume table
-- ---------------------------------------------------------------------------

-- One row per timing update from the Python ingest service.
-- CHECK constraints are deliberate: bad data should be rejected at the DB
-- boundary, not silently stored. This is the persistence half of the
-- "graceful fallback on bad data" Core requirement.
CREATE TABLE timing_records (
    id                  BIGSERIAL PRIMARY KEY,
    session_id          BIGINT      NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    driver_id           BIGINT      NOT NULL REFERENCES drivers(id)  ON DELETE CASCADE,
    recorded_at         TIMESTAMPTZ NOT NULL,          -- timestamp from the source
    ingested_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    lap_number          SMALLINT    CHECK (lap_number >= 0),
    position            SMALLINT    CHECK (position BETWEEN 1 AND 40),
    sector              SMALLINT    CHECK (sector BETWEEN 1 AND 3),
    sector_time_ms      INTEGER     CHECK (sector_time_ms > 0),
    lap_time_ms         INTEGER     CHECK (lap_time_ms > 0),
    gap_to_leader_ms    INTEGER,
    compound            TEXT,                          -- SOFT | MEDIUM | HARD | INTER | WET
    tyre_age_laps       SMALLINT    CHECK (tyre_age_laps >= 0),
    pit_in              BOOLEAN     NOT NULL DEFAULT FALSE,
    pit_out             BOOLEAN     NOT NULL DEFAULT FALSE
);

-- Reads are almost always "latest N for this session" or "this driver's laps".
CREATE INDEX timing_records_session_time_idx ON timing_records (session_id, recorded_at DESC);
CREATE INDEX timing_records_driver_lap_idx   ON timing_records (driver_id, lap_number);

-- ---------------------------------------------------------------------------
-- Race state snapshots
-- ---------------------------------------------------------------------------

-- What the DB Writer persists from race state. JSONB because the shape of
-- race state will keep changing through Epochs 1-2; promote fields to real
-- columns once they stabilise.
CREATE TABLE state_snapshots (
    id              BIGSERIAL PRIMARY KEY,
    session_id      BIGINT      NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    captured_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    lap_number      SMALLINT,
    trigger_reason  TEXT        NOT NULL DEFAULT 'periodic',  -- periodic | capture | flag
    state           JSONB       NOT NULL
);

CREATE INDEX state_snapshots_session_time_idx ON state_snapshots (session_id, captured_at DESC);

-- ---------------------------------------------------------------------------
-- Predictions
-- ---------------------------------------------------------------------------

-- One row per Monte Carlo execution. duration_ms exists specifically so the
-- 2-second delivery objective is measurable from the database, not just logs.
CREATE TABLE prediction_runs (
    id              BIGSERIAL PRIMARY KEY,
    session_id      BIGINT      NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    snapshot_id     BIGINT      REFERENCES state_snapshots(id) ON DELETE SET NULL,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    lap_number      SMALLINT,
    iterations      INTEGER     NOT NULL CHECK (iterations > 0),
    duration_ms     INTEGER     NOT NULL CHECK (duration_ms >= 0),
    model_version   TEXT
);

CREATE INDEX prediction_runs_session_time_idx ON prediction_runs (session_id, created_at DESC);

-- Probability-weighted finishing positions. Composite PK prevents the same
-- driver/position pair being written twice for one run.
CREATE TABLE position_predictions (
    run_id          BIGINT      NOT NULL REFERENCES prediction_runs(id) ON DELETE CASCADE,
    driver_id       BIGINT      NOT NULL REFERENCES drivers(id)         ON DELETE CASCADE,
    position        SMALLINT    NOT NULL CHECK (position BETWEEN 1 AND 40),
    probability     REAL        NOT NULL CHECK (probability >= 0 AND probability <= 1),
    PRIMARY KEY (run_id, driver_id, position)
);

-- Strategy options evaluated in a run; feeds the #strategy comparison panel.
CREATE TABLE strategy_options (
    id                  BIGSERIAL PRIMARY KEY,
    run_id              BIGINT      NOT NULL REFERENCES prediction_runs(id) ON DELETE CASCADE,
    driver_id           BIGINT      NOT NULL REFERENCES drivers(id)         ON DELETE CASCADE,
    label               TEXT        NOT NULL,   -- "pit lap 32, hard"
    pit_lap             SMALLINT,
    compound            TEXT,
    expected_position   REAL,
    win_probability     REAL        CHECK (win_probability >= 0 AND win_probability <= 1)
);

CREATE INDEX strategy_options_run_idx ON strategy_options (run_id);

-- ---------------------------------------------------------------------------
-- Capture button
-- ---------------------------------------------------------------------------

-- Pit wall capture: server-side dump of the trailing window.
CREATE TABLE captures (
    id              BIGSERIAL PRIMARY KEY,
    session_id      BIGINT      NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    requested_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    window_seconds  SMALLINT    NOT NULL CHECK (window_seconds BETWEEN 1 AND 300),
    note            TEXT,
    payload         JSONB       NOT NULL
);

CREATE INDEX captures_session_time_idx ON captures (session_id, requested_at DESC);

-- ---------------------------------------------------------------------------
-- Ingest health log
-- ---------------------------------------------------------------------------

-- Connection and data-quality events. This is the evidence trail for the
-- uptime and recovery items on the evaluation checklist: without it, "99.99%
-- uptime" and "recovery under 1% of session time" are claims with no data
-- behind them.
CREATE TABLE ingest_events (
    id              BIGSERIAL PRIMARY KEY,
    session_id      BIGINT      REFERENCES sessions(id) ON DELETE CASCADE,
    occurred_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    kind            TEXT        NOT NULL,  -- connected | disconnected | reconnected | malformed | dropped
    detail          TEXT
);

CREATE INDEX ingest_events_time_idx ON ingest_events (occurred_at DESC);
