use super::state::{FlagScope, RaceControl, RaceState, TrackOutline, Weather};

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

/// Longest and shortest believable lap of a track outline, decimetres
/// (the shortest circuit, Monaco, is 3.3 km; the longest, Spa, 7.0 km).
const MIN_OUTLINE_DM: f64 = 15_000.0;
const MAX_OUTLINE_DM: f64 = 100_000.0;

/// A `track_outline` that could be a lap of a circuit: 20 to 20 000
/// points inside F1's coordinate range, closing into a loop of a
/// believable length.
pub fn validate_track_outline(outline: &TrackOutline) -> Result<(), String> {
    if outline
        .lap_ms
        .is_some_and(|ms| !(10_000..=600_000).contains(&ms))
    {
        return Err("track outline lap time out of range".into());
    }
    let points = &outline.points;
    if !(20..=20_000).contains(&points.len()) {
        return Err("a track outline needs 20 to 20000 points".into());
    }
    if points
        .iter()
        .flatten()
        .any(|c| !(-1_000_000..=1_000_000).contains(c))
    {
        return Err("track outline point out of range".into());
    }
    let step = |a: &[i64; 2], b: &[i64; 2]| ((a[0] - b[0]) as f64).hypot((a[1] - b[1]) as f64);
    let length: f64 = points.windows(2).map(|w| step(&w[0], &w[1])).sum::<f64>()
        + step(&points[points.len() - 1], &points[0]);
    if !(MIN_OUTLINE_DM..=MAX_OUTLINE_DM).contains(&length) {
        return Err(format!(
            "track outline is {:.1} km round",
            length / 10_000.0
        ));
    }
    Ok(())
}
