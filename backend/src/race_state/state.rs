use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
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
}
#[derive(Debug, Clone, Deserialize)]
pub struct RaceMessage {
    pub v: u32,
    #[serde(rename = "type")]
    pub message_type: String,
    pub seq: u64,
    pub sent_at: String,
    pub payload: serde_json::Value,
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

        let message: RaceMessage =
            serde_json::from_str(json).expect("Failed to parse message");

        assert_eq!(message.v, 1);
        assert_eq!(message.message_type, "timing_update");
        assert_eq!(message.seq, 1482);

        let state: RaceState =
            serde_json::from_value(message.payload)
                .expect("Failed to parse timing payload");

        assert_eq!(state.driver_number, 44);
        assert_eq!(state.lap_number, Some(32));
        assert_eq!(state.position, Some(4));
        assert_eq!(state.lap_time_ms, None);
    }
}