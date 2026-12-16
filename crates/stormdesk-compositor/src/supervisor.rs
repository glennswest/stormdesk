//! Shell supervision with backoff (COMP-009).
#![forbid(unsafe_code)]

use std::time::{Duration, Instant};

/// Restart delays: 0.5 s, 1 s, 2 s, … capped at 10 s. Reset after the shell has stayed up
/// for `STABLE_AFTER`.
#[derive(Debug)]
pub struct Backoff {
    attempt: u32,
    last_start: Option<Instant>,
}

pub const STABLE_AFTER: Duration = Duration::from_secs(30);
pub const MAX_DELAY: Duration = Duration::from_secs(10);

impl Backoff {
    pub fn new() -> Self {
        Self {
            attempt: 0,
            last_start: None,
        }
    }

    pub fn started(&mut self, now: Instant) {
        self.last_start = Some(now);
    }

    /// Delay before the next restart after an exit at `now`.
    pub fn next_delay(&mut self, now: Instant) -> Duration {
        if self
            .last_start
            .is_some_and(|s| now.duration_since(s) >= STABLE_AFTER)
        {
            self.attempt = 0;
        }
        let ms = 500u64.saturating_mul(1 << self.attempt.min(16));
        self.attempt += 1;
        Duration::from_millis(ms).min(MAX_DELAY)
    }
}

impl Default for Backoff {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comp_009_sequence() {
        let mut b = Backoff::new();
        let t = Instant::now();
        b.started(t);
        let delays: Vec<_> = (0..6).map(|_| b.next_delay(t).as_millis()).collect();
        assert_eq!(delays, [500, 1000, 2000, 4000, 8000, 10000]);
    }

    #[test]
    fn resets_after_stable_run() {
        let mut b = Backoff::new();
        let t = Instant::now();
        b.started(t);
        b.next_delay(t);
        b.next_delay(t);
        b.started(t);
        assert_eq!(b.next_delay(t + STABLE_AFTER).as_millis(), 500);
    }
}
