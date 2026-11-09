//! The live race: the latest known state of every car, kept in memory.
//!
//! Every validated `timing_update` lands here before it is persisted, so a
//! database outage does not stop predictions. The simulator reads a
//! snapshot of this; nothing here knows about the simulator.
//!
//! A `timing_update` carries two kinds of field (see `shaping.py` and
//! DATA_CONTRACT.md):
//! - **state** (position, gap, tyres, pit flags): always the latest known
//!   value, so each update overwrites them, `None` included.
//! - **events** (a completed sector or lap): only set on the update where it
//!   happened, so `None` means "nothing happened", not "unknown".

use std::collections::{BTreeMap, VecDeque};

use super::state::{RaceState, SessionStart};

/// Clean laps kept per driver for estimating pace.
const RECENT_LAPS: usize = 5;

#[derive(Debug, Clone, PartialEq)]
pub struct SessionMeta {
    pub season: u32,
    pub event_name: String,
    pub session_type: String,
    pub total_laps: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RosterEntry {
    pub code: Option<String>,
    pub full_name: Option<String>,
    pub team: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DriverLive {
    pub position: Option<u32>,
    /// Laps completed.
    pub lap_number: Option<u32>,
    pub gap_to_leader_ms: Option<i64>,
    pub compound: Option<String>,
    pub tyre_age_laps: Option<u32>,
    pub pit_in: bool,
    pub pit_out: bool,
    pub last_sector: Option<u32>,
    pub last_sector_time_ms: Option<i64>,
    pub last_lap_time_ms: Option<i64>,
    /// Recent laps with no pit entry or exit in them, oldest first.
    pub recent_laps_ms: VecDeque<i64>,
    /// Times this car entered the pit lane this session.
    pub pit_stops: u32,
    pub recorded_at: String,
    /// The lap in progress included a pit entry or exit.
    lap_touched_pit: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveError {
    /// The driver is not in this session's roster.
    UnknownDriver(u32),
}

#[derive(Debug, Default)]
pub struct LiveRace {
    pub session_id: Option<i64>,
    pub session: Option<SessionMeta>,
    pub roster: BTreeMap<u32, RosterEntry>,
    pub drivers: BTreeMap<u32, DriverLive>,
    /// Bumped on every change. The simulator uses it to tell whether
    /// anything is new since its last run.
    pub version: u64,
    /// Some car has a completed-lap count: the race is under way. F1 sends
    /// no lap count before the leader first crosses the line.
    pub race_started: bool,
}

impl LiveRace {
    /// A `session_start` was stored as `session_id`.
    ///
    /// Ingestion resends `session_start` on every reconnect and when total
    /// laps changes. The same session id means the same session: keep what
    /// we know about each car. A different id is a new session: start over.
    pub fn apply_session(&mut self, session_id: i64, start: &SessionStart) {
        if self.session_id != Some(session_id) {
            self.drivers.clear();
            self.race_started = false;
        }
        self.session_id = Some(session_id);
        self.session = Some(SessionMeta {
            season: start.season,
            event_name: start.event_name.clone(),
            session_type: start.session_type.clone(),
            total_laps: start.total_laps,
        });
        self.roster = start
            .drivers
            .iter()
            .map(|d| {
                (
                    d.driver_number,
                    RosterEntry {
                        code: d.code.clone(),
                        full_name: d.full_name.clone(),
                        team: d.team.clone(),
                    },
                )
            })
            .collect();
        self.version += 1;
    }

    /// Merge one validated timing update.
    pub fn apply_timing(&mut self, update: &RaceState) -> Result<(), LiveError> {
        if !self.roster.contains_key(&update.driver_number) {
            return Err(LiveError::UnknownDriver(update.driver_number));
        }
        if update.lap_number.is_some() {
            self.race_started = true;
        }
        let car = self.drivers.entry(update.driver_number).or_default();

        // Count pit entries on the rising edge only: the flag stays set for
        // every update while the car is in the pit lane. Before the start,
        // cars leave and re-enter the pit lane on reconnaissance laps (and a
        // pit-lane starter sits there); none of that is a stop.
        if update.pit_in && !car.pit_in && self.race_started {
            car.pit_stops += 1;
        }
        if (update.pit_in && !car.pit_in) || (update.pit_out && !car.pit_out) {
            car.lap_touched_pit = true;
        }

        car.position = update.position;
        car.lap_number = update.lap_number;
        car.gap_to_leader_ms = update.gap_to_leader_ms;
        car.compound = update.compound.clone();
        car.tyre_age_laps = update.tyre_age_laps;
        car.pit_in = update.pit_in;
        car.pit_out = update.pit_out;
        car.recorded_at = update.recorded_at.clone();

        if let Some(sector) = update.sector {
            car.last_sector = Some(sector);
            car.last_sector_time_ms = update.sector_time_ms;
        }
        if let Some(lap_ms) = update.lap_time_ms {
            car.last_lap_time_ms = Some(lap_ms);
            // In- and out-laps are tens of seconds slow; they would wreck
            // the pace estimate.
            if !car.lap_touched_pit {
                if car.recent_laps_ms.len() == RECENT_LAPS {
                    car.recent_laps_ms.pop_front();
                }
                car.recent_laps_ms.push_back(lap_ms);
            }
            car.lap_touched_pit = false;
        }

        self.version += 1;
        Ok(())
    }

    /// Laps the leader has completed: the race's progress.
    pub fn leader_laps(&self) -> u32 {
        let leader = self
            .drivers
            .values()
            .find(|d| d.position == Some(1))
            .and_then(|d| d.lap_number);
        leader.unwrap_or_else(|| {
            self.drivers
                .values()
                .filter_map(|d| d.lap_number)
                .max()
                .unwrap_or(0)
        })
    }

    pub fn code(&self, driver_number: u32) -> Option<&str> {
        self.roster.get(&driver_number)?.code.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::race_state::state::SessionDriver;

    fn start(total_laps: Option<u32>) -> SessionStart {
        SessionStart {
            season: 2025,
            event_name: "São Paulo Grand Prix".into(),
            session_type: "R".into(),
            circuit: None,
            started_at: None,
            total_laps,
            source: "test".into(),
            drivers: [4, 44]
                .into_iter()
                .map(|n| SessionDriver {
                    driver_number: n,
                    code: Some(format!("D{n}")),
                    full_name: None,
                    team: None,
                })
                .collect(),
        }
    }

    fn update(driver: u32) -> RaceState {
        RaceState {
            driver_number: driver,
            recorded_at: "2025-11-09T17:00:00.000Z".into(),
            lap_number: Some(10),
            position: Some(1),
            sector: None,
            sector_time_ms: None,
            lap_time_ms: None,
            gap_to_leader_ms: Some(0),
            compound: Some("MEDIUM".into()),
            tyre_age_laps: Some(10),
            pit_in: false,
            pit_out: false,
        }
    }

    fn race() -> LiveRace {
        let mut race = LiveRace::default();
        race.apply_session(1, &start(Some(71)));
        race
    }

    #[test]
    fn unknown_driver_is_rejected() {
        let mut race = race();
        assert_eq!(
            race.apply_timing(&update(99)),
            Err(LiveError::UnknownDriver(99))
        );
        assert!(race.drivers.is_empty());
    }

    #[test]
    fn state_fields_overwrite_event_fields_persist() {
        let mut race = race();
        race.apply_timing(&RaceState {
            sector: Some(2),
            sector_time_ms: Some(35_877),
            ..update(44)
        })
        .unwrap();
        race.apply_timing(&RaceState {
            position: Some(3),
            gap_to_leader_ms: None,
            ..update(44)
        })
        .unwrap();
        let car = &race.drivers[&44];
        assert_eq!(car.position, Some(3));
        assert_eq!(car.gap_to_leader_ms, None); // state: overwritten
        assert_eq!(car.last_sector, Some(2)); // event: kept
        assert_eq!(car.last_sector_time_ms, Some(35_877));
    }

    #[test]
    fn pit_laps_are_left_out_of_pace_and_stops_are_counted_once() {
        let mut race = race();
        let lap = |ms| RaceState {
            lap_time_ms: Some(ms),
            ..update(4)
        };
        race.apply_timing(&lap(72_000)).unwrap();
        // In-lap: pit flag rises during the lap, then the lap completes.
        for _ in 0..3 {
            race.apply_timing(&RaceState {
                pit_in: true,
                ..update(4)
            })
            .unwrap();
        }
        race.apply_timing(&lap(95_000)).unwrap();
        // Out-lap.
        race.apply_timing(&RaceState {
            pit_out: true,
            ..update(4)
        })
        .unwrap();
        race.apply_timing(&RaceState {
            pit_out: true,
            lap_time_ms: Some(90_000),
            ..update(4)
        })
        .unwrap();
        race.apply_timing(&lap(71_500)).unwrap();

        let car = &race.drivers[&4];
        assert_eq!(car.pit_stops, 1);
        assert_eq!(Vec::from(car.recent_laps_ms.clone()), vec![72_000, 71_500]);
        assert_eq!(car.last_lap_time_ms, Some(71_500));
    }

    #[test]
    fn pre_race_pit_lane_trips_are_not_stops() {
        let mut race = race();
        let pre_race = |pit_in| RaceState {
            lap_number: None,
            pit_in,
            ..update(4)
        };
        // Garage, out for a reconnaissance lap, back in, out to the grid.
        for flag in [true, false, true, false] {
            race.apply_timing(&pre_race(flag)).unwrap();
        }
        assert_eq!(race.drivers[&4].pit_stops, 0);
        assert!(!race.race_started);

        // The leader completes lap 1; now a pit entry is a stop.
        race.apply_timing(&update(44)).unwrap();
        race.apply_timing(&RaceState {
            pit_in: true,
            ..update(4)
        })
        .unwrap();
        assert_eq!(race.drivers[&4].pit_stops, 1);
    }

    #[test]
    fn only_the_last_few_laps_are_kept() {
        let mut race = race();
        for ms in 70_000..70_010 {
            race.apply_timing(&RaceState {
                lap_time_ms: Some(ms),
                ..update(4)
            })
            .unwrap();
        }
        assert_eq!(race.drivers[&4].recent_laps_ms.len(), RECENT_LAPS);
        assert_eq!(race.drivers[&4].recent_laps_ms.back(), Some(&70_009));
    }

    #[test]
    fn same_session_again_keeps_cars_new_session_clears_them() {
        let mut race = race();
        race.apply_timing(&update(4)).unwrap();

        race.apply_session(1, &start(Some(60))); // reconnect / shortened race
        assert!(race.drivers.contains_key(&4));
        assert_eq!(race.session.as_ref().unwrap().total_laps, Some(60));

        race.apply_session(2, &start(Some(71)));
        assert!(race.drivers.is_empty());
    }

    #[test]
    fn leader_laps_comes_from_p1() {
        let mut race = race();
        race.apply_timing(&RaceState {
            lap_number: Some(12),
            ..update(4)
        })
        .unwrap();
        race.apply_timing(&RaceState {
            position: Some(2),
            lap_number: Some(11),
            ..update(44)
        })
        .unwrap();
        assert_eq!(race.leader_laps(), 12);
    }

    #[test]
    fn version_bumps_on_every_change() {
        let mut race = race();
        let v = race.version;
        race.apply_timing(&update(4)).unwrap();
        assert_eq!(race.version, v + 1);
    }
}
