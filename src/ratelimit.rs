//! Failed-connection rate limiter for the host and desk listeners.
//!
//! A peer that fails the handshake (for example with a wrong pairing code) too many times
//! within a short window is locked out for a while. Pure logic with explicit `Instant` values
//! so it can be unit tested without sleeping.

use std::collections::HashMap;
use std::net::IpAddr;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
struct Entry {
    failures: Vec<Instant>,
    locked_until: Option<Instant>,
}

/// Tracks failed handshakes per peer IP address.
#[derive(Clone, Debug)]
pub struct RateLimiter {
    max_failures: u32,
    window: Duration,
    lockout: Duration,
    entries: HashMap<IpAddr, Entry>,
}

impl RateLimiter {
    /// Lock a peer out for `lockout` after `max_failures` failures inside `window`.
    pub fn new(max_failures: u32, window: Duration, lockout: Duration) -> Self {
        RateLimiter {
            max_failures: max_failures.max(1),
            window,
            lockout,
            entries: HashMap::new(),
        }
    }

    /// `Ok(())` when `peer` may try now; `Err(retry_after)` while it is locked out.
    pub fn check(&mut self, peer: IpAddr, now: Instant) -> Result<(), Duration> {
        // Drop the peer's own expired entry without scanning all tracked peers on every check.
        let window = self.window;
        let expired = self.entries.get(&peer).is_some_and(|entry| {
            entry.locked_until.is_none_or(|until| until <= now)
                && !entry
                    .failures
                    .iter()
                    .any(|t| now.saturating_duration_since(*t) < window)
        });
        if expired {
            self.entries.remove(&peer);
            return Ok(());
        }
        let Some(entry) = self.entries.get(&peer) else {
            return Ok(());
        };
        match entry.locked_until {
            Some(until) if until > now => Err(until.saturating_duration_since(now)),
            _ => Ok(()),
        }
    }

    /// Records a failed handshake. The peer is locked out once it reaches the threshold.
    pub fn record_failure(&mut self, peer: IpAddr, now: Instant) {
        let window = self.window;
        let max_failures = self.max_failures;
        let lockout = self.lockout;
        let entry = self.entries.entry(peer).or_insert_with(|| Entry {
            failures: Vec::new(),
            locked_until: None,
        });
        if let Some(until) = entry.locked_until {
            if until > now {
                // Already locked out; keep the existing deadline.
                return;
            }
            entry.locked_until = None;
            entry.failures.clear();
        }
        entry
            .failures
            .retain(|t| now.saturating_duration_since(*t) < window);
        entry.failures.push(now);
        if entry.failures.len() >= max_failures as usize {
            entry.failures.clear();
            entry.locked_until = Some(now + lockout);
        }
    }

    /// A successful handshake clears the peer's failure history.
    pub fn record_success(&mut self, peer: IpAddr) {
        self.entries.remove(&peer);
    }

    /// Drops stale entries (no recent failures and no active lockout).
    pub fn prune(&mut self, now: Instant) {
        let window = self.window;
        self.entries.retain(|_, entry| {
            if let Some(until) = entry.locked_until
                && until > now
            {
                return true;
            }
            entry
                .failures
                .iter()
                .any(|t| now.saturating_duration_since(*t) < window)
        });
    }

    /// True when no peer is tracked.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    fn ip(last: u8) -> IpAddr {
        IpAddr::V4(Ipv4Addr::new(192, 0, 2, last))
    }

    #[test]
    fn locks_out_after_threshold_and_unlocks_after_lockout() {
        let mut limiter = RateLimiter::new(3, Duration::from_secs(60), Duration::from_secs(120));
        let t0 = Instant::now();
        let peer = ip(1);
        for n in 0..2 {
            assert_eq!(limiter.check(peer, t0), Ok(()));
            limiter.record_failure(peer, t0);
            assert_eq!(limiter.check(peer, t0), Ok(()), "below threshold at {n}");
        }
        limiter.record_failure(peer, t0);
        let retry = limiter.check(peer, t0).expect_err("threshold reached");
        assert_eq!(retry, Duration::from_secs(120));
        // Still locked later inside the lockout.
        assert!(limiter.check(peer, t0 + Duration::from_secs(119)).is_err());
        // Lockout expires.
        assert_eq!(limiter.check(peer, t0 + Duration::from_secs(120)), Ok(()));
        assert!(limiter.is_empty(), "expired entry is pruned by check");
    }

    #[test]
    fn old_failures_outside_the_window_do_not_count() {
        let mut limiter = RateLimiter::new(3, Duration::from_secs(60), Duration::from_secs(120));
        let t0 = Instant::now();
        let peer = ip(2);
        limiter.record_failure(peer, t0);
        limiter.record_failure(peer, t0 + Duration::from_secs(30));
        // First failure is now 61s old when the third arrives, so only two count.
        let t3 = t0 + Duration::from_secs(61);
        limiter.record_failure(peer, t3);
        assert_eq!(limiter.check(peer, t3), Ok(()));
        // A fourth failure shortly after reaches the threshold.
        limiter.record_failure(peer, t3 + Duration::from_secs(1));
        assert!(limiter.check(peer, t3 + Duration::from_secs(1)).is_err());
    }

    #[test]
    fn success_clears_failures() {
        let mut limiter = RateLimiter::new(2, Duration::from_secs(60), Duration::from_secs(120));
        let t0 = Instant::now();
        let peer = ip(3);
        limiter.record_failure(peer, t0);
        limiter.record_success(peer);
        limiter.record_failure(peer, t0);
        assert_eq!(limiter.check(peer, t0), Ok(()));
    }

    #[test]
    fn other_peers_are_not_affected() {
        let mut limiter = RateLimiter::new(1, Duration::from_secs(60), Duration::from_secs(120));
        let t0 = Instant::now();
        limiter.record_failure(ip(4), t0);
        assert!(limiter.check(ip(4), t0).is_err());
        assert_eq!(limiter.check(ip(5), t0), Ok(()));
    }

    #[test]
    fn failure_while_locked_does_not_extend_lockout() {
        let mut limiter = RateLimiter::new(1, Duration::from_secs(60), Duration::from_secs(120));
        let t0 = Instant::now();
        let peer = ip(6);
        limiter.record_failure(peer, t0);
        limiter.record_failure(peer, t0 + Duration::from_secs(100));
        assert_eq!(
            limiter.check(peer, t0 + Duration::from_secs(100)),
            Err(Duration::from_secs(20))
        );
    }
}
