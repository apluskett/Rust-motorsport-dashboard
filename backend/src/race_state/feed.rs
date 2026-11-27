//! Contract messages applied to a [`LiveRace`] with no database and no
//! socket: the same parsing and validation the ingest handler does, for
//! data that doesn't arrive live.
//!
//! Used by the historic (bring-your-own-data) replay, which plays a file
//! into a private `LiveRace` per viewer, and by the backtest, which plays a
//! whole race to score predictions against the result.
//!
//! The ingest handler in `main.rs` stays the path for live data: it also
//! persists, acks and buffers snapshots, which none of these callers want.

use std::collections::BTreeMap;

use super::live::{LiveError, LiveRace};
use super::state::{
    CarPositions, RaceControl, RaceMessage, RaceState, SessionStart, TrackOutline, TrackStatus,
    Weather,
};
use super::validation::{
    validate_race_control, validate_race_state, validate_track_outline, validate_weather,
};

/// What a message did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Applied {
    /// A session_start for a new session (`true`) or the same one again.
    Session {
        new: bool,
    },
    Timing,
    TrackStatus,
    Positions,
    RaceControl,
    Weather,
    /// A track outline for this session's circuit (`LiveRace::track_outline`).
    TrackOutline,
    Heartbeat,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeedError {
    /// Not JSON, or not an envelope.
    Malformed(String),
    UnsupportedVersion(u32),
    UnknownType(String),
    /// Timing, flags or positions before any session_start.
    SessionNotStarted,
    /// Parsed, but failed `race_state` validation.
    FailedValidation(String),
    UnknownDriver(u32),
}

impl std::fmt::Display for FeedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Malformed(e) => write!(f, "malformed message: {e}"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported contract version {v}"),
            Self::UnknownType(t) => write!(f, "unknown message type {t:?}"),
            Self::SessionNotStarted => write!(f, "no session_start yet"),
            Self::FailedValidation(e) => write!(f, "failed validation: {e}"),
            Self::UnknownDriver(n) => write!(f, "driver {n} is not in the session"),
        }
    }
}

/// A `LiveRace` fed from contract messages. Sessions get ids of their own
/// (there is no database to hand them out): the same season, event and
/// session type is the same session, as in the `sessions` table.
#[derive(Debug, Default)]
pub struct Feed {
    pub live: LiveRace,
    sessions: BTreeMap<(u32, String, String), i64>,
}

impl Feed {
    /// Apply one line of a messages file (one JSON envelope).
    #[cfg(test)]
    pub fn apply_line(&mut self, line: &str) -> Result<Applied, FeedError> {
        let message: RaceMessage =
            serde_json::from_str(line).map_err(|e| FeedError::Malformed(e.to_string()))?;
        self.apply(message)
    }

    pub fn apply(&mut self, message: RaceMessage) -> Result<Applied, FeedError> {
        if message.v != 1 {
            return Err(FeedError::UnsupportedVersion(message.v));
        }
        let parse_err = |e: serde_json::Error| FeedError::Malformed(e.to_string());
        let kind = message.message_type.as_str();
        if kind != "session_start" && kind != "heartbeat" && self.live.session_id.is_none() {
            return Err(FeedError::SessionNotStarted);
        }
        match kind {
            "session_start" => {
                let start: SessionStart =
                    serde_json::from_value(message.payload).map_err(parse_err)?;
                let key = (
                    start.season,
                    start.event_name.clone(),
                    start.session_type.clone(),
                );
                let next = self.sessions.len() as i64 + 1;
                let id = *self.sessions.entry(key).or_insert(next);
                let new = self.live.session_id != Some(id);
                self.live.apply_session(id, &start);
                Ok(Applied::Session { new })
            }
            "timing_update" => {
                let update: RaceState =
                    serde_json::from_value(message.payload).map_err(parse_err)?;
                validate_race_state(&update).map_err(FeedError::FailedValidation)?;
                self.live.apply_timing(&update).map_err(|e| match e {
                    LiveError::UnknownDriver(n) => FeedError::UnknownDriver(n),
                    LiveError::BadTimestamp(t) => FeedError::FailedValidation(t),
                })?;
                Ok(Applied::Timing)
            }
            "track_status" => {
                let status: TrackStatus =
                    serde_json::from_value(message.payload).map_err(parse_err)?;
                self.live
                    .apply_track_status(&status)
                    .map_err(|e| FeedError::FailedValidation(format!("{e:?}")))?;
                Ok(Applied::TrackStatus)
            }
            "car_positions" => {
                let positions: CarPositions =
                    serde_json::from_value(message.payload).map_err(parse_err)?;
                self.live.apply_positions(&positions);
                Ok(Applied::Positions)
            }
            "race_control" => {
                let flag: RaceControl =
                    serde_json::from_value(message.payload).map_err(parse_err)?;
                validate_race_control(&flag).map_err(FeedError::FailedValidation)?;
                self.live
                    .apply_race_control(&flag)
                    .map_err(|e| FeedError::FailedValidation(format!("{e:?}")))?;
                Ok(Applied::RaceControl)
            }
            "weather" => {
                let weather: Weather =
                    serde_json::from_value(message.payload).map_err(parse_err)?;
                validate_weather(&weather).map_err(FeedError::FailedValidation)?;
                self.live
                    .apply_weather(&weather)
                    .map_err(|e| FeedError::FailedValidation(format!("{e:?}")))?;
                Ok(Applied::Weather)
            }
            "track_outline" => {
                let outline: TrackOutline =
                    serde_json::from_value(message.payload).map_err(parse_err)?;
                validate_track_outline(&outline).map_err(FeedError::FailedValidation)?;
                self.live
                    .apply_track_outline(outline)
                    .map_err(FeedError::FailedValidation)?;
                Ok(Applied::TrackOutline)
            }
            "heartbeat" => Ok(Applied::Heartbeat),
            other => Err(FeedError::UnknownType(other.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(event: &str) -> String {
        format!(
            r#"{{"v":1,"type":"session_start","seq":1,"sent_at":"2026-11-22T04:00:00.000Z",
            "payload":{{"season":2026,"event_name":"{event}","session_type":"R","circuit":null,
            "started_at":null,"total_laps":50,"source":"test",
            "drivers":[{{"driver_number":1,"code":"VER","full_name":null,"team":null}}]}}}}"#
        )
    }

    fn timing(driver: u32, position: u32) -> String {
        format!(
            r#"{{"v":1,"type":"timing_update","seq":2,"sent_at":"2026-11-22T04:01:00.000Z",
            "payload":{{"driver_number":{driver},"recorded_at":"2026-11-22T04:01:00.000Z",
            "lap_number":3,"position":{position},"sector":null,"sector_time_ms":null,
            "lap_time_ms":95000,"gap_to_leader_ms":0,"compound":"MEDIUM","tyre_age_laps":3,
            "pit_in":false,"pit_out":false}}}}"#
        )
    }

    #[test]
    fn plays_a_session_into_the_live_race() {
        let mut feed = Feed::default();
        assert_eq!(
            feed.apply_line(&session("Las Vegas Grand Prix")),
            Ok(Applied::Session { new: true })
        );
        assert_eq!(feed.apply_line(&timing(1, 1)), Ok(Applied::Timing));
        assert_eq!(feed.live.drivers[&1].lap_history.len(), 1);
        // Resent: same session, cars kept.
        assert_eq!(
            feed.apply_line(&session("Las Vegas Grand Prix")),
            Ok(Applied::Session { new: false })
        );
        assert_eq!(feed.live.drivers.len(), 1);
        // A different event is a new session.
        assert_eq!(
            feed.apply_line(&session("Qatar Grand Prix")),
            Ok(Applied::Session { new: true })
        );
        assert!(feed.live.drivers.is_empty());
    }

    #[test]
    fn rejects_what_the_ingest_handler_rejects() {
        let mut feed = Feed::default();
        assert_eq!(
            feed.apply_line(&timing(1, 1)),
            Err(FeedError::SessionNotStarted)
        );
        assert!(matches!(
            feed.apply_line("not json"),
            Err(FeedError::Malformed(_))
        ));
        feed.apply_line(&session("Las Vegas Grand Prix")).unwrap();
        assert_eq!(
            feed.apply_line(&timing(44, 1)),
            Err(FeedError::UnknownDriver(44))
        );
        assert!(matches!(
            feed.apply_line(&timing(1, 99)),
            Err(FeedError::FailedValidation(_))
        ));
        let v2 = session("x").replace(r#""v":1"#, r#""v":2"#);
        assert_eq!(feed.apply_line(&v2), Err(FeedError::UnsupportedVersion(2)));
    }

    /// The contract's example outline (Singapore), re-labelled for `event`.
    fn outline(event: &str) -> String {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../contracts/examples");
        let mut message: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(format!("{dir}/track_outline.json")).unwrap(),
        )
        .unwrap();
        message["payload"]["event_name"] = event.into();
        message.to_string()
    }

    #[test]
    fn a_track_outline_is_kept_for_its_event_only() {
        let mut feed = Feed::default();
        let vegas = "Las Vegas Grand Prix";
        assert_eq!(
            feed.apply_line(&outline(vegas)),
            Err(FeedError::SessionNotStarted)
        );
        feed.apply_line(&session(vegas)).unwrap();
        // For another event's circuit: refused.
        assert!(matches!(
            feed.apply_line(&outline("Qatar Grand Prix")),
            Err(FeedError::FailedValidation(_))
        ));
        assert_eq!(feed.apply_line(&outline(vegas)), Ok(Applied::TrackOutline));
        let kept = feed.live.track_outline.clone().expect("stored");
        assert!(kept.points.len() >= 20);
        assert!(
            kept.frame()
                .starts_with(r#"{"type":"track_outline","season":2026"#)
        );

        // Qualifying then the race at the same event: same circuit, kept.
        let qualifying = session(vegas).replace(r#""session_type":"R""#, r#""session_type":"Q""#);
        assert_eq!(
            feed.apply_line(&qualifying),
            Ok(Applied::Session { new: true })
        );
        assert!(feed.live.track_outline.is_some());
        // Another event: gone.
        feed.apply_line(&session("Qatar Grand Prix")).unwrap();
        assert!(feed.live.track_outline.is_none());
    }

    #[test]
    fn a_track_outline_must_be_a_believable_lap() {
        let mut feed = Feed::default();
        feed.apply_line(&session("Singapore Grand Prix")).unwrap();
        let tiny: Vec<[i64; 2]> = (0..40).map(|i| [i, i % 2]).collect();
        let mut message: serde_json::Value =
            serde_json::from_str(&outline("Singapore Grand Prix")).unwrap();
        message["payload"]["points"] = serde_json::json!(tiny);
        assert!(matches!(
            feed.apply_line(&message.to_string()),
            Err(FeedError::FailedValidation(_))
        ));
        message["payload"]["points"] = serde_json::json!([[1, 2, 3]]);
        assert!(matches!(
            feed.apply_line(&message.to_string()),
            Err(FeedError::Malformed(_))
        ));
    }
}
