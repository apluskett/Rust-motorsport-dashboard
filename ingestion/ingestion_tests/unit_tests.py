def test_records():
    test_records = [
        {"lap_duration": 83.6, "duration_sector_1": 27.1},  # valid
        {"lap_duration": 30.0},  # invalid: too fast
        {"lap_duration": 83.6, "duration_sector_1": -5.0},  # invalid: negative sector
    ]

    return test_records
