def validate_lap_record(record: dict) -> bool:
    """Returns True if record passes soft sanity checks, False if it should be dropped."""
    lap_duration = record.get("lap_duration")
    if lap_duration is None:
        return True  # no duration to check yet (e.g. in-progress lap), not invalid

    # Real bounds from tonight's Monza research
    if not (50 <= lap_duration <= 180):
        return False

    for sector_key in ("duration_sector_1", "duration_sector_2", "duration_sector_3"):
        val = record.get(sector_key)
        if val is not None and val < 0:
            return False

    return True


if __name__ == "__main__":
    test_records = [
        {"lap_duration": 83.6, "duration_sector_1": 27.1},
        {"lap_duration": 30.0},
        {"lap_duration": 83.6, "duration_sector_1": -5.0},
    ]
    for record in test_records:
        print(validate_lap_record(record))
