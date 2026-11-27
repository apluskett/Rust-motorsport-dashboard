//! Circuit outlines for the track map.
//!
//! Outlines are generated offline by `scripts/build_track_outline.py`
//! from FastF1 data and committed under `static/tracks/`. Coordinates are
//! in F1's position-feed system (decimetres, already rotated and y-flipped
//! for SVG). Live `Position.z` samples arrive unrotated; `feed_point`
//! applies the same rotation and flip so cars land on the outline.

use std::sync::LazyLock;

use serde::Deserialize;

/// Where a corner is. The outline files also give its number and letter;
/// the map doesn't label corners (only cars), so they aren't read, but the
/// corners still count toward the map's bounds so the view doesn't change.
#[derive(Debug, Deserialize)]
pub struct Corner {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Deserialize)]
struct OutlineFile {
    circuit: String,
    /// The rotation build_track_outline.py applied to the outline.
    #[serde(default)]
    rotation_deg: f64,
    points: Vec<[f64; 2]>,
    corners: Vec<Corner>,
}

#[derive(Debug)]
pub struct TrackOutline {
    pub circuit: String,
    /// Points around one lap, starting at the start/finish line in the
    /// direction of travel.
    pub points: Vec<[f64; 2]>,
    pub corners: Vec<Corner>,
    /// Degrees the outline was rotated from F1's raw coordinates.
    pub rotation_deg: f64,
    /// How long the lap the outline was taken from took, when known
    /// (`track_outline`'s `lap_ms`): paces cars with no position feed
    /// before they've set a lap time.
    pub reference_lap_s: Option<f64>,
    /// `cumulative[i]` is the distance from the line to `points[i]`. One
    /// extra entry at the end is the full lap length, including the
    /// closing segment back to the line.
    cumulative: Vec<f64>,
}

/// Bounding box with padding, for an SVG `viewBox`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewBox {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl ViewBox {
    pub fn attr(&self) -> String {
        format!(
            "{:.0} {:.0} {:.0} {:.0}",
            self.x, self.y, self.width, self.height
        )
    }

    /// Size of the larger side. Markers are sized relative to this so
    /// they look the same on any circuit.
    pub fn span(&self) -> f64 {
        self.width.max(self.height)
    }
}

impl TrackOutline {
    pub fn from_json(json: &str) -> Result<Self, String> {
        let file: OutlineFile =
            serde_json::from_str(json).map_err(|e| format!("bad track outline: {e}"))?;
        let mut outline = Self::from_points(file.circuit, file.points, file.rotation_deg)?;
        outline.corners = file.corners;
        Ok(outline)
    }

    /// An outline from points already on the outline's axes (rotated by
    /// `rotation_deg`, y flipped), starting at the start/finish line. No
    /// corners: `track_builder` makes these from the position feed.
    pub fn from_points(
        circuit: String,
        points: Vec<[f64; 2]>,
        rotation_deg: f64,
    ) -> Result<Self, String> {
        if points.len() < 3 {
            return Err("track outline needs at least 3 points".into());
        }

        let mut cumulative = Vec::with_capacity(points.len() + 1);
        let mut total = 0.0;
        cumulative.push(0.0);
        for i in 1..=points.len() {
            // The last step wraps round to close the loop.
            total += distance(points[i - 1], points[i % points.len()]);
            cumulative.push(total);
        }
        if total <= 0.0 {
            return Err("track outline has zero length".into());
        }

        Ok(Self {
            circuit,
            points,
            corners: Vec::new(),
            rotation_deg,
            reference_lap_s: None,
            cumulative,
        })
    }

    pub fn lap_length(&self) -> f64 {
        *self.cumulative.last().expect("checked in from_json")
    }

    /// The point a given fraction of the way round the lap, measured
    /// along the track from the start/finish line. Values outside 0–1
    /// wrap, so 1.25 is a quarter of the way into the next lap.
    ///
    /// This is how cars are placed when all we know is how far round the
    /// lap they are (e.g. from timing gaps), with no X/Y position feed.
    pub fn point_at(&self, fraction: f64) -> [f64; 2] {
        let target = fraction.rem_euclid(1.0) * self.lap_length();
        // First segment whose end is past the target.
        let seg = self.cumulative.partition_point(|&d| d <= target).max(1) - 1;
        let start = self.points[seg];
        let end = self.points[(seg + 1) % self.points.len()];
        let seg_len = self.cumulative[seg + 1] - self.cumulative[seg];
        let t = if seg_len > 0.0 {
            (target - self.cumulative[seg]) / seg_len
        } else {
            0.0
        };
        [
            start[0] + (end[0] - start[0]) * t,
            start[1] + (end[1] - start[1]) * t,
        ]
    }

    /// A raw position-feed point (F1 decimetres, as `car_positions` sends
    /// it) on the outline's axes: the same rotation build_track_outline.py
    /// applied (`[x, y] @ [[cos, sin], [-sin, cos]]`), then y flipped for SVG.
    pub fn feed_point(&self, x: f64, y: f64) -> [f64; 2] {
        feed_to_outline(self.rotation_deg, x, y)
    }

    /// SVG path data for the closed circuit.
    pub fn svg_path(&self) -> String {
        let mut d = String::with_capacity(self.points.len() * 16);
        for (i, [x, y]) in self.points.iter().enumerate() {
            d.push(if i == 0 { 'M' } else { 'L' });
            d.push_str(&format!("{x:.0} {y:.0} "));
        }
        d.push('Z');
        d
    }

    /// Bounding box of the outline and corner markers, padded by
    /// `padding` (a fraction of the larger side) so labels fit.
    pub fn view_box(&self, padding: f64) -> ViewBox {
        let all = self
            .points
            .iter()
            .copied()
            .chain(self.corners.iter().map(|c| [c.x, c.y]));
        let (mut min_x, mut min_y) = (f64::INFINITY, f64::INFINITY);
        let (mut max_x, mut max_y) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
        for [x, y] in all {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
        let pad = (max_x - min_x).max(max_y - min_y) * padding;
        ViewBox {
            x: min_x - pad,
            y: min_y - pad,
            width: max_x - min_x + 2.0 * pad,
            height: max_y - min_y + 2.0 * pad,
        }
    }
}

/// Autódromo José Carlos Pace (Interlagos), São Paulo GP.
pub fn interlagos() -> &'static TrackOutline {
    static TRACK: LazyLock<TrackOutline> = LazyLock::new(|| {
        TrackOutline::from_json(include_str!("../static/tracks/interlagos.json"))
            .expect("committed Interlagos outline is valid")
    });
    &TRACK
}

/// Las Vegas Strip Circuit, Las Vegas GP.
pub fn las_vegas() -> &'static TrackOutline {
    static TRACK: LazyLock<TrackOutline> = LazyLock::new(|| {
        TrackOutline::from_json(include_str!("../static/tracks/las-vegas.json"))
            .expect("committed Las Vegas outline is valid")
    });
    &TRACK
}

/// Outlines we have, and words that pick each out of the session's
/// event name ("São Paulo Grand Prix"). Add a circuit by building its
/// outline with `scripts/build_track_outline.py` and adding a line here.
type Outline = fn() -> &'static TrackOutline;

const OUTLINES: &[(&[&str], Outline)] = &[
    (&["são paulo", "sao paulo", "brazil"], interlagos),
    (&["las vegas"], las_vegas),
];

/// The committed outline for an event, if there is one.
pub fn committed_for_event(event_name: &str) -> Option<&'static TrackOutline> {
    let name = event_name.to_lowercase();
    OUTLINES
        .iter()
        .find(|(words, _)| words.iter().any(|w| name.contains(w)))
        .map(|(_, outline)| outline())
}

/// The outline for an event: the committed one, else the one
/// `track_builder` learned from this session's position feed. `None`
/// until a car has driven a full lap: no map beats the wrong one.
pub fn for_event(event_name: &str) -> Option<&'static TrackOutline> {
    committed_for_event(event_name).or_else(|| crate::track_builder::learned(event_name))
}

/// `TrackOutline::feed_point` for an outline rotated by `rotation_deg`.
pub(crate) fn feed_to_outline(rotation_deg: f64, x: f64, y: f64) -> [f64; 2] {
    let (sin, cos) = rotation_deg.to_radians().sin_cos();
    [x * cos - y * sin, -(x * sin + y * cos)]
}

pub(crate) fn distance(a: [f64; 2], b: [f64; 2]) -> f64 {
    (b[0] - a[0]).hypot(b[1] - a[1])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 100 × 100 square, start at the top-left corner, lap length 400.
    fn square() -> TrackOutline {
        TrackOutline::from_json(
            r#"{"circuit": "Square",
                "points": [[0,0],[100,0],[100,100],[0,100]],
                "corners": [{"number": 1, "letter": "", "x": 100, "y": 0}]}"#,
        )
        .unwrap()
    }

    fn assert_near(actual: [f64; 2], expected: [f64; 2]) {
        assert!(
            distance(actual, expected) < 1e-9,
            "expected {expected:?}, got {actual:?}"
        );
    }

    #[test]
    fn lap_length_includes_closing_segment() {
        assert_eq!(square().lap_length(), 400.0);
    }

    #[test]
    fn point_at_walks_along_the_track() {
        let t = square();
        assert_near(t.point_at(0.0), [0.0, 0.0]);
        assert_near(t.point_at(0.125), [50.0, 0.0]);
        assert_near(t.point_at(0.25), [100.0, 0.0]);
        assert_near(t.point_at(0.5), [100.0, 100.0]);
        // Last segment is the closing one, back up the left side.
        assert_near(t.point_at(0.875), [0.0, 50.0]);
    }

    #[test]
    fn point_at_wraps_laps() {
        let t = square();
        assert_near(t.point_at(1.0), [0.0, 0.0]);
        assert_near(t.point_at(1.125), [50.0, 0.0]);
        assert_near(t.point_at(-0.125), [0.0, 50.0]);
    }

    #[test]
    fn view_box_pads_the_bounds() {
        let vb = square().view_box(0.1);
        assert_eq!(
            vb,
            ViewBox {
                x: -10.0,
                y: -10.0,
                width: 120.0,
                height: 120.0
            }
        );
    }

    #[test]
    fn svg_path_is_closed() {
        assert_eq!(square().svg_path(), "M0 0 L100 0 L100 100 L0 100 Z");
    }

    #[test]
    fn rejects_degenerate_outlines() {
        assert!(
            TrackOutline::from_json(r#"{"circuit":"x","points":[[0,0],[1,1]],"corners":[]}"#)
                .is_err()
        );
        assert!(TrackOutline::from_json("not json").is_err());
    }

    #[test]
    fn feed_points_get_the_outline_rotation_and_flip() {
        let mut t = square();
        let [x, y] = t.feed_point(10.0, 5.0);
        assert!((x - 10.0).abs() < 1e-9 && (y + 5.0).abs() < 1e-9);
        t.rotation_deg = 90.0;
        let [x, y] = t.feed_point(10.0, 0.0);
        assert!(x.abs() < 1e-9 && (y + 10.0).abs() < 1e-9, "{x} {y}");
    }

    #[test]
    fn events_pick_their_outline_and_unknown_circuits_get_none() {
        assert!(std::ptr::eq(
            for_event("São Paulo Grand Prix").unwrap(),
            interlagos()
        ));
        assert!(std::ptr::eq(
            for_event("SAO PAULO GRAND PRIX").unwrap(),
            interlagos()
        ));
        assert!(committed_for_event("Monaco Grand Prix").is_none());
    }

    #[test]
    fn interlagos_outline_loads() {
        let t = interlagos();
        assert!(t.points.len() > 100, "only {} points", t.points.len());
        // Interlagos is ~4.31 km; outline is in decimetres.
        let km = t.lap_length() / 10_000.0;
        assert!((4.0..4.6).contains(&km), "lap length {km:.2} km");
        assert!(t.corners.len() >= 10);
    }
}
