use super::state::RaceState;

pub fn validate_race_state(state: &RaceState) -> Result<(), String> {
    if state.driver_number > 199 {
        return Err("Driver number must be between 0 and 199".to_string());
    }

    if let Some(position) = state.position {
        if !(1..=40).contains(&position) {
            return Err("Position must be between 1 and 40".to_string());
        }
    }

    if let Some(sector) = state.sector {
        if !(1..=3).contains(&sector) {
            return Err("Sector must be between 1 and 3".to_string());
        }
    }

    if let Some(sector_time) = state.sector_time_ms {
        if sector_time <= 0 {
            return Err("Sector time must be greater than 0".to_string());
        }
    }

    if let Some(lap_time) = state.lap_time_ms {
        if lap_time <= 0 {
            return Err("Lap time must be greater than 0".to_string());
        }
    }

    Ok(())
}