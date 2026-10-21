use super::state::RaceState;
use super::validation::validate_race_state;

pub async fn handle_race_state(state: RaceState) -> Result<RaceState, String> {
    validate_race_state(&state)?;
    Ok(state)
}
