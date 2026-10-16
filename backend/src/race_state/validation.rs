use super::state::RaceState;

pub fn validate_race_state(state: &RaceState) -> Result<(), String> {
    if state.driver_number == 0 {
        return Err("Driver number must be greater than 0".to_string());
    }

    if state.position == 0 {
        return Err("Position must be greater than 0".to_string());
    }

    if state.lap == 0 {
        return Err("Lap must be greater than 0".to_string());
    }

    if let Some(lap_time) = state.lap_time {
        if lap_time <= 0.0 {
            return Err("Lap time must be greater than 0".to_string());
        }
    }

    Ok(())
}
