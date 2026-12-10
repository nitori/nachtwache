//! Pacing: how fast a site is crawled, how it slows down on faults, when a
//! failed page is tried again. All of that is per site.

use std::time::Duration;

use crate::time::UnixSeconds;

/// The fastest rate a site can be set to: ten requests a second.
pub const MAX_PAGES_PER_MINUTE: i64 = 600;
/// The time between two requests to a site never grows beyond this.
pub const MAX_GAP: Duration = Duration::from_secs(600);
/// How far the time between two requests strays from the even rate, so that
/// the requests don't arrive like clockwork. It evens out over a minute.
const JITTER: f64 = 0.2;
/// Largest slow-down factor.
pub const MAX_THROTTLE_FACTOR: i64 = 16;
/// Server errors in a row that slow a site down.
const FAULTS_BEFORE_SLOWDOWN: i64 = 3;
/// Clean responses in a row that speed a slowed-down site up again.
const CLEAN_BEFORE_SPEEDUP: i64 = 10;
/// Waits before the first, second and third retry of a page.
const RETRY_DELAYS_S: [i64; 3] = [300, 1800, 7200];
/// Wait after a 429 that names no `Retry-After`.
pub const DEFAULT_RATE_LIMIT_WAIT_S: i64 = 300;
/// A `Retry-After` is honoured up to this long.
pub const MAX_RETRY_AFTER_S: i64 = 3600;

/// The crawl pace of a site, as stored in its row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pace {
    /// 1 = normal pace; the time between two requests is multiplied by this.
    pub throttle_factor: i64,
    pub fault_streak: i64,
    pub clean_streak: i64,
    /// No requests before this time.
    pub backoff_until: Option<UnixSeconds>,
}

impl Pace {
    /// A response that shows the server is fine (anything but 429, 5xx, 408).
    pub fn on_clean(&mut self) {
        self.fault_streak = 0;
        if self.throttle_factor <= 1 {
            self.clean_streak = 0;
            return;
        }
        self.clean_streak += 1;
        if self.clean_streak >= CLEAN_BEFORE_SPEEDUP {
            self.throttle_factor = (self.throttle_factor / 2).max(1);
            self.clean_streak = 0;
        }
    }

    /// A server error, timeout or connection failure.
    pub fn on_fault(&mut self) {
        self.clean_streak = 0;
        self.fault_streak += 1;
        if self.fault_streak >= FAULTS_BEFORE_SLOWDOWN {
            self.slow_down();
            self.fault_streak = 0;
        }
    }

    /// A 429: slow down at once and stay away until `until`.
    pub fn on_rate_limited(&mut self, until: UnixSeconds) {
        self.clean_streak = 0;
        self.fault_streak = 0;
        self.slow_down();
        self.backoff_until = Some(self.backoff_until.map_or(until, |b| b.max(until)));
    }

    fn slow_down(&mut self) {
        self.throttle_factor = (self.throttle_factor * 2).clamp(1, MAX_THROTTLE_FACTOR);
    }
}

/// The time from the start of one request to a site to the start of the next:
/// a minute divided by the site's rate, stretched by the throttle factor.
pub fn request_gap(pages_per_minute: i64, throttle_factor: i64) -> Duration {
    let rate = u32::try_from(pages_per_minute.clamp(1, MAX_PAGES_PER_MINUTE)).unwrap_or(1);
    let factor = u32::try_from(throttle_factor.clamp(1, MAX_THROTTLE_FACTOR)).unwrap_or(1);
    (Duration::from_secs(60) / rate * factor).min(MAX_GAP)
}

/// The pages per minute a site gets at this rate and throttle factor.
pub fn effective_rate(pages_per_minute: i64, throttle_factor: i64) -> f64 {
    60.0 / request_gap(pages_per_minute, throttle_factor).as_secs_f64()
}

/// A random factor around 1 for the gap before one request.
pub fn jitter() -> f64 {
    1.0 - JITTER + fastrand::f64() * 2.0 * JITTER
}

/// How long to wait before retrying a page that has failed `attempt` times
/// before this failure. `None`: the retries are used up and the failure is final.
pub fn retry_delay_s(attempt: i64) -> Option<i64> {
    usize::try_from(attempt)
        .ok()
        .and_then(|index| RETRY_DELAYS_S.get(index))
        .copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pace() -> Pace {
        Pace {
            throttle_factor: 1,
            fault_streak: 0,
            clean_streak: 0,
            backoff_until: None,
        }
    }

    #[test]
    fn three_faults_in_a_row_halve_the_rate() {
        let mut p = pace();
        p.on_fault();
        p.on_fault();
        assert_eq!(p.throttle_factor, 1);
        p.on_fault();
        assert_eq!(p.throttle_factor, 2);
        assert_eq!(p.fault_streak, 0);
    }

    #[test]
    fn a_clean_response_resets_the_fault_streak() {
        let mut p = pace();
        p.on_fault();
        p.on_fault();
        p.on_clean();
        p.on_fault();
        p.on_fault();
        assert_eq!(p.throttle_factor, 1);
    }

    #[test]
    fn rate_limiting_slows_down_at_once_and_backs_off() {
        let mut p = pace();
        p.on_rate_limited(1000);
        assert_eq!(p.throttle_factor, 2);
        assert_eq!(p.backoff_until, Some(1000));
        // A shorter wait never shortens an existing backoff.
        p.on_rate_limited(500);
        assert_eq!(p.backoff_until, Some(1000));
        assert_eq!(p.throttle_factor, 4);
    }

    #[test]
    fn the_factor_is_capped() {
        let mut p = pace();
        for _ in 0..20 {
            p.on_rate_limited(0);
        }
        assert_eq!(p.throttle_factor, MAX_THROTTLE_FACTOR);
    }

    #[test]
    fn ten_clean_responses_halve_the_factor() {
        let mut p = Pace {
            throttle_factor: 4,
            ..pace()
        };
        for _ in 0..9 {
            p.on_clean();
        }
        assert_eq!(p.throttle_factor, 4);
        p.on_clean();
        assert_eq!(p.throttle_factor, 2);
        for _ in 0..10 {
            p.on_clean();
        }
        assert_eq!(p.throttle_factor, 1);
        p.on_clean();
        assert_eq!((p.throttle_factor, p.clean_streak), (1, 0));
    }

    #[test]
    fn a_fault_interrupts_the_recovery() {
        let mut p = Pace {
            throttle_factor: 2,
            ..pace()
        };
        for _ in 0..9 {
            p.on_clean();
        }
        p.on_fault();
        p.on_clean();
        assert_eq!(p.throttle_factor, 2);
        assert_eq!(p.clean_streak, 1);
    }

    #[test]
    fn the_gap_follows_the_rate_and_the_slow_down() {
        let s = Duration::from_secs;
        assert_eq!(request_gap(10, 1), s(6));
        assert_eq!(request_gap(10, 4), s(24));
        assert_eq!(request_gap(120, 1), Duration::from_millis(500));
        assert_eq!(request_gap(1, 16), MAX_GAP);
        // Values outside the allowed range don't panic.
        assert_eq!(request_gap(0, 0), s(60));
        assert_eq!(request_gap(i64::MAX, 1), Duration::from_millis(100));

        assert_eq!(effective_rate(10, 1), 10.0);
        assert_eq!(effective_rate(10, 2), 5.0);
    }

    #[test]
    fn the_jitter_stays_close_to_one() {
        for _ in 0..200 {
            assert!((0.8..=1.2).contains(&jitter()));
        }
    }

    #[test]
    fn retries_run_out() {
        assert_eq!(retry_delay_s(0), Some(300));
        assert_eq!(retry_delay_s(1), Some(1800));
        assert_eq!(retry_delay_s(2), Some(7200));
        assert_eq!(retry_delay_s(3), None);
        assert_eq!(retry_delay_s(-1), None);
    }
}
