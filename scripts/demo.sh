#!/usr/bin/env bash
# Safety-car demo: São Paulo 2025, live from lap 2 (SC deployed ~20 s in).
# Usage: scripts/demo.sh [car number] [speed]   (CAPTURE=path to pick a file)
set -euo pipefail
cd "$(dirname "$0")/.."

FOCUS="${1:-}"
SPEED="${2:-1}"
export DATABASE_URL=postgres://msd:msd_dev_password@localhost:5432/motorsport

# Stop the backend and frontend when the script exits (Ctrl+C included).
trap 'kill $(jobs -p) 2>/dev/null' EXIT

if command -v docker >/dev/null; then COMPOSE="docker compose"; else COMPOSE="podman compose"; fi
$COMPOSE -f docker/docker-compose.yml up -d db

(cd backend && FOCUS_DRIVER="$FOCUS" cargo run) > /tmp/demo-backend.log 2>&1 &
(cd frontend && cargo run) > /tmp/demo-frontend.log 2>&1 &

echo "Waiting for backend on :3000..."
until (exec 3<>/dev/tcp/localhost/3000) 2>/dev/null; do sleep 1; done

read -rp "Dashboard open? Press Enter to start the replay..."
cd ingestion
# The full download (--all-topics) has car positions for the moving map;
# fall back to the timing-only capture without it. CAPTURE overrides both.
CAPTURE="${CAPTURE:-captures/2025-sao-paulo-race-full.jsonl}"
[ -f "$CAPTURE" ] || CAPTURE=captures/2025-sao-paulo-race.jsonl
echo "Replaying $CAPTURE"
uv run python src/Ingestion/replay.py file "$CAPTURE" \
    --speed "$SPEED" --from-lap 2
