use std::collections::HashMap;
use std::sync::RwLock;

use super::state::RaceState;

pub struct RaceStore {
    drivers: RwLock<HashMap<u32, RaceState>>,
}

impl RaceStore {
    pub fn new() -> Self {
        Self {
            drivers: RwLock::new(HashMap::new()),
        }
    }

    pub fn update(&self, state: RaceState) {
        // Nothing in this critical section can panic, so poisoning
        // indicates an unexpected failure elsewhere.
        let mut drivers = self.drivers.write().unwrap();
        drivers.insert(state.driver_number, state);
    }

    pub fn snapshot(&self) -> Vec<RaceState> {
        // Nothing in this critical section can panic, so poisoning
        // indicates an unexpected failure elsewhere.
        let drivers = self.drivers.read().unwrap();
        drivers.values().cloned().collect()
    }
}

impl Default for RaceStore {
    fn default() -> Self {
        Self::new()
    }
}
