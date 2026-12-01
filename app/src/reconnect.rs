//! When to try again after a stream or an SRT output lost its connection. A live show should go
//! back on air by itself after a network drop, so the output is started again with a growing
//! pause between tries until the operator stops it.
use std::time::{Duration, Instant};

/// A connection that lasted this long was healthy: its next failure starts the tries again from
/// the shortest pause.
pub const HEALTHY: Duration = Duration::from_secs(30);

/// The pause before try number `attempt` (1 is the first): 2 s, 5 s, then 10 s for good.
pub fn delay(attempt: u32) -> Duration {
    Duration::from_secs(match attempt { 0 | 1 => 2, 2 => 5, _ => 10 })
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Retry {
    attempts: u32,
    /// Not before this moment.
    at: Option<Instant>,
    /// When the output last went on air.
    started: Option<Instant>,
}

impl Retry {
    /// Tries made since the last healthy connection, which is 0 for an output that never failed.
    pub fn attempts(&self) -> u32 { self.attempts }

    /// The output was started and is trying to connect.
    pub fn connected(&mut self, now: Instant) {
        self.started = Some(now);
        self.at = None;
    }

    /// The output failed. Returns how long to wait before the next try.
    pub fn failed(&mut self, now: Instant) -> Duration {
        if self.started.is_some_and(|started| now.saturating_duration_since(started) >= HEALTHY) { self.attempts = 0; }
        self.attempts += 1;
        self.started = None;
        let wait = delay(self.attempts);
        self.at = Some(now + wait);
        wait
    }

    /// Time left before the next try, or `None` when it may start.
    pub fn remaining(&self, now: Instant) -> Option<Duration> {
        self.at.and_then(|at| at.checked_duration_since(now)).filter(|left| !left.is_zero())
    }

    /// The operator stopped or changed the output: the next start is immediate.
    pub fn reset(&mut self) { *self = Self::default(); }
}

/// Seconds a live input has gone without a new picture, or 0 while pictures arrive, nothing has
/// arrived yet (the input's own status then says why) or the input already reports a problem.
/// A camera or network source that stops sending leaves its last picture on screen otherwise.
pub fn stale_seconds(seq: u64, since_last: Option<Duration>, status: &str) -> f32 {
    const AFTER: f32 = 3.0;
    let secs = since_last.map_or(0.0, |d| d.as_secs_f32());
    if seq == 0 || !status.is_empty() || secs < AFTER { 0.0 } else { secs }
}

/// The status line while waiting for the next try.
pub fn waiting_text(left: Duration, attempts: u32) -> String {
    format!("Connection lost. Reconnecting in {} s (attempt {attempts})…", left.as_secs_f64().ceil() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pauses_grow_and_stay_at_ten_seconds() {
        let secs: Vec<u64> = (1..=6).map(|attempt| delay(attempt).as_secs()).collect();
        assert_eq!(secs, [2, 5, 10, 10, 10, 10]);
    }

    #[test]
    fn a_failure_blocks_the_next_try_until_the_pause_is_over() {
        let mut retry = Retry::default();
        let now = Instant::now();
        assert!(retry.remaining(now).is_none(), "an output that never failed starts at once");
        retry.connected(now);
        assert_eq!(retry.failed(now + Duration::from_secs(3)), Duration::from_secs(2));
        let later = now + Duration::from_secs(3);
        assert!(retry.remaining(later + Duration::from_secs(1)).is_some());
        assert!(retry.remaining(later + Duration::from_secs(2)).is_none());
        assert_eq!(retry.attempts(), 1);
    }

    #[test]
    fn repeated_short_lived_connections_keep_the_long_pause() {
        let mut retry = Retry::default();
        let mut now = Instant::now();
        let mut waits = Vec::new();
        for _ in 0..4 {
            retry.connected(now);
            now += Duration::from_secs(5);
            waits.push(retry.failed(now).as_secs());
            now += Duration::from_secs(10);
        }
        assert_eq!(waits, [2, 5, 10, 10]);
    }

    #[test]
    fn a_connection_that_lasted_starts_the_tries_over() {
        let mut retry = Retry::default();
        let mut now = Instant::now();
        for _ in 0..3 {
            retry.connected(now);
            now += Duration::from_secs(1);
            retry.failed(now);
            now += Duration::from_secs(11);
        }
        assert_eq!(retry.attempts(), 3);
        retry.connected(now);
        now += HEALTHY + Duration::from_secs(1);
        assert_eq!(retry.failed(now), Duration::from_secs(2));
        assert_eq!(retry.attempts(), 1);
    }

    #[test]
    fn stopping_the_output_forgets_the_tries() {
        let mut retry = Retry::default();
        let now = Instant::now();
        retry.connected(now);
        retry.failed(now);
        retry.reset();
        assert_eq!(retry.attempts(), 0);
        assert!(retry.remaining(now).is_none());
    }

    #[test]
    fn an_input_whose_pictures_stopped_is_reported_after_three_seconds() {
        let secs = |s: u64| Some(Duration::from_secs(s));
        assert_eq!(stale_seconds(100, secs(2), ""), 0.0, "a short gap is normal");
        assert_eq!(stale_seconds(100, secs(5), ""), 5.0);
        assert_eq!(stale_seconds(0, secs(30), ""), 0.0, "no picture yet: the status explains");
        assert_eq!(stale_seconds(100, secs(30), "No signal"), 0.0, "the input already says why");
        assert_eq!(stale_seconds(100, None, ""), 0.0);
    }

    #[test]
    fn the_status_counts_whole_seconds_up() {
        assert_eq!(waiting_text(Duration::from_millis(1200), 2), "Connection lost. Reconnecting in 2 s (attempt 2)…");
    }
}
