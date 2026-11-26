//! Live race state -> the Monte Carlo engine's starting grid.
//!
//! The engine wants a clean number for everything; live timing has gaps,
//! lapped cars, unknown tyres and pit laps. Each fallback taken here is
//! written to `GridPlan::notes`, so a prediction can always say what it
//! assumed.

use super::monte_carlo::{Compound, DriverState, SimConfig, TyreParams};

/// Laps slower than this multiple of the field's best recent lap are left
/// out of the pace estimate (safety car, traffic, a mistake). Measured
/// against the field, not the car's own best: behind a safety car every one
/// of a car's laps is slow, so its own best filters nothing.
const SLOW_LAP_FACTOR: f64 = 1.07;
/// How far apart cars' race pace typically is (one SD, seconds/lap). The
/// prior that thin evidence is pulled toward the field median with.
const PACE_PRIOR_SD_S: f64 = 0.8;
/// Least uncertainty in a car's pace for the rest of the race (one SD,
/// seconds/lap), however many clean laps it has. Recent laps don't show
/// what fuel burn, tyre management, traffic and strategy do to pace over
/// the stints ahead, and the tyre-wear correction is itself approximate.
/// Without it a few consistent laps decided races outright (97-100% win
/// calls on cars that didn't win). Tuned by scoring full replays against
/// the real results: 0.5 had the best position log loss averaged over the
/// 2025 São Paulo and Mexico City GPs (0.35-0.5 were all close).
const PACE_SD_FLOOR_S: f64 = 0.5;
/// Lap-to-lap spread assumed for a car with a single clean lap.
const SINGLE_LAP_SD_S: f64 = 1.0;
/// Least lap-to-lap spread believed, so a few near-identical laps can't
/// claim near-certainty.
const MIN_LAP_SD_S: f64 = 0.3;
/// Gap added behind the car ahead when a car's own gap is unknown.
const UNKNOWN_GAP_FILL_S: f64 = 1.0;

/// What the grid builder needs to know about one car.
#[derive(Debug, Clone, PartialEq)]
pub struct GridDriver {
    pub driver_number: u32,
    pub position: Option<u32>,
    /// Laps completed; tells a lapped car from one whose gap is missing.
    pub lap_number: Option<u32>,
    pub gap_to_leader_ms: Option<i64>,
    pub compound: Option<String>,
    pub tyre_age_laps: Option<u32>,
    pub recent_laps_ms: Vec<i64>,
    pub pit_stops: u32,
    /// This car's own wear on top of the compound's (tyre fit), s/lap.
    pub wear_delta_s_per_lap: f64,
}

#[derive(Debug, Clone)]
pub struct GridPlan {
    /// In running order.
    pub grid: Vec<DriverState>,
    pub laps_remaining: u32,
    /// Cars left out: no position yet, or retired.
    pub excluded: Vec<u32>,
    /// Every assumption made, for the output record.
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GridError {
    TotalLapsUnknown,
    NothingRunning,
    NoLapTimes,
}

impl std::fmt::Display for GridError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GridError::TotalLapsUnknown => write!(f, "total laps unknown (no LapCount yet)"),
            GridError::NothingRunning => write!(f, "no car has a position yet"),
            GridError::NoLapTimes => write!(f, "no clean lap times yet"),
        }
    }
}

pub fn parse_compound(text: Option<&str>) -> Option<Compound> {
    match text? {
        "SOFT" => Some(Compound::Soft),
        "MEDIUM" => Some(Compound::Medium),
        "HARD" => Some(Compound::Hard),
        "INTERMEDIATE" => Some(Compound::Intermediate),
        "WET" => Some(Compound::Wet),
        _ => None,
    }
}

/// A car's clean laps, summarised.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LapSample {
    /// Median clean lap, seconds.
    pub typical_s: f64,
    /// Lap-to-lap spread, seconds (floored; assumed when n = 1).
    pub sd_s: f64,
    pub n: usize,
}

/// The car's laps within SLOW_LAP_FACTOR of `field_best_ms`; None if none.
pub fn lap_sample(laps_ms: &[i64], field_best_ms: i64) -> Option<LapSample> {
    let limit = field_best_ms as f64 * SLOW_LAP_FACTOR;
    let mut clean: Vec<f64> = laps_ms
        .iter()
        .filter(|&&ms| ms > 0 && ms as f64 <= limit)
        .map(|&ms| ms as f64 / 1000.0)
        .collect();
    let n = clean.len();
    let typical_s = median(&mut clean)?;
    let sd_s = if n < 2 {
        SINGLE_LAP_SD_S
    } else {
        let mean = clean.iter().sum::<f64>() / n as f64;
        let var = clean.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1) as f64;
        var.sqrt().max(MIN_LAP_SD_S)
    };
    Some(LapSample { typical_s, sd_s, n })
}

/// Normal-normal update: the car's own estimate (standard error `se`)
/// combined with the field prior. Returns (estimate, its SD). Few or
/// scattered laps stay near the field; many consistent laps keep their own.
fn shrink(own: f64, se: f64, prior: f64) -> (f64, f64) {
    let (tau2, se2) = (PACE_PRIOR_SD_S.powi(2), se.powi(2));
    let weight = tau2 / (tau2 + se2);
    (
        prior + weight * (own - prior),
        (tau2 * se2 / (tau2 + se2)).sqrt(),
    )
}

fn median(values: &mut [f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let mid = values.len() / 2;
    Some(if values.len() % 2 == 1 {
        values[mid]
    } else {
        (values[mid - 1] + values[mid]) / 2.0
    })
}

/// Whether one more stop wins back the time it costs before the flag.
///
/// The engine pits a car with a stop left as soon as its tyres reach
/// `life_laps`. So the stop would come `life - age` laps from now (or at
/// once), and the question is whether the laps after it, on fresh tyres of
/// the next compound, are quicker than staying out by more than the pit
/// loss. Same lap model as the engine: compound offset + linear wear.
fn stop_pays_off(
    tyres: &TyreParams,
    compound: Compound,
    age: u32,
    laps_remaining: u32,
    pit_loss_s: f64,
    wear_delta: f64,
) -> bool {
    let own = |c: Compound| {
        let mut t = *tyres.get(c);
        t.degradation_s_per_lap = (t.degradation_s_per_lap + wear_delta).max(0.0);
        t
    };
    let now = own(compound);
    let wait = now.life_laps.saturating_sub(age);
    let Some(after) = laps_remaining.checked_sub(wait).filter(|&n| n > 0) else {
        return false; // the tyres last to the flag
    };
    let worn_from = age.max(now.life_laps);
    let next = own(compound.next_stint());
    let gain: f64 = (0..after)
        .map(|k| now.cost_s(worn_from + k) - next.cost_s(k))
        .sum();
    gain > pit_loss_s
}

/// `tyres` is what the engine will run with (the priors, or this race's
/// fitted numbers), so the pace estimate takes out the same tyre cost the
/// engine will put back in.
pub fn build_grid(
    drivers: &[GridDriver],
    total_laps: Option<u32>,
    leader_laps: u32,
    tyres: &TyreParams,
) -> Result<GridPlan, GridError> {
    let total_laps = total_laps.ok_or(GridError::TotalLapsUnknown)?;
    let laps_remaining = total_laps.saturating_sub(leader_laps);
    let pit_loss_s = SimConfig::default().pit_loss_s;
    let mut notes = Vec::new();

    let mut running: Vec<&GridDriver> = drivers.iter().filter(|d| d.position.is_some()).collect();
    if running.is_empty() {
        return Err(GridError::NothingRunning);
    }
    running.sort_by_key(|d| d.position);
    let excluded = drivers
        .iter()
        .filter(|d| d.position.is_none())
        .map(|d| d.driver_number)
        .collect();

    // Tyres first: the base pace estimate takes the tyre's effect out.
    let on_car: Vec<(Compound, u32)> = running
        .iter()
        .map(|d| {
            let compound = parse_compound(d.compound.as_deref()).unwrap_or_else(|| {
                notes.push(format!(
                    "#{}: compound {:?} unknown, assumed MEDIUM",
                    d.driver_number, d.compound
                ));
                Compound::Medium
            });
            (compound, d.tyre_age_laps.unwrap_or(0))
        })
        .collect();

    // Base pace: typical lap minus what the current tyre costs. An
    // approximation (the recent laps were on slightly younger tyres), but
    // it keeps compound and wear effects in the engine where they belong.
    let field_best_ms = running
        .iter()
        .flat_map(|d| d.recent_laps_ms.iter().copied())
        .filter(|&ms| ms > 0)
        .min()
        .ok_or(GridError::NoLapTimes)?;
    let samples: Vec<Option<LapSample>> = running
        .iter()
        .map(|d| lap_sample(&d.recent_laps_ms, field_best_ms))
        .collect();
    let own_bases: Vec<Option<(f64, f64)>> = samples
        .iter()
        .zip(&on_car)
        .zip(&running)
        .map(|((sample, &(compound, age)), d)| {
            let s = (*sample)?;
            let wear = d.wear_delta_s_per_lap * f64::from(age);
            let base = s.typical_s - tyres.get(compound).cost_s(age) - wear;
            let se = s.sd_s / (s.n as f64).sqrt();
            (base.is_finite() && base > 0.0).then_some((base, se))
        })
        .collect();
    let field_base = median(&mut own_bases.iter().flatten().map(|b| b.0).collect::<Vec<_>>())
        .ok_or(GridError::NoLapTimes)?;
    let mut typical: Vec<f64> = samples.iter().flatten().map(|s| s.typical_s).collect();
    let field_lap_s = median(&mut typical).unwrap_or(field_base);

    let mut grid = Vec::with_capacity(running.len());
    let mut prev_gap_s = 0.0_f64;
    for (i, d) in running.iter().enumerate() {
        let (compound, tyre_age_laps) = on_car[i];

        let (base_lap_s, base_lap_sd_s) = match own_bases[i] {
            Some((own, se)) => shrink(own, se, field_base),
            None => {
                notes.push(format!(
                    "#{}: no clean laps, using field median pace",
                    d.driver_number
                ));
                (field_base, PACE_PRIOR_SD_S)
            }
        };
        let base_lap_sd_s = base_lap_sd_s.max(PACE_SD_FLOOR_S);

        // F1 sends "1L" for a lapped car, and an empty gap for a moment
        // when the leader pits and loses the lead; both arrive as null. A
        // car a full lap behind the leader's count is lapped; otherwise it
        // is on the lead lap and goes just behind the car ahead. (A car one
        // lap short may only not have crossed the line yet.)
        let lapped = d.lap_number.is_some_and(|l| l + 1 < leader_laps);
        let gap_s = match d.gap_to_leader_ms {
            Some(ms) if ms >= 0 => ms as f64 / 1000.0,
            _ if i == 0 => 0.0,
            _ if lapped => {
                let gap = (prev_gap_s + UNKNOWN_GAP_FILL_S).max(field_lap_s);
                notes.push(format!(
                    "#{}: lapped, placed {gap:.1}s back",
                    d.driver_number
                ));
                gap
            }
            _ => {
                let gap = prev_gap_s + UNKNOWN_GAP_FILL_S;
                notes.push(format!(
                    "#{}: gap unknown, placed {gap:.1}s back, behind the car ahead",
                    d.driver_number
                ));
                gap
            }
        };
        // Gaps can arrive slightly out of step with positions; keep the
        // order the timing screen shows.
        let gap_s = gap_s.max(prev_gap_s);
        prev_gap_s = gap_s;

        // A car may stop once more if fresh tyres would win back the pit
        // loss before the flag, and must if it hasn't stopped yet in a dry
        // race (two-compound rule). The engine only pits a car once its
        // tyres are worn out, so this is permission to stop, not a forced
        // stop. Tyres merely past their life with a few laps left are not a
        // reason to pit: nobody stops on the last lap for fresh tyres.
        let worth_it = stop_pays_off(
            tyres,
            compound,
            tyre_age_laps,
            laps_remaining,
            pit_loss_s,
            d.wear_delta_s_per_lap,
        );
        let dry = matches!(compound, Compound::Soft | Compound::Medium | Compound::Hard);
        let pit_stops_remaining = u32::from(worth_it || (d.pit_stops == 0 && dry));

        grid.push(DriverState {
            driver_number: d.driver_number,
            gap_to_leader_s: gap_s,
            base_lap_s,
            base_lap_sd_s,
            compound,
            tyre_age_laps,
            pit_stops_remaining,
            wear_delta_s_per_lap: d.wear_delta_s_per_lap,
        });
    }

    Ok(GridPlan {
        grid,
        laps_remaining,
        excluded,
        notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// build_grid with the fixed priors, as before the live fit.
    fn build(
        drivers: &[GridDriver],
        total_laps: Option<u32>,
        leader_laps: u32,
    ) -> Result<GridPlan, GridError> {
        build_grid(drivers, total_laps, leader_laps, &TyreParams::default())
    }

    fn car(number: u32, position: u32, gap_ms: i64, laps: &[i64]) -> GridDriver {
        GridDriver {
            driver_number: number,
            position: Some(position),
            lap_number: Some(10),
            gap_to_leader_ms: Some(gap_ms),
            compound: Some("MEDIUM".into()),
            tyre_age_laps: Some(10),
            recent_laps_ms: laps.to_vec(),
            pit_stops: 0,
            wear_delta_s_per_lap: 0.0,
        }
    }

    #[test]
    fn lap_sample_drops_laps_slow_against_the_field() {
        // 95 s safety-car lap is out; median of the rest.
        let s = lap_sample(&[72_000, 95_000, 71_000, 71_500], 71_000).unwrap();
        assert_eq!((s.typical_s, s.n), (71.5, 3));
        assert!((s.sd_s - 0.5).abs() < 1e-9);
        // All slow against the field: nothing usable, even though the
        // car's own laps agree with each other.
        assert_eq!(lap_sample(&[95_000, 96_000], 71_000), None);
        assert_eq!(lap_sample(&[], 71_000), None);
        // One lap: spread is assumed, not measured.
        assert_eq!(lap_sample(&[71_000], 71_000).unwrap().sd_s, SINGLE_LAP_SD_S);
    }

    #[test]
    fn thin_evidence_stays_near_the_field_and_stays_unsure() {
        let field = |laps: &[i64]| {
            build(
                &[
                    car(4, 1, 0, laps),
                    car(44, 2, 1_000, &[72_000, 72_000, 72_000]),
                    car(1, 3, 2_000, &[72_000, 72_000, 72_000]),
                ],
                Some(71),
                10,
            )
            .unwrap()
            .grid[0]
                .clone()
        };
        // Same 1 s/lap edge, from one lap and from five consistent ones.
        let one = field(&[71_000]);
        let five = field(&[71_000, 71_000, 71_100, 70_900, 71_000]);
        let own = 71.0 - 0.4 - 0.05 * 10.0;
        let prior = own + 1.0;
        assert!(one.base_lap_s > own && one.base_lap_s < prior);
        assert!(
            five.base_lap_s < one.base_lap_s,
            "more laps, closer to own pace"
        );
        assert!(five.base_lap_sd_s < one.base_lap_sd_s);
        assert!(one.base_lap_sd_s < PACE_PRIOR_SD_S);
    }

    #[test]
    fn grid_is_in_running_order_with_tyre_effect_removed() {
        let drivers = vec![car(44, 2, 1_500, &[72_000]), car(4, 1, 0, &[71_000])];
        let plan = build(&drivers, Some(71), 21).unwrap();
        assert_eq!(plan.laps_remaining, 50);
        assert_eq!(
            plan.grid
                .iter()
                .map(|d| d.driver_number)
                .collect::<Vec<_>>(),
            vec![4, 44]
        );
        let (leader, second) = (&plan.grid[0], &plan.grid[1]);
        // Own: 71.0 - 0.4 (medium) - 0.05 * 10 laps = 70.1; one lap each,
        // so both are pulled toward the field median (70.6) by the same amount.
        assert!(leader.base_lap_s > 70.1 && leader.base_lap_s < 70.6);
        assert!((leader.base_lap_s + second.base_lap_s - 2.0 * 70.6).abs() < 1e-9);
        assert_eq!(plan.grid[1].gap_to_leader_s, 1.5);
        assert!(plan.notes.is_empty());
    }

    #[test]
    fn missing_data_uses_documented_fallbacks() {
        let mut lapped = car(18, 3, 0, &[]);
        lapped.gap_to_leader_ms = None;
        lapped.compound = Some("UNKNOWN".into());
        let drivers = vec![
            car(4, 1, 0, &[71_000]),
            car(44, 2, 2_000, &[72_000]),
            lapped,
        ];
        let plan = build(&drivers, Some(71), 21).unwrap();

        let lapped = &plan.grid[2];
        assert_eq!(lapped.compound, Compound::Medium);
        assert!(
            lapped.gap_to_leader_s >= 71.0,
            "a lap down: {}",
            lapped.gap_to_leader_s
        );
        assert!(lapped.base_lap_s > 0.0);
        assert_eq!(plan.notes.len(), 3, "{:?}", plan.notes);
    }

    #[test]
    fn stale_gaps_never_reorder_the_grid() {
        let drivers = vec![
            car(4, 1, 0, &[71_000]),
            car(44, 2, 3_000, &[71_000]),
            car(1, 3, 2_500, &[71_000]),
        ];
        let plan = build(&drivers, Some(71), 10).unwrap();
        assert_eq!(plan.grid[2].gap_to_leader_s, 3.0);
    }

    #[test]
    fn cars_without_a_position_are_excluded() {
        let mut out = car(18, 1, 0, &[71_000]);
        out.position = None;
        let plan = build(&[car(4, 1, 0, &[71_000]), out], Some(71), 10).unwrap();
        assert_eq!(plan.grid.len(), 1);
        assert_eq!(plan.excluded, vec![18]);
    }

    #[test]
    fn stops_remaining_follow_tyre_life_and_the_two_compound_rule() {
        let mut fresh_hard = car(4, 1, 0, &[71_000]);
        fresh_hard.compound = Some("HARD".into());
        fresh_hard.tyre_age_laps = Some(0);
        fresh_hard.pit_stops = 1;
        let mut not_stopped = car(44, 2, 1_000, &[71_000]);
        not_stopped.tyre_age_laps = Some(5);
        let plan = build(&[fresh_hard, not_stopped], Some(71), 61).unwrap();
        // 10 laps left on fresh hards after a stop: no more stops.
        assert_eq!(plan.grid[0].pit_stops_remaining, 0);
        // Hasn't stopped yet: still owes one.
        assert_eq!(plan.grid[1].pit_stops_remaining, 1);
    }

    #[test]
    fn plenty_of_laps_never_make_pace_certain() {
        let steady = [72_000, 72_010, 71_990, 72_000, 72_005];
        let plan = build(
            &[car(4, 1, 0, &steady), car(44, 2, 1_000, &steady)],
            Some(71),
            10,
        )
        .unwrap();
        assert!(plan.grid.iter().all(|d| d.base_lap_sd_s >= PACE_SD_FLOOR_S));
    }

    #[test]
    fn worn_tyres_near_the_flag_are_not_a_reason_to_stop() {
        // São Paulo lap 70: leader on mediums one lap past their life, one
        // lap to go, already stopped twice.
        let mut leader = car(4, 1, 0, &[73_500]);
        leader.tyre_age_laps = Some(29);
        leader.pit_stops = 2;
        let plan = build(&[leader.clone()], Some(71), 70).unwrap();
        assert_eq!(plan.grid[0].pit_stops_remaining, 0);

        // Same tyres with 40 laps to go: a stop pays for itself.
        let plan = build(&[leader], Some(71), 31).unwrap();
        assert_eq!(plan.grid[0].pit_stops_remaining, 1);
    }

    #[test]
    fn stop_pays_off_only_with_enough_laps_after_it() {
        let loss = SimConfig::default().pit_loss_s;
        let pays = |c, age, left| stop_pays_off(&TyreParams::default(), c, age, left, loss, 0.0);
        assert!(!pays(Compound::Medium, 29, 1));
        assert!(!pays(Compound::Medium, 5, 20)); // lasts to the flag
        assert!(pays(Compound::Soft, 10, 50));
    }

    #[test]
    fn a_missing_gap_is_lapped_only_when_the_lap_count_says_so() {
        let leader = car(1, 1, 0, &[73_500]);
        // Just lost the lead in the pits: F1 sent an empty gap.
        let mut pitted = car(4, 2, 0, &[73_600]);
        pitted.gap_to_leader_ms = None;
        let mut lapped = car(43, 3, 0, &[75_000]);
        lapped.gap_to_leader_ms = None;
        lapped.lap_number = Some(8);
        let plan = build(&[leader, pitted, lapped], Some(71), 10).unwrap();
        assert_eq!(plan.grid[1].gap_to_leader_s, UNKNOWN_GAP_FILL_S);
        assert!(plan.grid[2].gap_to_leader_s > 70.0);
    }

    #[test]
    fn errors_when_the_engine_would_have_nothing_to_go_on() {
        let err = |r: Result<GridPlan, GridError>| r.err();
        assert_eq!(
            err(build(&[car(4, 1, 0, &[71_000])], None, 0)),
            Some(GridError::TotalLapsUnknown)
        );
        let mut nowhere = car(4, 1, 0, &[71_000]);
        nowhere.position = None;
        assert_eq!(
            err(build(&[nowhere], Some(71), 0)),
            Some(GridError::NothingRunning)
        );
        assert_eq!(
            err(build(&[car(4, 1, 0, &[])], Some(71), 0)),
            Some(GridError::NoLapTimes)
        );
    }

    #[test]
    fn finished_race_has_no_laps_left() {
        let plan = build(&[car(4, 1, 0, &[71_000])], Some(71), 75).unwrap();
        assert_eq!(plan.laps_remaining, 0);
    }
}
