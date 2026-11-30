use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RaceState {
    pub driver_number: u32,
    pub recorded_at: String,
    pub lap_number: Option<u32>,
    pub position: Option<u32>,
    pub sector: Option<u32>,
    pub sector_time_ms: Option<i64>,
    pub lap_time_ms: Option<i64>,
    pub gap_to_leader_ms: Option<i64>,
    pub compound: Option<String>,
    pub tyre_age_laps: Option<u32>,
    pub pit_in: bool,
    pub pit_out: bool,
    /// Out of the race (F1's Retired or Stopped). Optional in the contract
    /// (added after v1), so absent means still racing.
    #[serde(default)]
    pub retired: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RaceMessage {
    pub v: u32,
    #[serde(rename = "type")]
    pub message_type: String,
    pub seq: u64,
    pub sent_at: String,
    pub payload: serde_json::Value,
}

/// The whole-track flag state, from a `track_status` message. Lasts until
/// the next one. See DATA_CONTRACT.md.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrackStatus {
    pub recorded_at: String,
    pub status: FlagState,
}

/// Cars' places on track, from a `car_positions` message: timestamped
/// samples, oldest first. See DATA_CONTRACT.md.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CarPositions {
    pub samples: Vec<PositionSample>,
}

/// Every car's place at one moment. X/Y are F1's own coordinates
/// (decimetres).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PositionSample {
    pub recorded_at: String,
    pub cars: Vec<CarPosition>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CarPosition {
    pub driver_number: u32,
    pub x: i64,
    pub y: i64,
    /// False when F1 says the car is off track (e.g. in the garage).
    pub on_track: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FlagState {
    #[default]
    Green,
    /// A yellow somewhere on track; the field is still racing.
    Yellow,
    SafetyCar,
    Red,
    Vsc,
    VscEnding,
}

impl FlagState {
    /// True when the whole field is slowed, so lap times are not race pace.
    pub fn neutralised(self) -> bool {
        matches!(
            self,
            Self::SafetyCar | Self::Red | Self::Vsc | Self::VscEnding
        )
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionStart {
    pub season: u32,
    pub event_name: String,
    pub session_type: String,
    pub circuit: Option<String>,
    pub started_at: Option<String>,
    /// Optional in the contract (added after v1), so absent means unknown.
    #[serde(default)]
    pub total_laps: Option<u32>,
    /// F1's SessionStatus. Optional (added after v1): absent means unknown.
    #[serde(default)]
    pub status: Option<SessionStatus>,
    pub source: String,
    pub drivers: Vec<SessionDriver>,
}

/// A flag from race control, from a `race_control` message. See
/// DATA_CONTRACT.md.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RaceControl {
    pub recorded_at: String,
    pub flag: Flag,
    pub scope: FlagScope,
    pub sector: Option<u32>,
    pub driver_number: Option<u32>,
    pub lap: Option<u32>,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Flag {
    Green,
    Yellow,
    DoubleYellow,
    Clear,
    Red,
    Chequered,
    Blue,
    BlackAndWhite,
    Black,
    BlackAndOrange,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FlagScope {
    Track,
    Sector,
    Driver,
}

/// The latest weather at the track, from a `weather` message.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Weather {
    pub recorded_at: String,
    pub air_temp_c: Option<f64>,
    pub track_temp_c: Option<f64>,
    pub humidity_pct: Option<f64>,
    pub pressure_hpa: Option<f64>,
    pub rainfall: Option<bool>,
    pub wind_speed_ms: Option<f64>,
    pub wind_direction_deg: Option<u32>,
}

/// The circuit's shape for the track map, from a `track_outline` message:
/// one clean lap in F1's own position coordinates (decimetres), starting
/// at the start/finish line. Ingestion takes it from an earlier session in
/// F1's archive (DATA_CONTRACT.md).
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TrackOutline {
    pub season: u32,
    pub event_name: String,
    pub circuit: Option<String>,
    pub circuit_key: Option<u32>,
    pub source: String,
    /// How long that lap took: paces cars with no position feed before
    /// they have a lap time of their own. Optional in the contract.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lap_ms: Option<u32>,
    pub points: Vec<[i64; 2]>,
}

impl TrackOutline {
    /// The outline as sent to dashboards on `/ws` and replay sockets:
    /// its fields under `"type": "track_outline"`.
    pub fn frame(&self) -> String {
        #[derive(Serialize)]
        struct Frame<'a> {
            #[serde(rename = "type")]
            kind: &'static str,
            #[serde(flatten)]
            outline: &'a TrackOutline,
        }
        serde_json::to_string(&Frame {
            kind: "track_outline",
            outline: self,
        })
        .expect("an outline always serializes")
    }
}

/// Where the session is, from F1's SessionStatus. See DATA_CONTRACT.md.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionStatus {
    /// Before the start.
    Inactive,
    /// Lights out; also after a red-flag restart.
    Started,
    /// Suspended (red flag).
    Aborted,
    Finished,
    Finalised,
    Ends,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionDriver {
    pub driver_number: u32,
    pub code: Option<String>,
    pub full_name: Option<String>,
    pub team: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_timing_update_json() {
        let json = r#"{
            "v": 1,
            "type": "timing_update",
            "seq": 1482,
            "sent_at": "2026-10-17T14:22:31.442Z",
            "payload": {
                "driver_number": 44,
                "recorded_at": "2026-10-17T14:22:31.201Z",
                "lap_number": 32,
                "position": 4,
                "sector": 2,
                "sector_time_ms": 28431,
                "lap_time_ms": null,
                "gap_to_leader_ms": 11204,
                "compound": "MEDIUM",
                "tyre_age_laps": 14,
                "pit_in": false,
                "pit_out": false
            }
        }"#;

        let message: RaceMessage = serde_json::from_str(json).expect("Failed to parse message");

        assert_eq!(message.v, 1);
        assert_eq!(message.message_type, "timing_update");
        assert_eq!(message.seq, 1482);

        let state: RaceState =
            serde_json::from_value(message.payload).expect("Failed to parse timing payload");

        assert_eq!(state.driver_number, 44);
        assert_eq!(state.lap_number, Some(32));
        assert_eq!(state.position, Some(4));
        assert_eq!(state.lap_time_ms, None);
    }

    #[test]
    fn retired_is_optional_and_car_positions_parse() {
        let update: RaceState = serde_json::from_str(
            r#"{"driver_number": 5, "recorded_at": "2025-11-09T17:05:26.000Z",
                "lap_number": 1, "position": 20, "sector": null,
                "sector_time_ms": null, "lap_time_ms": null,
                "gap_to_leader_ms": null, "compound": null, "tyre_age_laps": null,
                "pit_in": false, "pit_out": false}"#,
        )
        .unwrap();
        assert!(!update.retired);

        let positions: CarPositions = serde_json::from_str(
            r#"{"samples": [{"recorded_at": "2025-11-09T17:20:01.150Z",
                "cars": [{"driver_number": 1, "x": -4512, "y": 1873, "on_track": true}]}]}"#,
        )
        .unwrap();
        assert_eq!(positions.samples[0].cars[0].x, -4512);
        assert!(
            serde_json::from_str::<CarPositions>(
                r#"{"samples": [{"recorded_at": "x", "cars": [{"driver_number": 1, "x": 1.5, "y": 0, "on_track": true}]}]}"#
            )
            .is_err()
        );
    }

    #[test]
    fn test_session_start_json() {
        let json = r#"{
            "season": 2026,
            "event_name": "United States Grand Prix",
            "session_type": "R",
            "circuit": null,
            "started_at": null,
            "source": "test",
            "drivers": [
                {
                    "driver_number": 44,
                    "code": "HAM",
                    "full_name": "Lewis Hamilton",
                    "team": "Ferrari"
                },
                {
                    "driver_number": 1,
                    "code": "VER",
                    "full_name": "Max Verstappen",
                    "team": "Red Bull Racing"
                }
            ]
        }"#;

        let session: SessionStart =
            serde_json::from_str(json).expect("Failed to parse session_start payload");

        assert_eq!(session.season, 2026);
        assert_eq!(session.event_name, "United States Grand Prix");
        assert_eq!(session.circuit, None);
        assert_eq!(session.started_at, None);
        assert_eq!(session.drivers.len(), 2);
        assert_eq!(session.drivers[0].driver_number, 44);
        assert_eq!(session.drivers[0].code.as_deref(), Some("HAM"));
    }

    #[test]
    fn test_track_status_json() {
        let status: TrackStatus = serde_json::from_str(
            r#"{"recorded_at": "2025-11-09T17:04:58.190Z", "status": "safety_car"}"#,
        )
        .expect("Failed to parse track_status payload");
        assert_eq!(status.status, FlagState::SafetyCar);
        assert!(status.status.neutralised());
        assert!(!FlagState::Yellow.neutralised());
        assert!(!FlagState::Green.neutralised());
    }

    #[test]
    fn test_track_status_rejects_unknown_status() {
        let json = r#"{"recorded_at": "2025-11-09T17:04:58.190Z", "status": "sc"}"#;
        assert!(serde_json::from_str::<TrackStatus>(json).is_err());
    }

    #[test]
    fn test_session_start_rejects_unknown_fields() {
        let json = r#"{
            "season": 2026,
            "event_name": "Test Grand Prix",
            "session_type": "R",
            "circuit": null,
            "started_at": null,
            "source": "test",
            "drivers": [],
            "evnet_name": "Typo"
        }"#;

        assert!(serde_json::from_str::<SessionStart>(json).is_err());
    }

    #[test]
    fn test_session_start_total_laps_is_optional() {
        let base = r#""season": 2025, "event_name": "São Paulo Grand Prix",
            "session_type": "R", "circuit": null, "started_at": null,
            "source": "test", "drivers": []"#;

        let without: SessionStart =
            serde_json::from_str(&format!("{{{base}}}")).expect("total_laps may be absent");
        assert_eq!(without.total_laps, None);

        let with: SessionStart = serde_json::from_str(&format!("{{{base}, \"total_laps\": 71}}"))
            .expect("total_laps parses");
        assert_eq!(with.total_laps, Some(71));
    }

    #[test]
    fn test_contract_examples_parse() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../contracts/examples");
        for name in [
            "session_start.json",
            "timing_update.json",
            "heartbeat.json",
            "track_outline.json",
        ] {
            let text = std::fs::read_to_string(format!("{dir}/{name}")).expect("example exists");
            let message: RaceMessage = serde_json::from_str(&text).expect(name);
            match message.message_type.as_str() {
                "session_start" => {
                    serde_json::from_value::<SessionStart>(message.payload).expect(name);
                }
                "timing_update" => {
                    serde_json::from_value::<RaceState>(message.payload).expect(name);
                }
                "track_outline" => {
                    let outline: TrackOutline =
                        serde_json::from_value(message.payload).expect(name);
                    crate::race_state::validation::validate_track_outline(&outline).expect(name);
                }
                _ => {}
            }
        }
    }
}
