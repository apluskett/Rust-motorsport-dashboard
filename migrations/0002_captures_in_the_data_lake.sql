-- Snapshot captures now live in the data lake (backend/src/datalake.rs),
-- as immutable JSON files outside this database. The `captures` table is
-- their index: where each file is, and what it holds (`payload` is a small
-- summary, not the capture). Captures saved before this migration are
-- state_snapshots rows with trigger_reason = 'capture' and stay there.

ALTER TABLE captures
    ADD COLUMN lake_path  TEXT,
    ADD COLUMN lap_number SMALLINT CHECK (lap_number >= 0);

CREATE UNIQUE INDEX captures_lake_path_idx ON captures (lake_path);
