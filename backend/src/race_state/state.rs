#[derive(Debug, Clone)]
pub struct RaceState {
    pub driver_number: u32,
    pub position: u32,
    pub lap: u32,
    pub lap_time: Option<f64>,
}
