//! Track maps for any circuit.
//!
//! The committed outlines (`static/tracks/`, made offline with FastF1)
//! only cover the circuits someone built one for. For every other circuit:
//!
//! 1. Ingestion sends a `track_outline` (one clean lap from an earlier
//!    session in F1's archive) right after `session_start`; the backend
//!    passes it on and [`register`] keeps it. The map is there from the
//!    first update, even for a recording with no car positions.
//! 2. Without one (no F1 account, offline, a new layout), the map is
//!    learned from the session's own position feed (below).
//!
//! Either way the outline is one lap in F1's own coordinates, starting at
//! the start/finish line in the direction of travel: the same coordinates
//! the cars' dots are drawn in, so the cars always run along it, at any
//! circuit, live or replayed.
//!
//! Learning: each car's trail of `[epoch ms, x, y]` samples is recorded
//! from the moment its lap count ticks over (it crossed the line) until it
//! ticks over again.
//!
//! A lap only counts if the car stayed on track and out of the pits the
//! whole way, the samples have no long holes (a fast replay can skip
//! seconds between updates; that would cut corners), and it closes into a
//! loop of a plausible length. If a fast replay never gives a clean lap,
//! the least gappy of the first few rough ones is used, so there is still
//! a map.
//!
//! The outline is turned so the circuit's longest direction runs across
//! the panel (principal axis of the points). Learned outlines live for the
//! life of the process, one per event name.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use crate::track::{self, TrackOutline, distance};

/// Largest hole between two samples (F1 time) in a clean lap. The feed
/// sends a car's place a few times a second.
const MAX_CLEAN_GAP_MS: f64 = 2_000.0;
/// Rough laps (holes over `MAX_CLEAN_GAP_MS`) to collect before giving up
/// on a clean one and drawing the best rough one.
const ROUGH_LAPS_BEFORE_FALLBACK: usize = 3;
/// Shortest and longest believable lap, decimetres (Monaco is 3.3 km,
/// Spa 7.0 km). Anything else is a lap that went wrong (pit, tow, glitch).
const MIN_LAP_DM: f64 = 20_000.0;
const MAX_LAP_DM: f64 = 80_000.0;
/// Samples closer than this to the last kept one add nothing (a car
/// stopped on the grid sends the same place over and over).
const MIN_STEP_DM: f64 = 5.0;

/// One car in one backend record, as the builder needs it.
pub struct CarSample<'a> {
    pub number: u32,
    /// Laps as timing counts them; a change means the car crossed the line.
    pub lap: Option<u32>,
    /// On track, not in the pit lane, not retired.
    pub racing: bool,
    /// Recent places, `[epoch ms, x, y]` in F1's raw coordinates.
    pub trail: &'a [[f64; 3]],
}

/// The outline for an event from ingestion's `track_outline`, else the
/// one learned from positions, once there is one.
pub fn learned(event_name: &str) -> Option<&'static TrackOutline> {
    circuits().get(event_name)?.outline
}

/// A `track_outline` frame from the backend (`TrackOutline::frame`).
#[derive(serde::Deserialize)]
struct OutlineFrame {
    #[serde(rename = "type")]
    kind: String,
    event_name: String,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    lap_ms: Option<f64>,
    points: Vec<[f64; 2]>,
}

/// Keep the outline in a backend `track_outline` frame as its event's map.
/// `false` for any other message. Ingestion resends it after every
/// `session_start` and each viewer's socket gets it too, so a repeat for
/// an event that already has one changes nothing. Beats a learned map; a
/// committed outline beats both.
pub fn register(json: &str) -> bool {
    let Ok(frame) = serde_json::from_str::<OutlineFrame>(json) else {
        return false;
    };
    if frame.kind != "track_outline" {
        return false;
    }
    if track::committed_for_event(&frame.event_name).is_some() {
        return true;
    }
    let mut circuits = circuits();
    let circuit = circuits.entry(frame.event_name.clone()).or_default();
    if circuit.from_archive {
        return true;
    }
    // Named as a learned map would be, so a page already showing one
    // isn't reloaded for the same circuit.
    let name = circuit
        .outline
        .map(|o| o.circuit.clone())
        .unwrap_or_else(|| circuit_name(&frame.event_name));
    match outline_from_lap(name, &frame.points) {
        Ok(mut outline) => {
            outline.reference_lap_s = frame.lap_ms.filter(|&ms| ms > 0.0).map(|ms| ms / 1000.0);
            println!(
                "Track map for {} from ingestion: {} points, {:.2} km ({})",
                frame.event_name,
                outline.points.len(),
                outline.lap_length() / 10_000.0,
                frame.source.as_deref().unwrap_or("no source"),
            );
            circuit.outline = Some(Box::leak(Box::new(outline)));
            circuit.from_archive = true;
            circuit.cars.clear();
            circuit.rough.clear();
        }
        Err(error) => eprintln!("Track outline for {} unusable: {error}", frame.event_name),
    }
    true
}

/// Feed one backend record's cars to the builder for `event_name`.
/// Records may be seen more than once (one render per viewer); samples
/// already seen are ignored. Circuits with a committed outline are skipped.
pub fn observe<'a>(event_name: &str, cars: impl IntoIterator<Item = CarSample<'a>>) {
    if track::committed_for_event(event_name).is_some() {
        return;
    }
    let mut circuits = circuits();
    let circuit = circuits.entry(event_name.to_owned()).or_default();
    if circuit.outline.is_some() {
        return;
    }
    if let Some(points) = circuit.observe(cars) {
        circuit.cars.clear();
        circuit.rough.clear();
        match outline_from_lap(circuit_name(event_name), &points) {
            Ok(outline) => {
                println!(
                    "Track map for {event_name} learned from the position feed: {} points, {:.2} km",
                    outline.points.len(),
                    outline.lap_length() / 10_000.0
                );
                // One per event for the life of the process, like the
                // committed outlines' statics.
                circuit.outline = Some(Box::leak(Box::new(outline)));
            }
            Err(error) => eprintln!("Track map for {event_name} not usable: {error}"),
        }
    }
}

fn circuits() -> std::sync::MutexGuard<'static, HashMap<String, Circuit>> {
    static CIRCUITS: LazyLock<Mutex<HashMap<String, Circuit>>> = LazyLock::new(Mutex::default);
    CIRCUITS.lock().unwrap_or_else(|e| e.into_inner())
}

/// "Bahrain Grand Prix" -> "Bahrain", for the map's heading.
fn circuit_name(event_name: &str) -> String {
    let name = event_name.trim();
    match name.strip_suffix("Grand Prix").map(str::trim) {
        Some(short) if !short.is_empty() => short.to_owned(),
        _ => name.to_owned(),
    }
}

/// Raw lap points (F1 coordinates) -> an outline turned so its long side
/// is horizontal, on the same axes `feed_point` puts the cars on.
fn outline_from_lap(circuit: String, raw: &[[f64; 2]]) -> Result<TrackOutline, String> {
    let rotation_deg = landscape_rotation(raw);
    let points = raw
        .iter()
        .map(|&[x, y]| track::feed_to_outline(rotation_deg, x, y))
        .collect();
    TrackOutline::from_points(circuit, points, rotation_deg)
}

/// Degrees to turn the points by so their principal axis (the direction
/// they spread out most along) lies along x.
fn landscape_rotation(points: &[[f64; 2]]) -> f64 {
    let n = points.len() as f64;
    let (mx, my) = points
        .iter()
        .fold((0.0, 0.0), |(sx, sy), [x, y]| (sx + x / n, sy + y / n));
    let (mut sxx, mut syy, mut sxy) = (0.0, 0.0, 0.0);
    for [x, y] in points {
        let (dx, dy) = (x - mx, y - my);
        sxx += dx * dx;
        syy += dy * dy;
        sxy += dx * dy;
    }
    let axis = 0.5 * (2.0 * sxy).atan2(sxx - syy);
    -axis.to_degrees()
}

/// What has been learned at one circuit so far.
#[derive(Default)]
struct Circuit {
    cars: HashMap<u32, CarLap>,
    /// Complete laps with holes in, kept in case no clean lap comes.
    rough: Vec<Lap>,
    outline: Option<&'static TrackOutline>,
    /// `outline` came from ingestion's `track_outline`, not from laps.
    from_archive: bool,
}

/// One car's lap in progress.
#[derive(Default)]
struct CarLap {
    /// The lap count last seen; `None` before the car is first seen.
    lap: Option<u32>,
    /// Newest sample time taken, so repeated records add nothing.
    last_at: f64,
    /// False until the car first crosses the line while we watch: the lap
    /// we joined in the middle of is no use.
    recording: bool,
    /// The car left the track or went into the pits during this lap.
    spoiled: bool,
    points: Vec<[f64; 2]>,
    last_sample_at: Option<f64>,
    max_gap_ms: f64,
}

struct Lap {
    points: Vec<[f64; 2]>,
    max_gap_ms: f64,
}

impl Circuit {
    /// Take one record's cars; the lap to draw, once there is one.
    fn observe<'a>(
        &mut self,
        cars: impl IntoIterator<Item = CarSample<'a>>,
    ) -> Option<Vec<[f64; 2]>> {
        let mut finished = Vec::new();
        for car in cars {
            let state = self.cars.entry(car.number).or_default();
            if car.lap != state.lap {
                // Crossed the line: the lap just run is complete, and the
                // next starts with this record's new samples.
                if state.recording && !state.spoiled {
                    finished.push(Lap {
                        points: std::mem::take(&mut state.points),
                        max_gap_ms: state.max_gap_ms,
                    });
                }
                state.recording = state.lap.is_some() && car.lap.is_some();
                state.lap = car.lap;
                state.spoiled = false;
                state.points.clear();
                state.last_sample_at = None;
                state.max_gap_ms = 0.0;
            }
            if !car.racing {
                state.spoiled = true;
            }
            for &[at, x, y] in car.trail {
                if at <= state.last_at {
                    continue;
                }
                state.last_at = at;
                if !state.recording {
                    continue;
                }
                if let Some(prev) = state.last_sample_at {
                    state.max_gap_ms = state.max_gap_ms.max(at - prev);
                }
                state.last_sample_at = Some(at);
                if state
                    .points
                    .last()
                    .is_none_or(|&p| distance(p, [x, y]) >= MIN_STEP_DM)
                {
                    state.points.push([x, y]);
                }
            }
        }

        for lap in finished {
            if !is_a_lap(&lap.points) {
                continue;
            }
            if lap.max_gap_ms <= MAX_CLEAN_GAP_MS {
                return Some(lap.points);
            }
            self.rough.push(lap);
        }
        if self.rough.len() >= ROUGH_LAPS_BEFORE_FALLBACK {
            let best = self
                .rough
                .iter()
                .min_by(|a, b| a.max_gap_ms.total_cmp(&b.max_gap_ms))?;
            return Some(best.points.clone());
        }
        None
    }
}

/// A closed loop of believable length: the way back from the last point
/// to the first is no longer than the longest step within the lap (plus
/// a little), so the car really came back to where it started.
fn is_a_lap(points: &[[f64; 2]]) -> bool {
    if points.len() < 20 {
        return false;
    }
    let steps = points.windows(2).map(|w| distance(w[0], w[1]));
    let (length, longest) = steps.fold((0.0, 0.0_f64), |(sum, max), d| (sum + d, max.max(d)));
    let closing = distance(points[points.len() - 1], points[0]);
    (MIN_LAP_DM..=MAX_LAP_DM).contains(&(length + closing)) && closing <= longest * 1.5 + 200.0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 4 km oval-ish loop (an ellipse 2000 × 700 m, raw decimetres),
    /// tilted 30°, sampled `n` times a lap; lap starts at angle 0.
    fn lap_point(fraction: f64) -> [f64; 2] {
        let a = fraction * std::f64::consts::TAU;
        let (x, y) = (10_000.0 * a.cos(), 3_500.0 * a.sin());
        let (s, c) = 30f64.to_radians().sin_cos();
        [x * c - y * s, x * s + y * c]
    }

    /// One record: car 1 at lap `lap`, with samples from `from` to `to`
    /// (lap fractions, can pass 1.0), every `step` of a lap, 90 s laps.
    fn record(
        circuit: &mut Circuit,
        lap: u32,
        from: f64,
        to: f64,
        step: f64,
        racing: bool,
    ) -> Option<Vec<[f64; 2]>> {
        let mut trail = Vec::new();
        let mut f = from;
        while f < to - 1e-9 {
            let [x, y] = lap_point(f);
            trail.push([f * 90_000.0, x, y]);
            f += step;
        }
        circuit.observe([CarSample {
            number: 1,
            lap: Some(lap),
            racing,
            trail: &trail,
        }])
    }

    /// Drive car 1 round from mid-lap 3 through laps 4 and 5, one record
    /// every `record_every` of a lap, samples every `step`.
    fn drive(circuit: &mut Circuit, record_every: f64, step: f64) -> Option<Vec<[f64; 2]>> {
        let mut f: f64 = 3.5;
        while f < 6.2 {
            // A record arriving just after the line holds the samples
            // since the previous record, as the backend's trail does.
            let lap_now = (f + record_every).floor() as u32;
            if let Some(points) = record(circuit, lap_now, f, f + record_every, step, true) {
                return Some(points);
            }
            f += record_every;
        }
        None
    }

    #[test]
    fn a_clean_lap_becomes_the_outline_starting_at_the_line() {
        let mut circuit = Circuit::default();
        let points = drive(&mut circuit, 0.01, 0.002).expect("a lap is learned");
        assert!(is_a_lap(&points));
        // Lap 4 starts at the line (fraction 0 of the loop).
        assert!(
            distance(points[0], lap_point(0.0)) < 300.0,
            "{:?}",
            points[0]
        );
        let length: f64 = points.windows(2).map(|w| distance(w[0], w[1])).sum();
        assert!((40_000.0..48_000.0).contains(&length), "{length}");
    }

    #[test]
    fn repeated_records_add_nothing() {
        let mut once = Circuit::default();
        let mut twice = Circuit::default();
        let mut f: f64 = 3.5;
        let (mut a, mut b) = (None, None);
        while f < 6.2 && a.is_none() {
            let lap = (f + 0.01).floor() as u32;
            a = record(&mut once, lap, f, f + 0.01, 0.002, true);
            b = record(&mut twice, lap, f, f + 0.01, 0.002, true).or(b);
            b = record(&mut twice, lap, f, f + 0.01, 0.002, true).or(b);
            f += 0.01;
        }
        assert_eq!(a, b);
    }

    #[test]
    fn a_lap_through_the_pits_is_not_used() {
        let mut circuit = Circuit::default();
        let mut f: f64 = 3.5;
        let mut learned_on = None;
        while f < 6.2 && learned_on.is_none() {
            let lap = (f + 0.01).floor() as u32;
            // In the pits for a moment on lap 4.
            let racing = !(4.4..4.45).contains(&f);
            if record(&mut circuit, lap, f, f + 0.01, 0.002, racing).is_some() {
                learned_on = Some(lap);
            }
            f += 0.01;
        }
        // Lap 4 was spoiled, so the map comes when lap 5 is done.
        assert_eq!(learned_on, Some(6));
    }

    #[test]
    fn a_fast_replay_with_holes_still_gets_a_map_eventually() {
        let mut circuit = Circuit::default();
        // A record every 0.1 lap (9 s) with only 0.04 lap (3.6 s) of trail.
        let mut f: f64 = 3.5;
        let mut got = None;
        while f < 12.0 && got.is_none() {
            let lap = (f + 0.1).floor() as u32;
            got = record(&mut circuit, lap, f + 0.06, f + 0.1, 0.004, true);
            f += 0.1;
        }
        let points = got.expect("rough laps give a map");
        assert!(is_a_lap(&points));
    }

    #[test]
    fn the_outline_is_turned_landscape_and_cars_land_on_it() {
        let raw: Vec<[f64; 2]> = (0..400).map(|i| lap_point(i as f64 / 400.0)).collect();
        let outline = outline_from_lap("Test".into(), &raw).unwrap();
        let vb = outline.view_box(0.0);
        assert!(vb.width > vb.height * 2.5, "{vb:?}");
        // A car's raw place maps onto the outline's own point.
        let [x, y] = raw[123];
        let on_map = outline.feed_point(x, y);
        assert!(distance(on_map, outline.points[123]) < 1e-6);
    }

    #[test]
    fn circuit_names_drop_grand_prix() {
        assert_eq!(circuit_name("Bahrain Grand Prix"), "Bahrain");
        assert_eq!(circuit_name("Pre-Season Testing"), "Pre-Season Testing");
        assert_eq!(circuit_name("Grand Prix"), "Grand Prix");
    }

    #[test]
    fn short_or_open_paths_are_not_laps() {
        let open: Vec<[f64; 2]> = (0..200).map(|i| lap_point(i as f64 / 400.0)).collect();
        assert!(!is_a_lap(&open));
        let tiny: Vec<[f64; 2]> = (0..200)
            .map(|i| {
                let [x, y] = lap_point(i as f64 / 200.0);
                [x / 10.0, y / 10.0]
            })
            .collect();
        assert!(!is_a_lap(&tiny));
    }

    /// The contract's example outline as the backend sends it, for `event`.
    fn outline_frame(event: &str) -> String {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../contracts/examples");
        let message: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(format!("{dir}/track_outline.json")).unwrap(),
        )
        .unwrap();
        let mut frame = message["payload"].clone();
        frame["type"] = "track_outline".into();
        frame["event_name"] = event.into();
        frame.to_string()
    }

    #[test]
    fn an_outline_from_ingestion_is_the_map_at_once_and_beats_a_learned_one() {
        let event = "Test Outline Grand Prix";
        assert!(learned(event).is_none());
        assert!(register(&outline_frame(event)));
        let map = learned(event).expect("registered");
        assert_eq!(map.circuit, "Test Outline");
        // The example's lap took 91.1 s: it paces cars with no lap time.
        assert_eq!(map.reference_lap_s, Some(91.1));
        assert_eq!(
            track::for_event(event).map(|t| t.points.len()),
            Some(map.points.len())
        );
        // Resent (every session_start, every viewer): the same map, kept.
        assert!(register(&outline_frame(event)));
        assert!(std::ptr::eq(learned(event).unwrap(), map));
        // A car's raw place lands on the outline's own point.
        let raw: serde_json::Value = serde_json::from_str(&outline_frame(event)).unwrap();
        let [x, y] = [
            raw["points"][7][0].as_f64().unwrap(),
            raw["points"][7][1].as_f64().unwrap(),
        ];
        assert!(distance(map.feed_point(x, y), map.points[7]) < 1e-6);
    }

    #[test]
    fn records_and_committed_circuits_are_not_registered() {
        assert!(!register(r#"{"type":"board","lap":3}"#));
        assert!(!register("not json"));
        // Interlagos has a committed FastF1 outline: that one stays.
        assert!(register(&outline_frame("São Paulo Grand Prix")));
        assert!(std::ptr::eq(
            track::for_event("São Paulo Grand Prix").unwrap(),
            track::interlagos()
        ));
    }
}
