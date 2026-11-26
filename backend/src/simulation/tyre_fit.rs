//! Tyre wear, compound gaps, fuel and dirty air, measured from the race.
//!
//! The engine started with fixed numbers for every track ([`Compound::prior`],
//! the `SimConfig` defaults). This fits them to the laps run so far, so
//! predictions and strategy calls improve as the race goes on.
//!
//! ## The lap model
//!
//! Every clean lap (no pit entry or exit, not behind a safety car / VSC /
//! red flag, not the opening lap, within 107% of the field's best) is
//! modelled as
//!
//! ```text
//! lap_s = driver_pace[d]
//!       + offset[compound]                     (soft = 0)
//!       + (wear[compound] + driver_wear[d]) * tyre_age
//!       - fuel * lap                           (cars get lighter)
//!       + dirty_air * (within the window of the car ahead)
//!       + noise
//! ```
//!
//! and solved as one least-squares problem. **Fuel has to be in it**: cars
//! get quicker as fuel burns off, at about the rate tyres get slower, so a
//! wear fit without fuel finds wear far too small. Fuel and wear are told
//! apart because tyre age resets at a stop and the lap count doesn't.
//!
//! ## Priors, so a few laps can't swing it
//!
//! Each number has a prior (the old constant) and a prior SD. The solve is
//! the Bayesian posterior mean (a ridge regression toward the priors): with
//! few laps the answer stays near the prior, and it moves to the data as
//! laps build up. Per-driver wear starts at 0 with a tight prior, so a
//! driver's own number only shows once they have the laps to back it.
//! Laps more than 2.5 SD off the first fit (traffic, a mistake, a slow
//! lap the filters missed) are dropped and the fit is run again.
//!
//! ## What isn't in the regression
//!
//! - **Tyre life / the wear cliff**: a hinge (extra wear per lap beyond some
//!   age) searched on each compound's residuals. Found: that age is the
//!   compound's life. Not found: the life moves from the prior toward the
//!   stint lengths this race has actually run.
//! - **Overtake margin**: from real passes. For each lap a car started
//!   within the dirty-air window of the car ahead, the model predicts the
//!   pace difference; the margin is the threshold that best explains which
//!   of those laps ended in a pass, under the engine's own lap noise.
//!
//! Pure: data in, numbers out. The runner calls it before every run.

use std::collections::BTreeMap;

use serde::Serialize;

use super::monte_carlo::{Compound, CompoundParams, SimConfig, TyreParams};

/// Laps slower than this multiple of the field's best clean lap are not
/// racing laps. Same rule as the grid builder.
const SLOW_LAP_FACTOR: f64 = 1.07;
/// The opening laps are a standing start and a pack; not race pace.
const FIRST_CLEAN_LAP: u32 = 2;

// Prior SDs: how far each number is expected to move from its prior.
const PACE_PRIOR_SD_S: f64 = 10.0; // driver pace: barely constrained
const OFFSET_PRIOR_SD_S: f64 = 0.3;
/// Early in a race every car is on its first stint, where tyre age and lap
/// count rise together and wear can't be told from fuel; this keeps wear
/// near the prior until stops give the fit something to separate them
/// with. Backtested on three races (2025 São Paulo, 2026 Mexico City and
/// Las Vegas): 0.02 had the best position log loss; 0.04 let wear swing
/// from 0.01 to 0.14 s/lap in the first 20 laps.
const WEAR_PRIOR_SD_S: f64 = 0.02;
const DRIVER_WEAR_PRIOR_SD_S: f64 = 0.015;
/// About 1.7 kg of fuel a lap at roughly 0.03 s per kg.
pub const FUEL_PRIOR_S_PER_LAP: f64 = 0.055;
const FUEL_PRIOR_SD_S: f64 = 0.02;
const DIRTY_AIR_PRIOR_SD_S: f64 = 0.3;
/// Starting guess at the lap-to-lap noise around the model.
const NOISE_SD_S: f64 = 0.6;
const OUTLIER_SDS: f64 = 2.5;

/// Wear is never fitted below zero or above this.
const MAX_WEAR_S_PER_LAP: f64 = 0.5;

// Cliff search.
const CLIFF_MIN_AGE: u32 = 8;
const CLIFF_MIN_LAPS_PAST: usize = 6;
const CLIFF_MIN_DRIVERS_PAST: usize = 2;
/// Extra wear past the cliff, s/lap per lap past it, below which it's no cliff.
const CLIFF_MIN_EXTRA_S: f64 = 0.03;
/// How much better (in noise variances) the hinge must explain the laps.
const CLIFF_MIN_GAIN: f64 = 9.0;
/// Completed stints that count as much as the prior tyre life.
const LIFE_PRIOR_STINTS: f64 = 4.0;

// Overtake margin search.
const MARGIN_PRIOR_SD_S: f64 = 0.3;
const MARGIN_MAX_S: f64 = 2.0;
const MARGIN_STEP_S: f64 = 0.05;

/// One completed lap, as the fit needs it.
#[derive(Debug, Clone, PartialEq)]
pub struct FitLap {
    pub driver_number: u32,
    /// Laps completed, this one included.
    pub lap: u32,
    pub lap_ms: i64,
    pub compound: Option<String>,
    pub tyre_age_laps: Option<u32>,
    pub position: Option<u32>,
    pub gap_to_leader_ms: Option<i64>,
    pub pit: bool,
    pub neutralised: bool,
}

/// What the race says about one compound.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct CompoundFit {
    pub compound: Compound,
    /// The numbers the engine runs with (fitted, or the prior if no laps).
    pub params: CompoundParams,
    /// Clean laps on this compound behind the fit.
    pub laps: usize,
    /// One SD of the fitted wear, s/lap: how sure the fit is.
    pub wear_sd_s: f64,
    /// Age at which wear stopped being linear, if a cliff was found.
    pub cliff_age: Option<u32>,
    /// Completed stints on this compound this race.
    pub stints: usize,
}

/// Everything fitted, for the engine and for the dashboard.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TyreFit {
    #[serde(skip)]
    pub tyres: TyreParams,
    /// Dry compounds only; wet tyres keep their priors.
    pub compounds: Vec<CompoundFit>,
    /// Extra wear per driver on top of the compound's, s/lap. Only cars
    /// that ran clean laps.
    pub driver_wear_s_per_lap: BTreeMap<u32, f64>,
    pub fuel_s_per_lap: f64,
    pub dirty_air_penalty_s: f64,
    pub overtake_margin_s: f64,
    /// Laps in the dirty-air window that the margin was fitted on, and how
    /// many of them ended in a pass.
    pub dirty_air_laps: usize,
    pub passes: usize,
    /// Clean laps behind the whole fit.
    pub clean_laps: usize,
    /// Lap-to-lap SD around the fitted model, seconds.
    pub noise_sd_s: f64,
}

impl TyreFit {
    /// No laps to go on: everything at its prior.
    pub fn priors(config: &SimConfig) -> Self {
        Self {
            tyres: TyreParams::default(),
            compounds: DRY
                .iter()
                .map(|&c| CompoundFit {
                    compound: c,
                    params: c.prior(),
                    laps: 0,
                    wear_sd_s: WEAR_PRIOR_SD_S,
                    cliff_age: None,
                    stints: 0,
                })
                .collect(),
            driver_wear_s_per_lap: BTreeMap::new(),
            fuel_s_per_lap: FUEL_PRIOR_S_PER_LAP,
            dirty_air_penalty_s: config.dirty_air_penalty_s,
            overtake_margin_s: config.overtake_margin_s,
            dirty_air_laps: 0,
            passes: 0,
            clean_laps: 0,
            noise_sd_s: NOISE_SD_S,
        }
    }

    /// `config` with the fitted numbers in place of the defaults.
    pub fn apply(&self, config: &SimConfig) -> SimConfig {
        SimConfig {
            tyres: self.tyres.clone(),
            dirty_air_penalty_s: self.dirty_air_penalty_s,
            overtake_margin_s: self.overtake_margin_s,
            ..config.clone()
        }
    }

    pub fn driver_wear(&self, driver_number: u32) -> f64 {
        self.driver_wear_s_per_lap
            .get(&driver_number)
            .copied()
            .unwrap_or(0.0)
    }
}

const DRY: [Compound; 3] = [Compound::Soft, Compound::Medium, Compound::Hard];

fn dry_compound(text: Option<&str>) -> Option<Compound> {
    match text? {
        "SOFT" => Some(Compound::Soft),
        "MEDIUM" => Some(Compound::Medium),
        "HARD" => Some(Compound::Hard),
        _ => None,
    }
}

/// A clean lap, ready for the regression.
#[derive(Debug, Clone, Copy)]
struct Row {
    driver: usize,
    compound: Compound,
    age: f64,
    lap: f64,
    dirty: bool,
    lap_s: f64,
}

/// Where each unknown sits in the parameter vector.
struct Layout {
    drivers: usize,
}

impl Layout {
    fn pace(&self, d: usize) -> usize {
        d
    }
    /// Medium and hard; soft is the baseline.
    fn offset(&self, c: Compound) -> Option<usize> {
        match c {
            Compound::Medium => Some(self.drivers),
            Compound::Hard => Some(self.drivers + 1),
            _ => None,
        }
    }
    fn wear(&self, c: Compound) -> usize {
        self.drivers
            + 2
            + match c {
                Compound::Soft => 0,
                Compound::Medium => 1,
                _ => 2,
            }
    }
    fn fuel(&self) -> usize {
        self.drivers + 5
    }
    fn dirty(&self) -> usize {
        self.drivers + 6
    }
    fn driver_wear(&self, d: usize) -> usize {
        self.drivers + 7 + d
    }
    fn len(&self) -> usize {
        2 * self.drivers + 7
    }

    /// The row's column values, as (index, value) pairs.
    fn features(&self, r: &Row) -> Vec<(usize, f64)> {
        let mut x = vec![
            (self.pace(r.driver), 1.0),
            (self.wear(r.compound), r.age),
            (self.fuel(), -r.lap),
            (self.driver_wear(r.driver), r.age),
        ];
        if let Some(i) = self.offset(r.compound) {
            x.push((i, 1.0));
        }
        if r.dirty {
            x.push((self.dirty(), 1.0));
        }
        x
    }
}

/// Interval to the car ahead at the end of each (driver, lap), from the
/// gaps to the leader of whoever was one place ahead on the same lap.
fn intervals(laps: &[FitLap]) -> BTreeMap<(u32, u32), f64> {
    let mut by_place: BTreeMap<(u32, u32), i64> = BTreeMap::new();
    for l in laps {
        if let (Some(p), Some(g)) = (l.position, l.gap_to_leader_ms) {
            by_place.insert((l.lap, p), g);
        }
    }
    let mut out = BTreeMap::new();
    for l in laps {
        if let (Some(p), Some(g)) = (l.position, l.gap_to_leader_ms)
            && p > 1
            && let Some(&ahead) = by_place.get(&(l.lap, p - 1))
        {
            out.insert((l.driver_number, l.lap), (g - ahead) as f64 / 1000.0);
        }
    }
    out
}

/// Solves `a x = b` for symmetric positive-definite `a` (Cholesky).
/// `None` if `a` isn't positive definite.
fn cholesky(a: &[Vec<f64>]) -> Option<Vec<Vec<f64>>> {
    let n = a.len();
    let mut l = vec![vec![0.0; n]; n];
    for i in 0..n {
        for j in 0..=i {
            let sum: f64 = (0..j).map(|k| l[i][k] * l[j][k]).sum();
            if i == j {
                let d = a[i][i] - sum;
                if d <= 0.0 || !d.is_finite() {
                    return None;
                }
                l[i][j] = d.sqrt();
            } else {
                l[i][j] = (a[i][j] - sum) / l[j][j];
            }
        }
    }
    Some(l)
}

fn cholesky_solve(l: &[Vec<f64>], b: &[f64]) -> Vec<f64> {
    let n = l.len();
    let mut y = vec![0.0; n];
    for i in 0..n {
        let sum: f64 = (0..i).map(|k| l[i][k] * y[k]).sum();
        y[i] = (b[i] - sum) / l[i][i];
    }
    let mut x = vec![0.0; n];
    for i in (0..n).rev() {
        let sum: f64 = (i + 1..n).map(|k| l[k][i] * x[k]).sum();
        x[i] = (y[i] - sum) / l[i][i];
    }
    x
}

/// Posterior mean, and the Cholesky factor (for SDs), of the ridge fit.
fn solve(
    layout: &Layout,
    rows: &[Row],
    prior: &[(f64, f64)],
    noise_sd: f64,
) -> Option<(Vec<f64>, Vec<Vec<f64>>)> {
    let n = layout.len();
    let w = 1.0 / noise_sd.powi(2);
    let mut a = vec![vec![0.0; n]; n];
    let mut b = vec![0.0; n];
    for r in rows {
        let x = layout.features(r);
        for &(i, xi) in &x {
            b[i] += w * xi * r.lap_s;
            for &(j, xj) in &x {
                a[i][j] += w * xi * xj;
            }
        }
    }
    for (i, &(mean, sd)) in prior.iter().enumerate() {
        let p = 1.0 / sd.powi(2);
        a[i][i] += p;
        b[i] += p * mean;
    }
    let l = cholesky(&a)?;
    let beta = cholesky_solve(&l, &b);
    Some((beta, l))
}

/// One SD of parameter `i` under the posterior: sqrt of (A^-1)[i][i].
fn posterior_sd(l: &[Vec<f64>], i: usize) -> f64 {
    let mut e = vec![0.0; l.len()];
    e[i] = 1.0;
    cholesky_solve(l, &e)[i].max(0.0).sqrt()
}

fn predict(layout: &Layout, beta: &[f64], r: &Row) -> f64 {
    layout.features(r).iter().map(|&(i, x)| beta[i] * x).sum()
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

/// The age past which wear picks up, from residuals (lap time minus the
/// linear model) on one compound: the hinge that explains them best, if it
/// is clearly better than no hinge.
fn find_cliff(points: &[(u32, usize, f64)], noise_sd: f64) -> Option<u32> {
    let max_age = points.iter().map(|p| p.0).max()?;
    let mut best: Option<(u32, f64)> = None;
    for k in CLIFF_MIN_AGE..max_age {
        let past: Vec<&(u32, usize, f64)> = points.iter().filter(|p| p.0 > k).collect();
        let mut drivers: Vec<usize> = past.iter().map(|p| p.1).collect();
        drivers.sort_unstable();
        drivers.dedup();
        if past.len() < CLIFF_MIN_LAPS_PAST || drivers.len() < CLIFF_MIN_DRIVERS_PAST {
            continue;
        }
        // Least squares for residual = c * (age - k) over the laps past k.
        let (sxy, sxx) = past.iter().fold((0.0, 0.0), |(sxy, sxx), p| {
            let x = f64::from(p.0 - k);
            (sxy + x * p.2, sxx + x * x)
        });
        let c = sxy / sxx;
        // SSE drop from adding the hinge, in noise variances.
        let gain = c * sxy / noise_sd.powi(2);
        if c >= CLIFF_MIN_EXTRA_S && gain >= CLIFF_MIN_GAIN && best.is_none_or(|b| gain > b.1) {
            best = Some((k, gain));
        }
    }
    best.map(|b| b.0)
}

/// Median stint length (Kaplan-Meier), from (length, ended in a stop?):
/// the first length by which at least half of stints are estimated to
/// have ended, counting running stints as at risk until their current age.
/// `None` if that point hasn't been reached.
fn median_stint(stints: &[(u32, bool)]) -> Option<u32> {
    let mut ends: Vec<u32> = stints.iter().filter(|s| s.1).map(|s| s.0).collect();
    ends.sort_unstable();
    ends.dedup();
    let mut survival = 1.0;
    for t in ends {
        let at_risk = stints.iter().filter(|s| s.0 >= t).count() as f64;
        let ended = stints.iter().filter(|s| s.1 && s.0 == t).count() as f64;
        survival *= 1.0 - ended / at_risk;
        if survival <= 0.5 {
            return Some(t);
        }
    }
    None
}

/// Standard normal CDF (Abramowitz-Stegun 7.1.26 via erf; error < 1.5e-7).
fn normal_cdf(x: f64) -> f64 {
    let z = x / std::f64::consts::SQRT_2;
    let t = 1.0 / (1.0 + 0.327_591_1 * z.abs());
    let poly = t
        * (0.254_829_592
            + t * (-0.284_496_736
                + t * (1.421_413_741 + t * (-1.453_152_027 + t * 1.061_405_429))));
    let erf = 1.0 - poly * (-z * z).exp();
    0.5 * (1.0 + if z >= 0.0 { erf } else { -erf })
}

/// The overtake margin that best explains which close laps became passes.
///
/// `chances` is (predicted lap-time advantage over the car ahead minus the
/// gap to it at the start of the lap, passed?). The engine passes when that
/// advantage plus both cars' lap noise reaches the margin, so P(pass) =
/// Phi((x - margin) / (sqrt 2 * lap_noise)). Scanned on a grid, with a
/// Normal prior at the default margin.
fn fit_margin(chances: &[(f64, bool)], prior: f64, lap_noise_sd: f64) -> f64 {
    let spread = std::f64::consts::SQRT_2 * lap_noise_sd.max(0.05);
    let steps = (MARGIN_MAX_S / MARGIN_STEP_S).round() as u32;
    (0..=steps)
        .map(|i| f64::from(i) * MARGIN_STEP_S)
        .map(|m| {
            let log_lik: f64 = chances
                .iter()
                .map(|&(x, passed)| {
                    let p = normal_cdf((x - m) / spread).clamp(1e-6, 1.0 - 1e-6);
                    if passed { p.ln() } else { (1.0 - p).ln() }
                })
                .sum();
            let log_prior = -0.5 * ((m - prior) / MARGIN_PRIOR_SD_S).powi(2);
            (m, log_lik + log_prior)
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map_or(prior, |best| best.0)
}

/// Fit everything to the race so far. Falls back to the priors for any
/// part the laps can't support; never fails.
pub fn fit(laps: &[FitLap], config: &SimConfig) -> TyreFit {
    let mut out = TyreFit::priors(config);

    let field_best = laps
        .iter()
        .filter(|l| !l.pit && !l.neutralised && l.lap >= FIRST_CLEAN_LAP && l.lap_ms > 0)
        .map(|l| l.lap_ms)
        .min();
    let Some(field_best) = field_best else {
        return out;
    };
    let limit_ms = field_best as f64 * SLOW_LAP_FACTOR;
    let interval = intervals(laps);

    let mut drivers: Vec<u32> = laps.iter().map(|l| l.driver_number).collect();
    drivers.sort_unstable();
    drivers.dedup();
    let index: BTreeMap<u32, usize> = drivers.iter().enumerate().map(|(i, &d)| (d, i)).collect();

    let dirty_of = |l: &FitLap| {
        // The gap at the start of this lap is the gap at the end of the last.
        interval
            .get(&(l.driver_number, l.lap.wrapping_sub(1)))
            .is_some_and(|&gap| gap >= 0.0 && gap <= config.dirty_air_window_s)
    };
    let clean: Vec<Row> = laps
        .iter()
        .filter(|l| {
            !l.pit
                && !l.neutralised
                && l.lap >= FIRST_CLEAN_LAP
                && l.lap_ms > 0
                && l.lap_ms as f64 <= limit_ms
        })
        .filter_map(|l| {
            Some(Row {
                driver: index[&l.driver_number],
                compound: dry_compound(l.compound.as_deref())?,
                age: f64::from(l.tyre_age_laps?),
                lap: f64::from(l.lap),
                dirty: dirty_of(l),
                lap_s: l.lap_ms as f64 / 1000.0,
            })
        })
        .collect();
    if clean.is_empty() {
        return out;
    }

    let layout = Layout {
        drivers: drivers.len(),
    };
    let mut typical: Vec<f64> = clean.iter().map(|r| r.lap_s).collect();
    let typical = median(&mut typical).unwrap_or(0.0);
    let mut prior = vec![(0.0, 1.0); layout.len()];
    for d in 0..layout.drivers {
        prior[layout.pace(d)] = (typical, PACE_PRIOR_SD_S);
        prior[layout.driver_wear(d)] = (0.0, DRIVER_WEAR_PRIOR_SD_S);
    }
    for c in DRY {
        let p = c.prior();
        if let Some(i) = layout.offset(c) {
            prior[i] = (p.pace_offset_s, OFFSET_PRIOR_SD_S);
        }
        prior[layout.wear(c)] = (p.degradation_s_per_lap, WEAR_PRIOR_SD_S);
    }
    prior[layout.fuel()] = (FUEL_PRIOR_S_PER_LAP, FUEL_PRIOR_SD_S);
    prior[layout.dirty()] = (config.dirty_air_penalty_s, DIRTY_AIR_PRIOR_SD_S);

    // Fit, drop the laps it can't explain, fit again with the noise the
    // remaining laps show.
    let Some((first, _)) = solve(&layout, &clean, &prior, NOISE_SD_S) else {
        return out;
    };
    let residual_sd = |rows: &[Row], beta: &[f64]| {
        let n = rows.len().max(2) as f64;
        (rows
            .iter()
            .map(|r| (r.lap_s - predict(&layout, beta, r)).powi(2))
            .sum::<f64>()
            / (n - 1.0))
            .sqrt()
            .max(0.1)
    };
    let sd = residual_sd(&clean, &first);
    let kept: Vec<Row> = clean
        .iter()
        .copied()
        .filter(|r| (r.lap_s - predict(&layout, &first, r)).abs() <= OUTLIER_SDS * sd)
        .collect();
    let sd = residual_sd(&kept, &first);
    let Some((beta, l)) = solve(&layout, &kept, &prior, sd) else {
        return out;
    };
    let noise_sd = residual_sd(&kept, &beta);

    out.clean_laps = kept.len();
    out.noise_sd_s = noise_sd;
    out.fuel_s_per_lap = beta[layout.fuel()];
    out.dirty_air_penalty_s = beta[layout.dirty()].max(0.0);
    for (&number, &d) in &index {
        if kept.iter().any(|r| r.driver == d) {
            out.driver_wear_s_per_lap
                .insert(number, beta[layout.driver_wear(d)]);
        }
    }

    // Stint lengths by compound: (tyre age at the end, ended in a stop?).
    // A stint still running counts as "at least this long" (censored):
    // leaving those out would only count the stints that ended early.
    let last_lap = laps.iter().map(|l| l.lap).max().unwrap_or(0);
    let mut stints: BTreeMap<Compound, Vec<(u32, bool)>> = BTreeMap::new();
    for d in &drivers {
        let mut own: Vec<&FitLap> = laps.iter().filter(|l| l.driver_number == *d).collect();
        own.sort_by_key(|l| l.lap);
        for pair in own.windows(2) {
            let (before, after) = (pair[0], pair[1]);
            let reset = matches!(
                (before.tyre_age_laps, after.tyre_age_laps),
                (Some(a), Some(b)) if b < a
            ) || before.compound != after.compound;
            if reset
                && let (Some(c), Some(age)) = (
                    dry_compound(before.compound.as_deref()),
                    before.tyre_age_laps,
                )
            {
                stints.entry(c).or_default().push((age, true));
            }
        }
        // Still out on track (ran one of the last couple of laps).
        if let Some(now) = own.last().filter(|l| l.lap + 2 >= last_lap)
            && let (Some(c), Some(age)) = (dry_compound(now.compound.as_deref()), now.tyre_age_laps)
        {
            stints.entry(c).or_default().push((age, false));
        }
    }

    for fit in &mut out.compounds {
        let c = fit.compound;
        let on_it: Vec<&Row> = kept.iter().filter(|r| r.compound == c).collect();
        fit.laps = on_it.len();
        let prior_params = c.prior();
        let wear = beta[layout.wear(c)].clamp(0.0, MAX_WEAR_S_PER_LAP);
        fit.wear_sd_s = posterior_sd(&l, layout.wear(c));
        let offset = layout.offset(c).map_or(0.0, |i| beta[i]);

        let residuals: Vec<(u32, usize, f64)> = on_it
            .iter()
            .map(|r| (r.age as u32, r.driver, r.lap_s - predict(&layout, &beta, r)))
            .collect();
        fit.cliff_age = find_cliff(&residuals, noise_sd);

        let seen = stints.get(&c).map_or(&[][..], Vec::as_slice);
        fit.stints = seen.iter().filter(|s| s.1).count();
        let life = match fit.cliff_age {
            Some(age) => age,
            None => {
                let prior_life = f64::from(prior_params.life_laps);
                match median_stint(seen) {
                    Some(observed) => {
                        let n = fit.stints as f64;
                        let w = n / (n + LIFE_PRIOR_STINTS);
                        (prior_life + w * (f64::from(observed) - prior_life))
                            .round()
                            .max(1.0) as u32
                    }
                    // Most stints are still running: no reason to doubt
                    // the prior yet.
                    None => prior_params.life_laps,
                }
            }
        };

        fit.params = CompoundParams {
            pace_offset_s: offset,
            degradation_s_per_lap: wear,
            life_laps: life,
        };
        out.tyres.set(c, fit.params);
    }

    // Overtake margin from the laps that started close behind another car.
    let rows_by_key: BTreeMap<(u32, u32), &FitLap> =
        laps.iter().map(|l| ((l.driver_number, l.lap), l)).collect();
    let by_place: BTreeMap<(u32, u32), u32> = laps
        .iter()
        .filter_map(|l| Some(((l.lap, l.position?), l.driver_number)))
        .collect();
    let model_lap = |l: &FitLap| -> Option<f64> {
        let row = Row {
            driver: *index.get(&l.driver_number)?,
            compound: dry_compound(l.compound.as_deref())?,
            age: f64::from(l.tyre_age_laps?),
            lap: f64::from(l.lap),
            dirty: false,
            lap_s: 0.0,
        };
        Some(predict(&layout, &beta, &row))
    };
    let racing = |l: &FitLap| !l.pit && !l.neutralised && l.lap > FIRST_CLEAN_LAP;
    let mut chances = Vec::new();
    for behind in laps.iter().filter(|l| racing(l)) {
        let Some(&start_gap) = interval.get(&(behind.driver_number, behind.lap - 1)) else {
            continue;
        };
        if !(0.0..=config.dirty_air_window_s).contains(&start_gap) {
            continue;
        }
        let Some(before) = rows_by_key.get(&(behind.driver_number, behind.lap - 1)) else {
            continue;
        };
        let Some(place) = before.position.filter(|&p| p > 1) else {
            continue;
        };
        let Some(&ahead_number) = by_place.get(&(behind.lap - 1, place - 1)) else {
            continue;
        };
        let Some(ahead) = rows_by_key.get(&(ahead_number, behind.lap)) else {
            continue;
        };
        if !racing(ahead) {
            continue;
        }
        let (Some(pace_behind), Some(pace_ahead), Some(pos_behind), Some(pos_ahead)) = (
            model_lap(behind),
            model_lap(ahead),
            behind.position,
            ahead.position,
        ) else {
            continue;
        };
        let advantage = pace_ahead - (pace_behind + out.dirty_air_penalty_s) - start_gap;
        chances.push((advantage, pos_behind < pos_ahead));
    }
    out.dirty_air_laps = chances.len();
    out.passes = chances.iter().filter(|c| c.1).count();
    out.overtake_margin_s = fit_margin(&chances, config.overtake_margin_s, config.lap_noise_sd_s);

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A deterministic race: `drivers` cars, `laps` laps, one stop each at
    /// `stop_lap` from `first` to `second`, with the given true numbers.
    struct Truth {
        wear: [f64; 3],
        offset: [f64; 3],
        fuel: f64,
    }

    fn compound_name(c: Compound) -> &'static str {
        match c {
            Compound::Soft => "SOFT",
            Compound::Medium => "MEDIUM",
            _ => "HARD",
        }
    }

    fn idx(c: Compound) -> usize {
        match c {
            Compound::Soft => 0,
            Compound::Medium => 1,
            _ => 2,
        }
    }

    fn race(
        truth: &Truth,
        drivers: u32,
        laps: u32,
        first: Compound,
        second: Compound,
    ) -> Vec<FitLap> {
        let mut out = Vec::new();
        // Tiny deterministic jitter so the fit isn't exact.
        let mut seed = 7_u64;
        let mut jitter = || {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            ((seed >> 33) as f64 / (1u64 << 31) as f64 - 0.5) * 0.2
        };
        for d in 0..drivers {
            // Stops spread over laps 18-28 so age and lap aren't collinear.
            let stop = 18 + (d * 3) % 11;
            for lap in 1..=laps {
                let (c, age) = if lap <= stop {
                    (first, lap)
                } else {
                    (second, lap - stop)
                };
                let pace = 90.0 + f64::from(d) * 0.2;
                let s = pace + truth.offset[idx(c)] + truth.wear[idx(c)] * f64::from(age)
                    - truth.fuel * f64::from(lap)
                    + jitter();
                out.push(FitLap {
                    driver_number: d + 1,
                    lap,
                    lap_ms: (s * 1000.0).round() as i64,
                    compound: Some(compound_name(c).into()),
                    tyre_age_laps: Some(age),
                    position: Some(d + 1),
                    // Spread far apart: no dirty air in this race.
                    gap_to_leader_ms: Some(i64::from(d) * 5_000),
                    pit: lap == stop || lap == stop + 1,
                    neutralised: false,
                });
            }
        }
        out
    }

    fn compound(fit: &TyreFit, c: Compound) -> CompoundFit {
        *fit.compounds.iter().find(|f| f.compound == c).unwrap()
    }

    #[test]
    fn no_laps_means_the_priors() {
        let config = SimConfig::default();
        let fit = fit(&[], &config);
        assert_eq!(fit.tyres, TyreParams::default());
        assert_eq!(fit.clean_laps, 0);
        assert_eq!(fit.overtake_margin_s, config.overtake_margin_s);
    }

    #[test]
    fn recovers_wear_once_fuel_is_taken_out() {
        let truth = Truth {
            wear: [0.0, 0.09, 0.06],
            offset: [0.0, 0.0, 0.5],
            fuel: 0.06,
        };
        let laps = race(&truth, 20, 55, Compound::Medium, Compound::Hard);
        let fit = fit(&laps, &SimConfig::default());

        let (m, h) = (
            compound(&fit, Compound::Medium),
            compound(&fit, Compound::Hard),
        );
        assert!(
            (m.params.degradation_s_per_lap - 0.09).abs() < 0.015,
            "{m:?}"
        );
        assert!(
            (h.params.degradation_s_per_lap - 0.06).abs() < 0.015,
            "{h:?}"
        );
        assert!(
            (fit.fuel_s_per_lap - 0.06).abs() < 0.015,
            "{}",
            fit.fuel_s_per_lap
        );
        // Gap measured, relative to medium (soft is the baseline).
        let gap = h.params.pace_offset_s - m.params.pace_offset_s;
        assert!((gap - 0.5).abs() < 0.1, "hard - medium = {gap}");
        assert!(m.laps > 300 && h.laps > 300);
    }

    #[test]
    fn a_few_laps_stay_near_the_prior() {
        let truth = Truth {
            wear: [0.0, 0.2, 0.2],
            offset: [0.0, 0.4, 0.8],
            fuel: 0.055,
        };
        let laps = race(&truth, 3, 5, Compound::Medium, Compound::Hard);
        let fit = fit(&laps, &SimConfig::default());
        let m = compound(&fit, Compound::Medium);
        let prior = Compound::Medium.prior().degradation_s_per_lap;
        // Moves toward 0.2, but nowhere near all the way on ~12 laps.
        assert!(m.params.degradation_s_per_lap > prior);
        assert!(m.params.degradation_s_per_lap < 0.15, "{m:?}");
        assert!(m.wear_sd_s > 0.01);
    }

    #[test]
    fn stint_lengths_move_tyre_life() {
        let truth = Truth {
            wear: [0.08, 0.05, 0.03],
            offset: [0.0, 0.4, 0.8],
            fuel: 0.055,
        };
        // Every car stops off mediums between laps 18 and 28.
        let laps = race(&truth, 20, 55, Compound::Medium, Compound::Hard);
        let fit = fit(&laps, &SimConfig::default());
        let m = compound(&fit, Compound::Medium);
        assert_eq!(m.stints, 20);
        assert!(
            m.params.life_laps < Compound::Medium.prior().life_laps,
            "{m:?}"
        );
        assert!(m.cliff_age.is_none());
    }

    #[test]
    fn a_wear_cliff_is_found() {
        let mut points = Vec::new();
        for d in 0..4 {
            for age in 1..30_u32 {
                let extra = if age > 20 {
                    0.15 * f64::from(age - 20)
                } else {
                    0.0
                };
                points.push((age, d, extra));
            }
        }
        let cliff = find_cliff(&points, 0.3).unwrap();
        assert!((19..=21).contains(&cliff), "{cliff}");
        // Flat residuals: no cliff.
        let flat: Vec<_> = points.iter().map(|&(a, d, _)| (a, d, 0.0)).collect();
        assert_eq!(find_cliff(&flat, 0.3), None);
    }

    #[test]
    fn margin_follows_the_passes() {
        // Passes happen once the advantage beats ~1 s.
        let chances: Vec<(f64, bool)> = (0..200)
            .map(|i| {
                let x = f64::from(i) / 100.0 - 0.5; // -0.5 .. 1.5
                (x, x > 1.0)
            })
            .collect();
        let m = fit_margin(&chances, 0.5, 0.3);
        assert!((m - 1.0).abs() < 0.2, "{m}");
        // No close laps: the prior.
        assert_eq!(fit_margin(&[], 0.5, 0.3), 0.5);
    }

    #[test]
    fn running_stints_keep_short_ones_from_setting_the_life() {
        // Two cars stopped early; eight are still going at 20 laps.
        let mut stints = vec![(8, true), (10, true)];
        stints.extend([(20, false); 8]);
        assert_eq!(median_stint(&stints), None);
        // Counted on their own, the two stops would say 9 laps.
        assert_eq!(median_stint(&[(8, true), (10, true)]), Some(8));
        // Most have now stopped: S = 6/7, then 4/7, then 3/7 at 23.
        let mut stints = vec![(21, true), (22, true), (22, true), (23, true), (24, true)];
        stints.extend([(25, false); 2]);
        assert_eq!(median_stint(&stints), Some(23));
    }

    #[test]
    fn normal_cdf_is_accurate() {
        assert!((normal_cdf(0.0) - 0.5).abs() < 1e-7);
        assert!((normal_cdf(1.96) - 0.975).abs() < 1e-3);
        assert!((normal_cdf(-1.96) - 0.025).abs() < 1e-3);
    }

    #[test]
    fn dirty_air_is_measured() {
        let truth = Truth {
            wear: [0.08, 0.05, 0.03],
            offset: [0.0, 0.4, 0.8],
            fuel: 0.055,
        };
        let mut laps = race(&truth, 20, 55, Compound::Medium, Compound::Hard);
        // Even cars finish every even lap 0.5 s behind the car ahead, and
        // lose 0.6 s on the lap after (it starts in dirty air). Always in
        // dirty air would be indistinguishable from being slower.
        for l in &mut laps {
            if l.driver_number % 2 == 0 {
                if l.lap % 2 == 0 {
                    l.gap_to_leader_ms = Some(i64::from(l.driver_number - 2) * 5_000 + 500);
                } else if !l.pit && l.lap > 1 {
                    l.lap_ms += 600;
                }
            }
        }
        let fit = fit(&laps, &SimConfig::default());
        assert!(
            (fit.dirty_air_penalty_s - 0.6).abs() < 0.1,
            "{}",
            fit.dirty_air_penalty_s
        );
    }
}
