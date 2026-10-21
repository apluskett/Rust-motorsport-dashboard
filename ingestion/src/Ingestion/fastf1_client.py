import fastf1


def main():
    session = fastf1.get_session(2026, "Bahrain", "R")
    session.load()

    print(session.laps.head())


if __name__ == "__main__":
    main()
