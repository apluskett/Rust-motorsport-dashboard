use std::collections::VecDeque;

// A backend record (its JSON, rendered per browser when sent) with its
// sequence number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Update {
    pub seq: u64,
    pub body: String,
}

// Result of requesting missed updates.
#[derive(Debug, PartialEq, Eq)]
pub enum Replay {
    Messages(Vec<Update>),
    TooOld,
}

// Keep a limited history of dashboard updates.
pub struct ReplayBuffer {
    capacity: usize,
    next_seq: u64,
    updates: VecDeque<Update>,
}

impl ReplayBuffer {
    pub fn new(capacity: usize) -> Self {
        assert!(capacity > 0);

        Self {
            capacity,
            next_seq: 1,
            updates: VecDeque::new(),
        }
    }

    // Add an update and assign its sequence number.
    pub fn push(&mut self, body: String) -> Update {
        let update = Update {
            seq: self.next_seq,
            body,
        };

        self.next_seq += 1;

        if self.updates.len() == self.capacity {
            self.updates.pop_front();
        }

        self.updates.push_back(update.clone());
        update
    }

    // Return updates newer than the client's last sequence number.
    pub fn since(&self, last_seen: u64) -> Replay {
        if let Some(oldest) = self.updates.front()
            && last_seen < oldest.seq.saturating_sub(1)
        {
            return Replay::TooOld;
        }

        Replay::Messages(
            self.updates
                .iter()
                .filter(|update| update.seq > last_seen)
                .cloned()
                .collect(),
        )
    }
    // Sprint 6: Get the newest update for resynchronization.
    pub fn latest(&self) -> Option<&Update> {
        self.updates.back()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assigns_sequence_numbers() {
        let mut buffer = ReplayBuffer::new(3);

        assert_eq!(buffer.push("First".into()).seq, 1);
        assert_eq!(buffer.push("Second".into()).seq, 2);
        assert_eq!(buffer.push("Third".into()).seq, 3);
    }

    #[test]
    fn replays_missed_updates() {
        let mut buffer = ReplayBuffer::new(5);

        buffer.push("First".into());
        buffer.push("Second".into());
        buffer.push("Third".into());

        let Replay::Messages(missed) = buffer.since(1) else {
            panic!("Expected replay messages");
        };

        assert_eq!(missed.len(), 2);
        assert_eq!(missed[0].seq, 2);
        assert_eq!(missed[1].seq, 3);
    }

    #[test]
    fn detects_expired_history() {
        let mut buffer = ReplayBuffer::new(2);

        buffer.push("First".into());
        buffer.push("Second".into());
        buffer.push("Third".into());

        assert_eq!(buffer.since(0), Replay::TooOld);
    }

    #[test]
    fn does_not_replay_duplicates() {
        let mut buffer = ReplayBuffer::new(3);

        buffer.push("First".into());
        buffer.push("Second".into());

        assert_eq!(buffer.since(2), Replay::Messages(vec![]));
    }
    //  Sprint 6: Test retrieving the latest update.
    #[test]
    fn returns_latest_update() {
        let mut buffer = ReplayBuffer::new(2);

        assert!(buffer.latest().is_none());

        buffer.push("First".into());
        buffer.push("Second".into());

        let latest = buffer.latest().unwrap();

        assert_eq!(latest.seq, 2);
        assert_eq!(latest.body, "Second");
    }
}
