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
//!
//! `track_status` messages are kept as a timeline of flag changes. A lap run
//! even partly behind a safety car, VSC or red flag is not race pace, so it
//! is left out of the pace estimate. That check is by time, not by arrival
//! order: ingestion resends the whole flag history on every reconnect, and
//! a flag change can arrive just after a lap that it covered.

use std::collections::{BTreeMap, VecDeque};

use chrono::DateTime;

use super::state::{
    CarPosition, CarPositions, Flag, FlagScope, FlagState, RaceControl, RaceState, SessionStart,
    SessionStatus, TrackOutline, TrackStatus, Weather,
};

/// Clean laps kept per driver for estimating pace.
const RECENT_LAPS: usize = 5;

#[derive(Debug, Clone, PartialEq)]
pub struct SessionMeta {
    pub season: u32,
    pub event_name: String,
    pub session_type: String,
    pub total_laps: Option<u32>,
    /// F1's session status; `None` when ingestion doesn't send it.
    pub status: Option<SessionStatus>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RosterEntry {
    pub code: Option<String>,
    pub full_name: Option<String>,
    pub team: Option<String>,
}

/// One completed lap, as it was when the car crossed the line. The tyre fit
/// (`simulation/tyre_fit.rs`) works from these.
#[derive(Debug, Clone, PartialEq)]
pub struct LapRecord {
    /// Laps completed, this one included.
    pub lap: u32,
    pub lap_ms: i64,
    pub compound: Option<String>,
    pub tyre_age_laps: Option<u32>,
    /// Running order and gap when the lap finished.
    pub position: Option<u32>,
    pub gap_to_leader_ms: Option<i64>,
    /// The lap included a pit entry or exit.
    pub pit: bool,
    /// Run even partly behind a safety car, VSC or red flag.
    pub neutralised: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DriverLive {
    pub position: Option<u32>,
    /// Laps completed.
    pub lap_number: Option<u32>,
    /// When the car last crossed the line (epoch ms, F1's clock): the
    /// update that raised `lap_number`. With `LiveRace::clock_ms`, how far
    /// round its lap it is, for a map with no position feed.
    pub lap_started_ms: Option<i64>,
    pub gap_to_leader_ms: Option<i64>,
    pub compound: Option<String>,
    pub tyre_age_laps: Option<u32>,
    pub pit_in: bool,
    pub pit_out: bool,
    pub last_sector: Option<u32>,
    pub last_sector_time_ms: Option<i64>,
    pub last_lap_time_ms: Option<i64>,
    /// Latest time of each sector (S1, S2, S3), as the car completes them.
    pub sectors_ms: [Option<i64>; 3],
    /// Fastest time of each sector this session.
    pub best_sectors_ms: [Option<i64>; 3],
    /// Fastest lap this session.
    pub best_lap_ms: Option<i64>,
    /// Recent laps with no pit entry or exit in them, and not run under a
    /// safety car, VSC or red flag, oldest first.
    pub recent_laps_ms: VecDeque<i64>,
    /// Laps left out of pace because the field was neutralised.
    pub neutralised_laps: u32,
    /// Every completed lap this session with a lap count, pit and
    /// neutralised laps included (flagged), oldest first.
    pub lap_history: Vec<LapRecord>,
    /// Times this car entered the pit lane this session.
    pub pit_stops: u32,
    /// Out of the race (F1's Retired or Stopped).
    pub retired: bool,
    pub recorded_at: String,
    /// The lap in progress included a pit entry or exit.
    lap_touched_pit: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveError {
    /// The driver is not in this session's roster.
    UnknownDriver(u32),
    /// A `recorded_at` that isn't an RFC 3339 timestamp.
    BadTimestamp(String),
}

/// Milliseconds since the Unix epoch, from an RFC 3339 timestamp.
pub(super) fn epoch_ms(timestamp: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(timestamp)
        .ok()
        .map(|t| t.timestamp_millis())
}

#[derive(Debug, Clone, Default)]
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
    /// The session has been `Started` at some point (lights out). Stays
    /// set through a red flag: the race already began.
    pub lights_out: bool,
    /// Flag changes this session as (epoch ms, state), in time order. Each
    /// state lasts until the next change; before the first, green.
    pub flags: Vec<(i64, FlagState)>,
    /// Newest place on track of each car, from `car_positions`.
    pub positions: BTreeMap<u32, CarPosition>,
    /// Each car's recent places as (epoch ms, x, y), oldest first, covering
    /// the last `TRAIL_MS`: the dashboard plays these back slightly behind
    /// live so cars move on F1's real timeline.
    pub trails: BTreeMap<u32, VecDeque<(i64, i64, i64)>>,
    /// Newest weather reading this session.
    pub weather: Option<Weather>,
    /// Race-control flags this session as (epoch ms, flag), in time order.
    pub race_control: Vec<(i64, RaceControl)>,
    /// The circuit's outline for the track map, from `track_outline`.
    /// Kept across sessions of the same event (same circuit).
    pub track_outline: Option<std::sync::Arc<TrackOutline>>,
    /// The newest F1 timestamp seen in any message: "now" on the race's
    /// own clock, so flags age correctly in a replay too.
    pub clock_ms: Option<i64>,
    /// The newest F1 time any car was in the pit lane (an update with
    /// `pit_in` or `pit_out` set). A stop moves the cars around it too.
    pub pit_lane_ms: Option<i64>,
}

/// How long a flag shown to one car stays shown, after race control's
/// message (F1 re-waves a blue flag every few seconds while it applies).
const BLUE_FLAG_MS: i64 = 15_000;
const BLACK_AND_WHITE_MS: i64 = 30_000;
/// Race-control flags kept per session.
const MAX_RACE_CONTROL: usize = 2_000;

/// How much position history each car keeps for playback.
pub const TRAIL_MS: i64 = 4_000;

/// How long after a safety car, VSC, red flag or any car's pit stop the
/// running order is still reshuffling: longer than any green-flag lap.
const SETTLING_MS: i64 = 120_000;

impl LiveRace {
    /// A `session_start` was stored as `session_id`.
    ///
    /// Ingestion resends `session_start` on every reconnect and when total
    /// laps changes. The same session id means the same session: keep what
    /// we know about each car. A different id is a new session: start over.
    pub fn apply_session(&mut self, session_id: i64, start: &SessionStart) {
        if self.session_id != Some(session_id) {
            self.drivers.clear();
            self.positions.clear();
            self.trails.clear();
            self.race_started = false;
            self.lights_out = false;
            self.flags.clear();
            self.weather = None;
            self.race_control.clear();
            self.clock_ms = None;
            self.pit_lane_ms = None;
            // Another event is another circuit.
            if self
                .track_outline
                .as_ref()
                .is_some_and(|o| o.season != start.season || o.event_name != start.event_name)
            {
                self.track_outline = None;
            }
        }
        if start.status == Some(SessionStatus::Started) {
            self.lights_out = true;
        }
        self.session_id = Some(session_id);
        self.session = Some(SessionMeta {
            season: start.season,
            event_name: start.event_name.clone(),
            session_type: start.session_type.clone(),
            total_laps: start.total_laps,
            status: start.status,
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

    /// Store the circuit's outline. Refused (`Err` with the reason) unless
    /// it is for this session's event. Doesn't bump `version`: no number on
    /// the board changes, and the outline goes to dashboards on its own.
    pub fn apply_track_outline(&mut self, outline: TrackOutline) -> Result<(), String> {
        let session = self.session.as_ref().ok_or("no session_start yet")?;
        if session.season != outline.season || session.event_name != outline.event_name {
            return Err(format!(
                "outline is for {} {}, the session is {} {}",
                outline.season, outline.event_name, session.season, session.event_name
            ));
        }
        self.track_outline = Some(std::sync::Arc::new(outline));
        Ok(())
    }

    /// Record a flag change. A change already recorded (ingestion resends
    /// the history on every reconnect) is a no-op.
    pub fn apply_track_status(&mut self, status: &TrackStatus) -> Result<(), LiveError> {
        let at = epoch_ms(&status.recorded_at)
            .ok_or_else(|| LiveError::BadTimestamp(status.recorded_at.clone()))?;
        let change = (at, status.status);
        if self.flags.contains(&change) {
            return Ok(());
        }
        // After every change at the same instant, so arrival order breaks ties.
        let index = self.flags.partition_point(|&(t, _)| t <= at);
        self.flags.insert(index, change);
        self.tick(at);
        self.version += 1;
        Ok(())
    }

    /// Store car position samples. Cars not in the roster, and samples
    /// with an unreadable timestamp, are skipped rather than an error: the
    /// map just has nothing to draw for them. Positions don't change the
    /// race (no version bump), so they never cause a new simulation run;
    /// they only move dots on the map. Returns how many car places were
    /// stored.
    pub fn apply_positions(&mut self, update: &CarPositions) -> usize {
        let mut stored = 0;
        for sample in &update.samples {
            let Some(at) = epoch_ms(&sample.recorded_at) else {
                continue;
            };
            self.tick(at);
            for car in &sample.cars {
                if !self.roster.contains_key(&car.driver_number) {
                    continue;
                }
                let trail = self.trails.entry(car.driver_number).or_default();
                // Only move forward in time: a resent or late sample is old news.
                if trail.back().is_some_and(|&(t, _, _)| t >= at) {
                    continue;
                }
                trail.push_back((at, car.x, car.y));
                while trail.front().is_some_and(|&(t, _, _)| t < at - TRAIL_MS) {
                    trail.pop_front();
                }
                self.positions.insert(car.driver_number, *car);
                stored += 1;
            }
        }
        stored
    }

    fn tick(&mut self, at_ms: i64) {
        self.clock_ms = Some(self.clock_ms.map_or(at_ms, |c| c.max(at_ms)));
    }

    /// Record a race-control flag; one already held (same time and text,
    /// as resent on a reconnect) is a no-op.
    pub fn apply_race_control(&mut self, flag: &RaceControl) -> Result<(), LiveError> {
        let at = epoch_ms(&flag.recorded_at)
            .ok_or_else(|| LiveError::BadTimestamp(flag.recorded_at.clone()))?;
        if self
            .race_control
            .iter()
            .any(|(t, f)| *t == at && f.message == flag.message && f.flag == flag.flag)
        {
            return Ok(());
        }
        let index = self.race_control.partition_point(|&(t, _)| t <= at);
        self.race_control.insert(index, (at, flag.clone()));
        if self.race_control.len() > MAX_RACE_CONTROL {
            self.race_control.remove(0);
        }
        self.tick(at);
        Ok(())
    }

    pub fn apply_weather(&mut self, weather: &Weather) -> Result<(), LiveError> {
        let at = epoch_ms(&weather.recorded_at)
            .ok_or_else(|| LiveError::BadTimestamp(weather.recorded_at.clone()))?;
        self.weather = Some(weather.clone());
        self.tick(at);
        Ok(())
    }

    /// The flag race control is showing car `driver` now, if any: the
    /// newest driver flag for it, while it lasts (blue 15 s, black and
    /// white 30 s, black and black-and-orange the rest of the session).
    pub fn driver_flag(&self, driver: u32) -> Option<&RaceControl> {
        let now = self.clock_ms?;
        let (at, flag) = self
            .race_control
            .iter()
            .rev()
            .find(|(_, f)| f.scope == FlagScope::Driver && f.driver_number == Some(driver))?;
        let lasts = match flag.flag {
            Flag::Blue => BLUE_FLAG_MS,
            Flag::BlackAndWhite => BLACK_AND_WHITE_MS,
            Flag::Black | Flag::BlackAndOrange => i64::MAX,
            _ => return None,
        };
        (now.saturating_sub(*at) <= lasts).then_some(flag)
    }

    /// The chequered flag is out: race control's latest track-wide
    /// chequered or green flag is the chequered. Qualifying is one session
    /// with three parts, each ending in a chequered flag; the next part
    /// opens with "GREEN LIGHT - PIT EXIT OPEN", a track green, so the end
    /// of Q1 no longer counts once Q2 starts. A race has no green after it.
    pub fn chequered(&self) -> bool {
        self.race_control
            .iter()
            .rev()
            .filter(|(_, f)| f.scope == FlagScope::Track)
            .find(|(_, f)| matches!(f.flag, Flag::Chequered | Flag::Green))
            .is_some_and(|(_, f)| f.flag == Flag::Chequered)
    }

    /// The flag state now: the latest change, or green before any.
    pub fn flag(&self) -> FlagState {
        self.flags.last().map_or(FlagState::Green, |&(_, f)| f)
    }

    /// Whether the field was neutralised at any moment in [start, end].
    fn neutralised_between(&self, start: i64, end: i64) -> bool {
        self.flags.iter().enumerate().any(|(i, &(from, flag))| {
            let until = self.flags.get(i + 1).map_or(i64::MAX, |&(t, _)| t);
            flag.neutralised() && from <= end && until > start
        })
    }

    /// Whether a big change of place within one lap would be suspicious
    /// for an update recorded at `recorded_at`: it is a race, and in the
    /// last two minutes there was no safety car, VSC or red flag and no car
    /// in the pit lane. Practice and qualifying are ordered by lap time, so
    /// places jump there whenever someone sets a lap. An unreadable time
    /// can't be judged, so it isn't.
    pub fn order_settled(&self, recorded_at: &str) -> bool {
        let Some(at) = epoch_ms(recorded_at) else {
            return false;
        };
        self.session.as_ref().is_some_and(|s| s.session_type == "R")
            && !self.neutralised_between(at - SETTLING_MS, at)
            && self.pit_lane_ms.is_none_or(|p| at - p > SETTLING_MS)
    }

    /// Merge one validated timing update.
    pub fn apply_timing(&mut self, update: &RaceState) -> Result<(), LiveError> {
        if !self.roster.contains_key(&update.driver_number) {
            return Err(LiveError::UnknownDriver(update.driver_number));
        }
        // A completed lap spans [recorded_at - lap time, recorded_at]. With
        // no readable timestamp the lap is kept; grid.rs's slow-lap filter
        // is still there behind this.
        let lap_neutralised = update.lap_time_ms.is_some_and(|lap_ms| {
            epoch_ms(&update.recorded_at)
                .is_some_and(|end| self.neutralised_between(end - lap_ms, end))
        });
        if update.lap_number.is_some() {
            self.race_started = true;
        }
        if let Some(at) = epoch_ms(&update.recorded_at) {
            self.tick(at);
            if update.pit_in || update.pit_out {
                self.pit_lane_ms = Some(self.pit_lane_ms.map_or(at, |p| p.max(at)));
            }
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

        // A rise in the lap count is a crossing. So is a car's first count
        // of 1 (F1 sends none before its first crossing). A first count of
        // 10 means we joined mid-session: when it crossed is unknown.
        let crossed = match (car.lap_number, update.lap_number) {
            (Some(before), Some(now)) => now > before,
            (None, Some(now)) => now <= 1,
            _ => false,
        };
        if crossed && let Some(at) = epoch_ms(&update.recorded_at) {
            car.lap_started_ms = Some(at);
        }
        car.position = update.position;
        car.lap_number = update.lap_number;
        car.gap_to_leader_ms = update.gap_to_leader_ms;
        car.compound = update.compound.clone();
        car.tyre_age_laps = update.tyre_age_laps;
        car.pit_in = update.pit_in;
        car.pit_out = update.pit_out;
        car.retired = update.retired;
        car.recorded_at = update.recorded_at.clone();

        if let Some(sector) = update.sector {
            car.last_sector = Some(sector);
            car.last_sector_time_ms = update.sector_time_ms;
            if let (Some(i), Some(ms)) = (
                (sector as usize).checked_sub(1).filter(|&i| i < 3),
                update.sector_time_ms,
            ) {
                car.sectors_ms[i] = Some(ms);
                car.best_sectors_ms[i] = Some(car.best_sectors_ms[i].map_or(ms, |b| b.min(ms)));
            }
        }
        if let Some(lap_ms) = update.lap_time_ms {
            if let Some(lap) = update.lap_number {
                // The same lap again (a resend) replaces the first copy,
                // keeping what the first copy knew about pits and flags.
                let resent = car
                    .lap_history
                    .pop_if(|r| r.lap == lap)
                    .map_or((false, false), |r| (r.pit, r.neutralised));
                car.lap_history.push(LapRecord {
                    lap,
                    lap_ms,
                    compound: update.compound.clone(),
                    tyre_age_laps: update.tyre_age_laps,
                    position: update.position,
                    gap_to_leader_ms: update.gap_to_leader_ms,
                    pit: car.lap_touched_pit || resent.0,
                    neutralised: lap_neutralised || resent.1,
                });
            }
            car.last_lap_time_ms = Some(lap_ms);
            car.best_lap_ms = Some(car.best_lap_ms.map_or(lap_ms, |b| b.min(lap_ms)));
            // In- and out-laps are tens of seconds slow; they would wreck
            // the pace estimate.
            if lap_neutralised {
                car.neutralised_laps += 1;
            } else if !car.lap_touched_pit {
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
            status: None,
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
            retired: false,
        }
    }

    fn race() -> LiveRace {
        let mut race = LiveRace::default();
        race.apply_session(1, &start(Some(71)));
        race
    }

    #[test]
    fn a_line_crossing_is_timed_from_the_update_that_raised_the_lap() {
        let mut race = race();
        let at = |time: &str, lap| RaceState {
            recorded_at: format!("2025-11-09T17:{time}.000Z"),
            lap_number: Some(lap),
            ..update(44)
        };
        // Joined mid-session: lap 10 started before we were watching.
        race.apply_timing(&at("00:00", 10)).unwrap();
        assert_eq!(race.drivers[&44].lap_started_ms, None);
        race.apply_timing(&at("01:31", 11)).unwrap();
        let crossed = race.drivers[&44].lap_started_ms.expect("a crossing");
        // A sector time on the same lap, or a resend, isn't a crossing.
        race.apply_timing(&at("02:00", 11)).unwrap();
        assert_eq!(race.drivers[&44].lap_started_ms, Some(crossed));
        // The race clock follows the newest timestamp.
        assert_eq!(race.clock_ms, Some(crossed + 29_000));
        // A car's first count of 1 is its first crossing.
        race.apply_timing(&RaceState {
            lap_number: Some(1),
            ..update(4)
        })
        .unwrap();
        assert!(race.drivers[&4].lap_started_ms.is_some());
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
    fn lap_history_keeps_every_lap_with_its_flags() {
        let mut race = race();
        let lap = |n: u32, ms: i64| RaceState {
            lap_number: Some(n),
            lap_time_ms: Some(ms),
            ..update(4)
        };
        race.apply_timing(&lap(10, 72_000)).unwrap();
        race.apply_timing(&RaceState {
            pit_in: true,
            ..update(4)
        })
        .unwrap();
        race.apply_timing(&lap(11, 95_000)).unwrap();
        // Resent: replaces, doesn't duplicate.
        race.apply_timing(&lap(11, 95_000)).unwrap();
        // No lap count: nothing to file it under.
        race.apply_timing(&RaceState {
            lap_number: None,
            lap_time_ms: Some(71_000),
            ..update(4)
        })
        .unwrap();

        let history = &race.drivers[&4].lap_history;
        assert_eq!(history.len(), 2);
        assert_eq!((history[0].lap, history[0].pit), (10, false));
        assert_eq!((history[1].lap, history[1].pit), (11, true));
        assert_eq!(history[1].compound.as_deref(), Some("MEDIUM"));
        assert_eq!(history[1].tyre_age_laps, Some(10));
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

    fn flag(at: &str, status: FlagState) -> TrackStatus {
        TrackStatus {
            recorded_at: at.into(),
            status,
        }
    }

    /// A lap by car 4 completed at `end` ("17:MM:SS") taking `secs`.
    fn lap_at(end: &str, secs: i64) -> RaceState {
        RaceState {
            recorded_at: format!("2025-11-09T17:{end}.000Z"),
            lap_time_ms: Some(secs * 1000),
            ..update(4)
        }
    }

    /// The 2025 São Paulo GP's safety car: out 17:05:00, green 17:11:45.
    fn sao_paulo_sc(race: &mut LiveRace) {
        race.apply_track_status(&flag("2025-11-09T17:05:00.372Z", FlagState::SafetyCar))
            .unwrap();
        race.apply_track_status(&flag("2025-11-09T17:11:45.060Z", FlagState::Green))
            .unwrap();
    }

    #[test]
    fn laps_under_the_safety_car_are_left_out_of_pace() {
        let mut race = race();
        sao_paulo_sc(&mut race);
        for l in [
            lap_at("04:10", 72),  // green, before the SC
            lap_at("05:30", 75),  // SC came out during this lap
            lap_at("07:20", 110), // whole lap behind the SC
            lap_at("12:30", 85),  // started behind the SC, restart
            lap_at("13:42", 72),  // green again
        ] {
            race.apply_timing(&l).unwrap();
        }
        let car = &race.drivers[&4];
        assert_eq!(Vec::from(car.recent_laps_ms.clone()), vec![72_000, 72_000]);
        assert_eq!(car.neutralised_laps, 3);
        assert_eq!(car.last_lap_time_ms, Some(72_000));
    }

    #[test]
    fn the_order_is_settled_in_a_green_race_with_nobody_pitting() {
        let race = race();
        assert!(race.order_settled("2025-11-09T17:20:00.000Z"));
    }

    #[test]
    fn the_order_is_never_settled_outside_a_race() {
        // Practice and qualifying are ordered by lap time.
        let mut race = LiveRace::default();
        race.apply_session(
            1,
            &SessionStart {
                session_type: "Q".into(),
                ..start(None)
            },
        );
        assert!(!race.order_settled("2025-11-09T17:20:00.000Z"));
    }

    #[test]
    fn the_order_settles_two_minutes_after_a_safety_car() {
        let mut race = race();
        sao_paulo_sc(&mut race); // green again at 17:11:45
        assert!(!race.order_settled("2025-11-09T17:08:00.000Z"));
        assert!(!race.order_settled("2025-11-09T17:13:00.000Z"));
        assert!(race.order_settled("2025-11-09T17:14:00.000Z"));
    }

    #[test]
    fn the_order_settles_two_minutes_after_any_car_pits() {
        // Qatar 2026, lap 11: the seven cars ahead of car 16 pitted under the
        // VSC, and it went from P8 to P1 in one update.
        let mut race = race();
        race.apply_timing(&RaceState {
            recorded_at: "2025-11-09T17:20:00.000Z".into(),
            pit_in: true,
            ..update(44)
        })
        .unwrap();
        assert!(!race.order_settled("2025-11-09T17:20:25.000Z"));
        assert!(race.order_settled("2025-11-09T17:22:01.000Z"));
    }

    #[test]
    fn an_unreadable_time_is_not_judged() {
        assert!(!race().order_settled("yesterday"));
    }

    #[test]
    fn yellow_flags_do_not_neutralise_laps() {
        let mut race = race();
        race.apply_track_status(&flag("2025-11-09T17:04:18.385Z", FlagState::Yellow))
            .unwrap();
        race.apply_timing(&lap_at("05:00", 73)).unwrap();
        assert_eq!(race.drivers[&4].recent_laps_ms.len(), 1);
    }

    #[test]
    fn vsc_ending_still_counts_as_neutralised() {
        let mut race = race();
        race.apply_track_status(&flag("2025-11-09T17:13:34.187Z", FlagState::Vsc))
            .unwrap();
        race.apply_track_status(&flag("2025-11-09T17:16:29.004Z", FlagState::VscEnding))
            .unwrap();
        race.apply_track_status(&flag("2025-11-09T17:16:41.289Z", FlagState::Green))
            .unwrap();
        race.apply_timing(&lap_at("17:30", 80)).unwrap(); // 17:16:10 to 17:17:30
        race.apply_timing(&lap_at("18:45", 72)).unwrap(); // all green
        assert_eq!(
            Vec::from(race.drivers[&4].recent_laps_ms.clone()),
            vec![72_000]
        );
    }

    #[test]
    fn resent_history_is_not_duplicated_and_order_does_not_matter() {
        let mut first = race();
        sao_paulo_sc(&mut first);
        let v = first.version;
        sao_paulo_sc(&mut first); // reconnect resends the history
        assert_eq!(first.flags.len(), 2);
        assert_eq!(first.version, v);

        // Arriving out of order still builds the same timeline.
        let mut late = race();
        late.apply_track_status(&flag("2025-11-09T17:11:45.060Z", FlagState::Green))
            .unwrap();
        late.apply_track_status(&flag("2025-11-09T17:05:00.372Z", FlagState::SafetyCar))
            .unwrap();
        assert_eq!(late.flags, first.flags);
        assert_eq!(late.flag(), FlagState::Green);
    }

    #[test]
    fn a_bad_track_status_timestamp_is_rejected() {
        let mut race = race();
        assert_eq!(
            race.apply_track_status(&flag("yesterday", FlagState::SafetyCar)),
            Err(LiveError::BadTimestamp("yesterday".into()))
        );
        assert!(race.flags.is_empty());
    }

    #[test]
    fn a_new_session_forgets_the_old_flags() {
        let mut race = race();
        sao_paulo_sc(&mut race);
        race.apply_session(1, &start(Some(71)));
        assert_eq!(race.flags.len(), 2);
        race.apply_session(2, &start(Some(71)));
        assert!(race.flags.is_empty());
        assert_eq!(race.flag(), FlagState::Green);
    }

    use super::super::state::PositionSample;

    fn sample(at: &str, cars: &[(u32, i64)]) -> PositionSample {
        PositionSample {
            recorded_at: at.into(),
            cars: cars
                .iter()
                .map(|&(n, x)| CarPosition {
                    driver_number: n,
                    x,
                    y: -x,
                    on_track: true,
                })
                .collect(),
        }
    }

    #[test]
    fn positions_are_stored_for_known_cars_without_a_new_version() {
        let mut race = race();
        let before = race.version;
        let stored = race.apply_positions(&CarPositions {
            samples: vec![
                sample("2025-11-09T17:20:00.900Z", &[(44, 5), (99, 0)]),
                sample("2025-11-09T17:20:01.150Z", &[(44, 10)]),
            ],
        });
        assert_eq!(stored, 2);
        assert_eq!(race.positions[&44].x, 10);
        assert!(!race.positions.contains_key(&99));
        assert_eq!(race.version, before);
        let trail: Vec<i64> = race.trails[&44].iter().map(|&(_, x, _)| x).collect();
        assert_eq!(trail, [5, 10]);

        race.apply_session(8, &start(Some(71)));
        assert!(race.positions.is_empty() && race.trails.is_empty());
    }

    #[test]
    fn trails_keep_only_recent_new_samples() {
        let mut race = race();
        for (at, x) in [
            ("2025-11-09T17:20:00.000Z", 1),
            ("2025-11-09T17:20:02.000Z", 2),
            ("2025-11-09T17:20:01.000Z", 99), // late: older than the newest
            ("2025-11-09T17:20:05.000Z", 3),
            ("bad", 4),
        ] {
            race.apply_positions(&CarPositions {
                samples: vec![sample(at, &[(44, x)])],
            });
        }
        let trail: Vec<i64> = race.trails[&44].iter().map(|&(_, x, _)| x).collect();
        // 17:20:00 is more than TRAIL_MS before 17:20:05.
        assert_eq!(trail, [2, 3]);
        assert_eq!(race.positions[&44].x, 3);
    }

    #[test]
    fn sector_and_lap_bests_are_kept() {
        let mut race = race();
        for (sector, ms, lap) in [
            (1, 28_000, None),
            (2, 30_000, None),
            (3, 18_000, Some(76_000)),
            (1, 27_500, None),
            (2, 30_400, None),
            (3, 17_900, Some(75_800)),
            (1, 29_000, None),
        ] {
            race.apply_timing(&RaceState {
                sector: Some(sector),
                sector_time_ms: Some(ms),
                lap_time_ms: lap,
                ..update(44)
            })
            .unwrap();
        }
        let car = &race.drivers[&44];
        assert_eq!(car.sectors_ms, [Some(29_000), Some(30_400), Some(17_900)]);
        assert_eq!(
            car.best_sectors_ms,
            [Some(27_500), Some(30_000), Some(17_900)]
        );
        assert_eq!(car.best_lap_ms, Some(75_800));
    }

    #[test]
    fn a_retired_car_is_marked() {
        let mut race = race();
        race.apply_timing(&RaceState {
            retired: true,
            ..update(44)
        })
        .unwrap();
        assert!(race.drivers[&44].retired);
    }

    #[test]
    fn version_bumps_on_every_change() {
        let mut race = race();
        let v = race.version;
        race.apply_timing(&update(4)).unwrap();
        assert_eq!(race.version, v + 1);
    }

    fn flag_for(driver: u32, flag: Flag, at: &str) -> RaceControl {
        RaceControl {
            recorded_at: at.into(),
            flag,
            scope: FlagScope::Driver,
            sector: None,
            driver_number: Some(driver),
            lap: None,
            message: format!("{flag:?} FLAG FOR CAR {driver}"),
        }
    }

    #[test]
    fn a_blue_flag_lasts_a_few_seconds_on_the_race_clock() {
        let mut race = race();
        race.apply_race_control(&flag_for(4, Flag::Blue, "2025-11-09T17:00:00.000Z"))
            .unwrap();
        assert_eq!(race.driver_flag(4).map(|f| f.flag), Some(Flag::Blue));
        assert_eq!(race.driver_flag(44), None, "only that car");
        // Resent on a reconnect: still one.
        race.apply_race_control(&flag_for(4, Flag::Blue, "2025-11-09T17:00:00.000Z"))
            .unwrap();
        assert_eq!(race.race_control.len(), 1);
        // 20 s later on F1's clock: gone.
        race.apply_timing(&RaceState {
            recorded_at: "2025-11-09T17:00:20.000Z".into(),
            ..update(44)
        })
        .unwrap();
        assert_eq!(race.driver_flag(4), None);
        // A black flag stays.
        race.apply_race_control(&flag_for(44, Flag::Black, "2025-11-09T17:00:21.000Z"))
            .unwrap();
        race.apply_timing(&RaceState {
            recorded_at: "2025-11-09T18:00:00.000Z".into(),
            ..update(4)
        })
        .unwrap();
        assert_eq!(race.driver_flag(44).map(|f| f.flag), Some(Flag::Black));
    }

    #[test]
    fn the_next_qualifying_part_takes_the_chequered_flag_in() {
        let track = |flag, at: &str| RaceControl {
            scope: FlagScope::Track,
            driver_number: None,
            ..flag_for(0, flag, at)
        };
        let mut quali = race();
        quali
            .apply_race_control(&track(Flag::Green, "2025-11-09T17:00:00.000Z"))
            .unwrap();
        assert!(!quali.chequered(), "Q1 running");
        quali
            .apply_race_control(&track(Flag::Chequered, "2025-11-09T17:18:00.000Z"))
            .unwrap();
        assert!(quali.chequered(), "end of Q1");
        // A car's own flag in between changes nothing.
        quali
            .apply_race_control(&flag_for(4, Flag::Blue, "2025-11-09T17:19:00.000Z"))
            .unwrap();
        assert!(quali.chequered());
        quali
            .apply_race_control(&track(Flag::Green, "2025-11-09T17:25:00.000Z"))
            .unwrap();
        assert!(!quali.chequered(), "Q2 started");
        quali
            .apply_race_control(&track(Flag::Chequered, "2025-11-09T17:40:00.000Z"))
            .unwrap();
        assert!(quali.chequered(), "end of Q2");
        // Messages can arrive out of order; the race clock decides.
        quali
            .apply_race_control(&track(Flag::Green, "2025-11-09T17:30:00.000Z"))
            .unwrap();
        assert!(quali.chequered(), "a green from mid-Q2 doesn't reopen it");
    }

    #[test]
    fn chequered_and_weather_belong_to_the_session() {
        let mut race = race();
        race.apply_race_control(&RaceControl {
            scope: FlagScope::Track,
            driver_number: None,
            ..flag_for(0, Flag::Chequered, "2025-11-09T18:35:00.000Z")
        })
        .unwrap();
        race.apply_weather(&Weather {
            recorded_at: "2025-11-09T18:35:00.000Z".into(),
            air_temp_c: Some(25.0),
            track_temp_c: Some(40.0),
            humidity_pct: None,
            pressure_hpa: None,
            rainfall: Some(false),
            wind_speed_ms: None,
            wind_direction_deg: None,
        })
        .unwrap();
        assert!(race.chequered());
        assert!(race.weather.is_some());
        race.apply_session(2, &start(Some(71)));
        assert!(!race.chequered());
        assert!(race.weather.is_none());
    }
}
