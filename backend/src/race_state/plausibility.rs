//! Cross-message plausibility checks.
//!
//! `validation.rs` asks whether one message is well formed. This asks
//! whether it could have happened, which needs the car's previous state.
//! Everything here is judged against the `DriverLive` already held in
//! `LiveRace`, so no extra history is stored.
//!
//! Written against the Sprint 7 fault-injection harness: impossible
//! position jumps, and frozen or duplicated position streams.
//!
//! Deliberately not checked here: a car that reports `retired` and then
//! sends racing updates again. F1's Retired flag does flicker on real
//! data, so rejecting that would drop legitimate messages.

use std::collections::BTreeMap;
use std::fmt;

use super::live::{DriverLive, epoch_ms};
use super::state::RaceState;

/// Largest place change accepted in one update on the same lap, for a car
/// that is not entering or leaving the pit lane. A real stop drops a car
/// most of the way down the field, which is why pit updates are exempt.
const MAX_POSITION_JUMP: u32 = 6;

/// Why an update could not have happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Implausible {
    /// Completed-lap count fell. A car cannot un-complete a lap.
    LapWentBackwards { from: u32, to: u32 },
    /// The update is older than the one already stored.
    TimestampWentBackwards { stored: String, incoming: String },
    /// Too many places gained or lost in one update, with no pit stop to
    /// explain it and no new lap.
    PositionJump {
        from: u32,
        to: u32,
        lap: Option<u32>,
    },
}

impl fmt::Display for Implausible {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Implausible::LapWentBackwards { from, to } => {
                write!(f, "lap count went backwards, {from} to {to}")
            }
            Implausible::TimestampWentBackwards { stored, incoming } => {
                write!(f, "update at {incoming} is older than stored {stored}")
            }
            Implausible::PositionJump { from, to, lap } => match lap {
                Some(lap) => write!(f, "jumped P{from} to P{to} within lap {lap}"),
                None => write!(f, "jumped P{from} to P{to} in one update"),
            },
        }
    }
}

impl std::error::Error for Implausible {}

/// What to do with an update that is well formed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// New information. Apply it.
    Fresh,
    /// Same timestamp and same values as the stored update. A replay or a
    /// reconnect resending its buffer, not an attack: drop it quietly
    /// rather than nacking a client for being careful.
    Duplicate,
}

/// Whether the update carries the same readings as what is already stored.
/// Pit flags are left out: they are state, not a reading, and a stuck pit
/// flag is normal while a car sits in the pit lane.
fn same_readings(previous: &DriverLive, update: &RaceState) -> bool {
    previous.position == update.position
        && previous.lap_number == update.lap_number
        && previous.gap_to_leader_ms == update.gap_to_leader_ms
        && previous.last_sector == update.sector
        && previous.last_sector_time_ms == update.sector_time_ms
        && previous.last_lap_time_ms == update.lap_time_ms
}

/// Judges `update` against what is already known about that car.
///
/// `previous` is the car's stored state. A car with no stored timestamp has
/// never reported, so there is nothing to compare against and the update is
/// accepted; call this before applying the update, not after.
///
/// `order_settled` is `LiveRace::order_settled` for this update: whether
/// the session is a race with no recent neutralisation or pit stop. Only
/// then is a big change of place within a lap judged at all.
pub fn check(
    previous: &DriverLive,
    update: &RaceState,
    order_settled: bool,
) -> Result<Verdict, Implausible> {
    if previous.recorded_at.is_empty() {
        return Ok(Verdict::Fresh);
    }

    // Timestamps first: an out-of-order update makes every other
    // comparison below meaningless.
    if let (Some(stored), Some(incoming)) = (
        epoch_ms(&previous.recorded_at),
        epoch_ms(&update.recorded_at),
    ) {
        if incoming < stored {
            return Err(Implausible::TimestampWentBackwards {
                stored: previous.recorded_at.clone(),
                incoming: update.recorded_at.clone(),
            });
        }

        // A frozen stream repeats the same sample at the same instant.
        if incoming == stored && same_readings(previous, update) {
            return Ok(Verdict::Duplicate);
        }
    }

    if let (Some(from), Some(to)) = (previous.lap_number, update.lap_number)
        && to < from
    {
        return Err(Implausible::LapWentBackwards { from, to });
    }

    // Real races move cars many places within a lap: a pit entry or exit,
    // the cars around a stop, a safety car or VSC (Qatar 2026: P8 to P1 as
    // the seven cars ahead pitted), the opening lap, a retirement. Crossing
    // the line reshuffles too. Only a jump with none of those to explain it
    // is judged. With a lap number missing on either side we can't tell
    // whether a lap was crossed: F1 sends none before a car's first
    // crossing. A spin under green is still judged, and wrongly rejected
    // until the car next crosses the line; telling that from a glitch
    // needs more than this check has.
    let pitting = update.pit_in || update.pit_out || previous.pit_in || previous.pit_out;
    let retired = update.retired || previous.retired;
    let same_later_lap = matches!(
        (previous.lap_number, update.lap_number),
        (Some(from), Some(to)) if from == to && to >= 2
    );

    if let (Some(from), Some(to)) = (previous.position, update.position)
        && order_settled
        && !pitting
        && !retired
        && same_later_lap
        && from.abs_diff(to) > MAX_POSITION_JUMP
    {
        return Err(Implausible::PositionJump {
            from,
            to,
            lap: update.lap_number,
        });
    }

    Ok(Verdict::Fresh)
}

/// A contradiction across the whole field, rather than in one car's stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldFault {
    /// Two or more cars claim the same place on track. The harness's
    /// all-drivers-tie case shows up here.
    SharedPosition { position: u32, cars: usize },
}

impl fmt::Display for FieldFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FieldFault::SharedPosition { position, cars } => {
                write!(f, "{cars} cars all claim P{position}")
            }
        }
    }
}

impl std::error::Error for FieldFault {}

/// Checks an assembled field for contradictions.
///
/// Deliberately not run at ingest. Updates arrive one car at a time, so two
/// cars legitimately share a place for a moment while a swap is applied;
/// rejecting that would reject every overtake. This runs on the grid handed
/// to the simulator, where the field is a single snapshot.
///
/// The point is not to prevent a crash: a tied field simulates fine and
/// returns uniform probabilities. The point is to stop the dashboard
/// presenting those as a real prediction.
pub fn field_fault<I>(positions: I) -> Option<FieldFault>
where
    I: IntoIterator<Item = Option<u32>>,
{
    let mut seen: BTreeMap<u32, usize> = BTreeMap::new();

    for position in positions.into_iter().flatten() {
        *seen.entry(position).or_insert(0) += 1;
    }

    seen.into_iter()
        .find(|&(_, cars)| cars > 1)
        .map(|(position, cars)| FieldFault::SharedPosition { position, cars })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Built by mutation rather than struct update syntax: `DriverLive` has
    // a private field, so `..Default::default()` is not allowed from here.
    #[allow(clippy::field_reassign_with_default)]
    fn stored(position: u32, lap: u32, at: &str) -> DriverLive {
        let mut car = DriverLive::default();
        car.position = Some(position);
        car.lap_number = Some(lap);
        car.recorded_at = at.to_string();
        car
    }

    fn update(position: u32, lap: u32, at: &str) -> RaceState {
        RaceState {
            driver_number: 44,
            recorded_at: at.to_string(),
            lap_number: Some(lap),
            position: Some(position),
            sector: None,
            sector_time_ms: None,
            lap_time_ms: None,
            gap_to_leader_ms: None,
            compound: None,
            tyre_age_laps: None,
            pit_in: false,
            pit_out: false,
            retired: false,
        }
    }

    const T1: &str = "2026-11-25T14:00:00.000Z";
    const T2: &str = "2026-11-25T14:00:05.000Z";

    #[test]
    fn a_car_with_no_history_is_accepted() {
        let verdict = check(&DriverLive::default(), &update(4, 32, T1), true);
        assert_eq!(verdict, Ok(Verdict::Fresh));
    }

    #[test]
    fn a_normal_update_is_fresh() {
        let verdict = check(&stored(4, 32, T1), &update(3, 33, T2), true);
        assert_eq!(verdict, Ok(Verdict::Fresh));
    }

    #[test]
    fn the_same_sample_repeated_is_a_duplicate() {
        let verdict = check(&stored(4, 32, T1), &update(4, 32, T1), true);
        assert_eq!(verdict, Ok(Verdict::Duplicate));
    }

    #[test]
    fn an_older_update_is_rejected() {
        let verdict = check(&stored(4, 32, T2), &update(4, 32, T1), true);
        assert!(matches!(
            verdict,
            Err(Implausible::TimestampWentBackwards { .. })
        ));
    }

    #[test]
    fn a_lap_count_cannot_fall() {
        let verdict = check(&stored(4, 32, T1), &update(4, 20, T2), true);
        assert_eq!(
            verdict,
            Err(Implausible::LapWentBackwards { from: 32, to: 20 })
        );
    }

    #[test]
    fn a_large_jump_on_the_same_lap_is_rejected() {
        let verdict = check(&stored(2, 32, T1), &update(19, 32, T2), true);
        assert!(matches!(verdict, Err(Implausible::PositionJump { .. })));
    }

    #[test]
    fn a_small_jump_on_the_same_lap_is_allowed() {
        let verdict = check(&stored(2, 32, T1), &update(6, 32, T2), true);
        assert_eq!(verdict, Ok(Verdict::Fresh));
    }

    #[test]
    fn a_pit_stop_may_drop_a_car_through_the_field() {
        let mut pitting = update(19, 32, T2);
        pitting.pit_in = true;

        assert_eq!(
            check(&stored(2, 32, T1), &pitting, true),
            Ok(Verdict::Fresh)
        );
    }

    #[test]
    fn a_jump_across_a_new_lap_is_allowed() {
        // Gaps and places settle as the field crosses the line; a big
        // change there is ordinary, not an injected fault.
        let verdict = check(&stored(2, 32, T1), &update(19, 33, T2), true);
        assert_eq!(verdict, Ok(Verdict::Fresh));
    }

    #[test]
    fn a_jump_with_no_lap_numbers_is_allowed() {
        // The start of a race: no car has crossed the line yet, so neither
        // update carries a lap number, and a car can drop through the field
        // (car 55 in the 2026 Las Vegas replay).
        let mut before = stored(2, 0, T1);
        before.lap_number = None;
        let mut after = update(19, 0, T2);
        after.lap_number = None;

        assert_eq!(check(&before, &after, true), Ok(Verdict::Fresh));
    }

    #[test]
    fn a_jump_with_one_lap_number_missing_is_allowed() {
        let mut after = update(19, 0, T2);
        after.lap_number = None;

        assert_eq!(check(&stored(2, 32, T1), &after, true), Ok(Verdict::Fresh));
    }

    #[test]
    fn a_jump_is_not_judged_while_the_order_is_unsettled() {
        // A race just after a stop or a safety car, or any practice or
        // qualifying session.
        let verdict = check(&stored(2, 32, T1), &update(19, 32, T2), false);
        assert_eq!(verdict, Ok(Verdict::Fresh));
    }

    #[test]
    fn a_retired_car_may_drop_through_the_field() {
        let mut out = update(19, 32, T2);
        out.retired = true;

        assert_eq!(check(&stored(2, 32, T1), &out, true), Ok(Verdict::Fresh));
    }

    #[test]
    fn a_jump_on_the_opening_laps_is_allowed() {
        // Laps completed 1: the crossing out of lap 1 and the lap after it.
        let verdict = check(&stored(2, 1, T1), &update(19, 1, T2), true);
        assert_eq!(verdict, Ok(Verdict::Fresh));
    }

    #[test]
    fn an_unreadable_timestamp_does_not_block_the_other_checks() {
        let verdict = check(
            &stored(4, 32, "yesterday"),
            &update(4, 20, "tomorrow"),
            true,
        );
        assert_eq!(
            verdict,
            Err(Implausible::LapWentBackwards { from: 32, to: 20 })
        );
    }

    #[test]
    fn a_clean_field_has_no_fault() {
        let field = [Some(1), Some(2), Some(3), None];
        assert_eq!(field_fault(field), None);
    }

    #[test]
    fn two_cars_in_the_same_place_is_a_fault() {
        let field = [Some(1), Some(2), Some(2)];
        assert_eq!(
            field_fault(field),
            Some(FieldFault::SharedPosition {
                position: 2,
                cars: 2
            })
        );
    }

    #[test]
    fn an_all_tied_field_is_a_fault() {
        let field = [Some(1); 20];
        assert_eq!(
            field_fault(field),
            Some(FieldFault::SharedPosition {
                position: 1,
                cars: 20
            })
        );
    }

    #[test]
    fn cars_without_a_position_never_collide() {
        let field = [None, None, None];
        assert_eq!(field_fault(field), None);
    }
}
