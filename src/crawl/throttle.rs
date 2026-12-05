//! Pacing: how fast a site is crawled, how it slows down on faults, when a
//! failed page is tried again. All of that is per site. On top there is one
//! generous ceiling on the requests to one IP address.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::time::Instant;

use crate::time::UnixSeconds;

/// The pause between two requests to a site never grows beyond this.
pub const MAX_INTERVAL_S: i64 = 600;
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
    /// 1 = normal pace; the interval is multiplied by this.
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

/// Picks the pause before the next request to a site: a random value between
/// the site's bounds, stretched by the throttle factor.
pub fn next_interval_s(interval_min_s: i64, interval_max_s: i64, throttle_factor: i64) -> i64 {
    let min = interval_min_s.max(0);
    let max = interval_max_s.max(min);
    let base = if max > min {
        fastrand::i64(min..=max)
    } else {
        min
    };
    (base * throttle_factor.max(1)).min(MAX_INTERVAL_S)
}

/// How long to wait before retrying a page that has failed `attempt` times
/// before this failure. `None`: the retries are used up and the failure is final.
pub fn retry_delay_s(attempt: i64) -> Option<i64> {
    usize::try_from(attempt)
        .ok()
        .and_then(|index| RETRY_DELAYS_S.get(index))
        .copied()
}

/// How many seconds' worth of requests may go to an address in one go before
/// the ceiling spaces them out.
const IP_BURST_S: u32 = 10;

/// A generous ceiling on the requests to one IP address, across all sites.
///
/// Pacing is per site. But many sites share a hoster's server, and a hoster's
/// protection counts requests from our one address to theirs. The ceiling
/// bounds that sum for the case that many sites of one server are crawled at
/// the same time. Requests over it wait their turn; none is dropped.
#[derive(Debug)]
pub struct IpCeiling {
    /// The time between two requests at exactly the allowed rate.
    gap: Duration,
    /// How far requests may run ahead of that even rate.
    burst: Duration,
    /// Address -> when its next request would be due at the even rate.
    next: Mutex<HashMap<IpAddr, Instant>>,
    held_back: AtomicU64,
}

impl IpCeiling {
    /// `None` for 0 requests per minute: no ceiling.
    pub fn new(per_minute: u32) -> Option<Self> {
        if per_minute == 0 {
            return None;
        }
        let gap = Duration::from_secs(60) / per_minute;
        Some(Self {
            gap,
            burst: Duration::from_secs(u64::from(IP_BURST_S)),
            next: Mutex::new(HashMap::new()),
            held_back: AtomicU64::new(0),
        })
    }

    /// Waits until a request to `ip` fits under the ceiling.
    pub async fn wait(&self, ip: IpAddr) {
        let now = Instant::now();
        let at = self.reserve(ip, now);
        if at > now {
            self.held_back.fetch_add(1, Ordering::Relaxed);
            tokio::time::sleep_until(at).await;
        }
    }

    /// The number of requests that had to wait since the last call.
    pub fn take_held_back(&self) -> u64 {
        self.held_back.swap(0, Ordering::Relaxed)
    }

    /// Books the next request to `ip` and says when it may go out. An address
    /// that was quiet may send a burst; after that its requests are `gap` apart.
    fn reserve(&self, ip: IpAddr, now: Instant) -> Instant {
        let mut next = self
            .next
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // Forget addresses that are back to quiet, so the map stays small.
        next.retain(|_, due| *due > now);

        let due = next.get(&ip).copied().map_or(now, |due| due.max(now));
        next.insert(ip, due + self.gap);
        due.checked_sub(self.burst).map_or(now, |at| at.max(now))
    }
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
    fn three_faults_in_a_row_double_the_interval() {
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
    fn interval_stays_within_bounds_and_scales() {
        for _ in 0..200 {
            let normal = next_interval_s(30, 60, 1);
            assert!((30..=60).contains(&normal));
            let slowed = next_interval_s(30, 60, 4);
            assert!((120..=240).contains(&slowed));
        }
        assert_eq!(next_interval_s(30, 30, 1), 30);
        assert_eq!(next_interval_s(0, 0, 8), 0);
        assert_eq!(next_interval_s(300, 300, 16), MAX_INTERVAL_S);
        // Bounds in the wrong order don't panic.
        assert_eq!(next_interval_s(60, 30, 1), 60);
    }

    #[test]
    fn retries_run_out() {
        assert_eq!(retry_delay_s(0), Some(300));
        assert_eq!(retry_delay_s(1), Some(1800));
        assert_eq!(retry_delay_s(2), Some(7200));
        assert_eq!(retry_delay_s(3), None);
        assert_eq!(retry_delay_s(-1), None);
    }

    #[test]
    fn no_ceiling_for_zero() {
        assert!(IpCeiling::new(0).is_none());
        assert!(IpCeiling::new(120).is_some());
    }

    #[test]
    fn the_ceiling_lets_a_burst_through_and_then_spaces_requests() {
        // 60 per minute: one per second, and ten seconds' worth in one go.
        let ceiling = IpCeiling::new(60).unwrap();
        let ip: IpAddr = "192.0.2.1".parse().unwrap();
        let other: IpAddr = "192.0.2.2".parse().unwrap();
        let now = Instant::now();
        let s = Duration::from_secs;

        // The burst, plus the one request that is due anyway.
        for _ in 0..=10 {
            assert_eq!(ceiling.reserve(ip, now), now);
        }
        // From here on they are a second apart.
        assert_eq!(ceiling.reserve(ip, now), now + s(1));
        assert_eq!(ceiling.reserve(ip, now), now + s(2));

        // Another address is not held back.
        assert_eq!(ceiling.reserve(other, now), now);

        // Over a minute it comes to the rate plus the burst, not more.
        let ceiling = IpCeiling::new(60).unwrap();
        let within_a_minute = (0..500)
            .filter(|_| ceiling.reserve(ip, now) < now + s(60))
            .count();
        assert_eq!(within_a_minute, 60 + 10);
    }

    #[test]
    fn a_quiet_address_gets_its_burst_back() {
        let ceiling = IpCeiling::new(60).unwrap();
        let ip: IpAddr = "192.0.2.1".parse().unwrap();
        let now = Instant::now();
        for _ in 0..30 {
            ceiling.reserve(ip, now);
        }
        assert!(ceiling.reserve(ip, now) > now);

        // At a steady pace below the ceiling nothing ever waits.
        let later = now + Duration::from_secs(120);
        for i in 0..100 {
            let at = later + Duration::from_secs(2 * i);
            assert_eq!(ceiling.reserve(ip, at), at);
        }
    }

    #[tokio::test]
    async fn waiting_under_the_ceiling_is_counted() {
        let ceiling = IpCeiling::new(6000).unwrap(); // 10 ms apart, burst of 1000
        let ip: IpAddr = "192.0.2.1".parse().unwrap();
        for _ in 0..1000 {
            ceiling.wait(ip).await;
        }
        assert_eq!(ceiling.take_held_back(), 0);
        ceiling.wait(ip).await;
        ceiling.wait(ip).await;
        ceiling.wait(ip).await;
        assert!(ceiling.take_held_back() >= 1);
        assert_eq!(ceiling.take_held_back(), 0, "counting starts over");
    }
}
