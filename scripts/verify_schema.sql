-- Week 1 Definition of Done check.
-- Run:  docker compose exec -T db psql -U msd -d motorsport -f /dev/stdin < scripts/verify_schema.sql

\echo '=== Tables ==='
SELECT table_name
FROM information_schema.tables
WHERE table_schema = 'public'
ORDER BY table_name;

\echo ''
\echo '=== Foreign keys ==='
SELECT
    tc.table_name  AS child,
    kcu.column_name,
    ccu.table_name AS parent
FROM information_schema.table_constraints tc
JOIN information_schema.key_column_usage kcu
    ON tc.constraint_name = kcu.constraint_name
JOIN information_schema.constraint_column_usage ccu
    ON tc.constraint_name = ccu.constraint_name
WHERE tc.constraint_type = 'FOREIGN KEY'
ORDER BY child, kcu.column_name;

\echo ''
\echo '=== Indexes ==='
SELECT tablename, indexname
FROM pg_indexes
WHERE schemaname = 'public'
ORDER BY tablename, indexname;

\echo ''
\echo '=== Round-trip insert (rolled back) ==='
BEGIN;

INSERT INTO sessions (season, event_name, session_type, circuit, started_at)
VALUES (2024, 'Hungarian Grand Prix', 'R', 'Hungaroring', now())
RETURNING id AS session_id \gset

INSERT INTO drivers (session_id, driver_number, code, full_name, team)
VALUES (:session_id, 44, 'HAM', 'Lewis Hamilton', 'Mercedes')
RETURNING id AS driver_id \gset

INSERT INTO timing_records
    (session_id, driver_id, recorded_at, lap_number, position, sector, sector_time_ms, compound, tyre_age_laps)
VALUES
    (:session_id, :driver_id, now(), 32, 4, 2, 28431, 'MEDIUM', 14);

INSERT INTO prediction_runs (session_id, lap_number, iterations, duration_ms, model_version)
VALUES (:session_id, 32, 10000, 1180, 'stub-0.1')
RETURNING id AS run_id \gset

INSERT INTO position_predictions (run_id, driver_id, position, probability)
VALUES (:run_id, :driver_id, 3, 0.41);

\echo '--- joined read back ---'
SELECT d.code, pp.position, pp.probability, pr.duration_ms
FROM position_predictions pp
JOIN prediction_runs pr ON pr.id = pp.run_id
JOIN drivers d          ON d.id = pp.driver_id
WHERE pr.id = :run_id;

\echo '--- constraint checks (each should ERROR) ---'
SAVEPOINT sp;
INSERT INTO position_predictions (run_id, driver_id, position, probability)
VALUES (:run_id, :driver_id, 5, 1.7);
ROLLBACK TO SAVEPOINT sp;

SAVEPOINT sp;
INSERT INTO timing_records (session_id, driver_id, recorded_at, sector)
VALUES (:session_id, :driver_id, now(), 9);
ROLLBACK TO SAVEPOINT sp;

ROLLBACK;

\echo ''
\echo 'Done. Two ERRORs above are expected and are the point of the test.'
