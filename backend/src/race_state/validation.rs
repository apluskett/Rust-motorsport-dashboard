use super::state::{FlagScope, RaceControl, RaceState, Weather};

/// A race-control flag says who or where it's for, and nothing impossible.
pub fn validate_race_control(flag: &RaceControl) -> Result<(), String> {
    match flag.scope {
        FlagScope::Driver if !flag.driver_number.is_some_and(|n| n <= 199) => {
            Err("a driver flag needs a driver number between 0 and 199".into())
        }
        FlagScope::Sector if !flag.sector.is_some_and(|s| (1..=40).contains(&s)) => {
            Err("a sector flag needs a sector between 1 and 40".into())
        }
        _ if flag.message.len() > 500 => Err("race control message over 500 bytes".into()),
        _ => Ok(()),
    }
}

/// Readings that can't be a race track's weather are refused, not shown.
pub fn validate_weather(weather: &Weather) -> Result<(), String> {
    let within = |x: Option<f64>, lo: f64, hi: f64| {
        x.is_none_or(|x| x.is_finite() && (lo..=hi).contains(&x))
    };
    if !within(weather.air_temp_c, -50.0, 70.0)
        || !within(weather.track_temp_c, -50.0, 90.0)
        || !within(weather.humidity_pct, 0.0, 100.0)
        || !within(weather.pressure_hpa, 500.0, 1100.0)
        || !within(weather.wind_speed_ms, 0.0, 100.0)
        || weather.wind_direction_deg.is_some_and(|d| d > 360)
    {
        return Err("weather reading out of range".into());
    }
    Ok(())
}

pub fn validate_race_state(state: &RaceState) -> Result<(), String> {
    if state.driver_number > 199 {
        return Err("Driver number must be between 0 and 199".to_string());
    }

    if let Some(position) = state.position
        && !(1..=40).contains(&position)
    {
        return Err("Position must be between 1 and 40".to_string());
    }

    if let Some(sector) = state.sector
        && !(1..=3).contains(&sector)
    {
        return Err("Sector must be between 1 and 3".to_string());
    }

    if let Some(sector_time) = state.sector_time_ms
        && sector_time <= 0
    {
        return Err("Sector time must be greater than 0".to_string());
    }

    if let Some(lap_time) = state.lap_time_ms
        && lap_time <= 0
    {
        return Err("Lap time must be greater than 0".to_string());
    }

    Ok(())
}
