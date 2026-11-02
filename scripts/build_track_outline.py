"""Build a track outline JSON for the dashboard's track map.

Takes the fastest lap of a past session, rotates it the way FastF1's
circuit info says the track is usually drawn, and writes the X/Y points
plus corner markers. Coordinates stay in F1's own position system
(1/10 m), the same one the live Position.z feed uses, so live car dots
line up with the outline with no extra alignment.

Run once per circuit, from the repo root:

    ingestion/.venv/bin/python scripts/build_track_outline.py \
        2025 "Sao Paulo" Q frontend/static/tracks/interlagos.json

The output is committed; the dashboard never calls FastF1 itself.
"""

import argparse
import json
import math
import re
import tempfile
from pathlib import Path

import fastf1
import fastf1.exceptions
import numpy as np


# Distance from the racing line to a corner's label, in decimetres (50 m).
LABEL_OFFSET = 500.0


def rotate(xy: np.ndarray, degrees: float) -> np.ndarray:
    """Rotate points about the origin (same convention as FastF1's examples)."""
    a = math.radians(degrees)
    rot = np.array([[math.cos(a), math.sin(a)], [-math.sin(a), math.cos(a)]])
    return xy @ rot


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("year", type=int)
    parser.add_argument("event", help='event name FastF1 understands, e.g. "Sao Paulo"')
    parser.add_argument("session", help="session identifier, e.g. Q or R")
    parser.add_argument("out", type=Path)
    parser.add_argument(
        "--cache",
        type=Path,
        default=Path(tempfile.gettempdir()) / "fastf1-track-cache",
        help="FastF1 cache directory",
    )
    args = parser.parse_args()

    args.cache.mkdir(parents=True, exist_ok=True)
    fastf1.Cache.enable_cache(str(args.cache))

    session = fastf1.get_session(args.year, args.event, args.session)
    session.load(laps=True, telemetry=True, weather=False, messages=False)

    try:
        lap = session.laps.pick_fastest()
    except fastf1.exceptions.DataNotLoadedError:
        raise SystemExit(
            "No timing data loaded. FastF1 3.9+ needs an F1 account for the "
            "archive: run `python -m fastf1 auth f1tv --authenticate --method browser` "
            "(uses the companion extension), or set F1_USERNAME and F1_PASSWORD, then retry."
        ) from None
    if lap is None or lap.empty:
        raise SystemExit("Session has no timed laps to build an outline from.")
    pos = lap.get_pos_data()
    circuit = session.get_circuit_info()

    track = rotate(pos[["X", "Y"]].to_numpy(dtype=float), circuit.rotation)
    # Corner labels sit LABEL_OFFSET off the racing line, pushed out along
    # each corner's angle (same approach as FastF1's annotated track map
    # example), so the numbers don't overlap the track.
    c = circuit.corners
    angles = np.radians(c["Angle"].to_numpy(dtype=float))
    offsets = np.column_stack([np.cos(angles), np.sin(angles)]) * LABEL_OFFSET
    corners = rotate(c[["X", "Y"]].to_numpy(dtype=float) + offsets, circuit.rotation)

    # SVG's y axis points down; flip here so the frontend can draw as-is.
    track[:, 1] *= -1
    corners[:, 1] *= -1

    outline = {
        "circuit": session.event["Location"],
        "event": session.event["EventName"],
        "source": (
            f"FastF1 {fastf1.__version__}: {args.year} {session.event['EventName']} "
            f"{session.name}, fastest lap ({lap['Driver']})"
        ),
        "units": "decimetres (F1 position feed), rotated, y flipped for SVG",
        "rotation_deg": float(circuit.rotation),
        # The lap's first sample is at the start/finish line, in the
        # direction of travel.
        "points": [[round(x, 1), round(y, 1)] for x, y in track],
        # x/y are label positions, already offset from the line.
        "corners": [
            {
                "number": int(row.Number),
                "letter": str(row.Letter or ""),
                "x": round(float(cx), 1),
                "y": round(float(cy), 1),
            }
            for row, (cx, cy) in zip(circuit.corners.itertuples(), corners)
        ],
    }

    args.out.parent.mkdir(parents=True, exist_ok=True)
    text = json.dumps(outline, indent=1, ensure_ascii=False)
    # One [x, y] pair per line keeps the file short and diffs readable.
    text = re.sub(r"\[\s+(-?[\d.]+),\s+(-?[\d.]+)\s+\]", r"[\1, \2]", text)
    args.out.write_text(text + "\n", encoding="utf-8")
    print(f"Wrote {len(outline['points'])} points, {len(outline['corners'])} corners to {args.out}")


if __name__ == "__main__":
    main()
