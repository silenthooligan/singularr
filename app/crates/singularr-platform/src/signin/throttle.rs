//! Repeated wrong attempts slow the next ones: per client and per account, a wait that doubles
//! after a number of free failures, up to a bound. Nothing locks: every wait ends. An attempt
//! made before its time is refused without being checked or counted. An attempt let in is
//! counted as a failure at once, under the lock that let it in ([`Throttle::admit`]): attempts
//! sent at once cannot all pass before the first is counted, and one whose request is dropped
//! while its hash runs stays counted. A success takes it back and clears the counts, and so does
//! a day without a failure. Held in memory: a restart clears it, and a stranger cannot restart
//! the server.
//!
//! The time is always given (`now`), so the tests move it instead of sleeping.

use chrono::{DateTime, Duration, Utc};
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;

/// How failures slow the next attempt of one count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rule {
    /// Failures with no wait after them.
    pub free: u32,
    /// The longest wait.
    pub most: Duration,
}

/// A client: 5 free failures, then 1 s doubling to 15 minutes.
pub const CLIENT: Rule = Rule {
    free: 5,
    most: Duration::minutes(15),
};

/// The account: 10 free failures, then 1 s doubling to 1 minute. Short, so that strangers
/// spread over many addresses slow the owner by a minute at most, and a known device is not
/// held by it at all.
pub const ACCOUNT: Rule = Rule {
    free: 10,
    most: Duration::minutes(1),
};

/// A count is forgotten a day after its last failure.
const FORGET: Duration = Duration::hours(24);

/// More counts than this and the oldest clients' addresses go, down to [`KEEP_COUNTS`]: a flood
/// of addresses cannot grow the memory. Only addresses go: the account is one count and the
/// known devices are as many as the owner's browsers, so new addresses cannot age either out
/// and buy the account's free attempts again.
const MOST_COUNTS: usize = 10_000;

/// What a flood is cut back to, so the counts are sorted once per thousand new addresses, not
/// once per address.
const KEEP_COUNTS: usize = MOST_COUNTS - MOST_COUNTS / 10;

/// Who an attempt is counted against.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Who {
    /// A client by its address: an IPv4 address, or an IPv6 /64.
    Address(IpAddr),
    /// A client by the known device it presented (its token's digest).
    Device(String),
    /// The owner's account.
    Account,
}

impl Who {
    /// A client's address as it is counted: IPv6 by its /64, so a client cannot step through
    /// the addresses its network hands it.
    pub fn address(ip: IpAddr) -> Who {
        match ip.to_canonical() {
            IpAddr::V6(v6) => {
                let s = v6.segments();
                Who::Address(IpAddr::V6(std::net::Ipv6Addr::new(
                    s[0], s[1], s[2], s[3], 0, 0, 0, 0,
                )))
            }
            v4 => Who::Address(v4),
        }
    }

    fn rule(&self) -> Rule {
        match self {
            Who::Account => ACCOUNT,
            _ => CLIENT,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Count {
    failures: u32,
    last: DateTime<Utc>,
}

/// The wait after `failures` failures under `rule`.
pub fn wait_after(rule: Rule, failures: u32) -> Duration {
    if failures < rule.free {
        return Duration::zero();
    }
    let doublings = (failures - rule.free).min(20);
    Duration::seconds(1i64 << doublings).min(rule.most)
}

#[derive(Default)]
pub struct Throttle {
    counts: Mutex<HashMap<Who, Count>>,
}

impl Throttle {
    fn counts(&self) -> std::sync::MutexGuard<'_, HashMap<Who, Count>> {
        self.counts.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `None` when every count allows an attempt now; else the longest time left to wait.
    fn wait_in(counts: &HashMap<Who, Count>, who: &[Who], now: DateTime<Utc>) -> Option<Duration> {
        who.iter()
            .filter_map(|w| {
                let c = counts.get(w)?;
                if now - c.last >= FORGET {
                    return None;
                }
                let left = c.last + wait_after(w.rule(), c.failures) - now;
                (left > Duration::zero()).then_some(left)
            })
            .max()
    }

    /// `None` when every count allows an attempt now; else the longest time left to wait.
    pub fn wait(&self, who: &[Who], now: DateTime<Utc>) -> Option<Duration> {
        Self::wait_in(&self.counts(), who, now)
    }

    /// Let an attempt in now and count it as a failure of each at once, or say how long to wait
    /// (`Err`, nothing counted). [`Throttle::succeeded`] takes it back.
    pub fn admit(&self, who: &[Who], now: DateTime<Utc>) -> Result<(), Duration> {
        let mut counts = self.counts();
        if let Some(wait) = Self::wait_in(&counts, who, now) {
            return Err(wait);
        }
        for w in who {
            let count = counts.entry(w.clone()).or_insert(Count {
                failures: 0,
                last: now,
            });
            if now - count.last >= FORGET {
                count.failures = 0;
            }
            count.failures = count.failures.saturating_add(1);
            count.last = now;
        }
        if counts.len() > MOST_COUNTS {
            counts.retain(|_, c| now - c.last < FORGET);
        }
        if counts.len() > MOST_COUNTS {
            let mut by_age: Vec<(Who, DateTime<Utc>)> = counts
                .iter()
                .filter(|(w, _)| matches!(w, Who::Address(_)))
                .map(|(w, c)| (w.clone(), c.last))
                .collect();
            by_age.sort_by_key(|(_, last)| *last);
            let over = counts.len().saturating_sub(KEEP_COUNTS);
            for (w, _) in by_age.into_iter().take(over) {
                counts.remove(&w);
            }
        }
        Ok(())
    }

    /// A success: the attempt is taken back and the counts start again.
    pub fn succeeded(&self, who: &[Who]) {
        let mut counts = self.counts();
        for w in who {
            counts.remove(w);
        }
    }

    /// The failures counted against `who` now.
    #[cfg(any(test, feature = "testkit"))]
    pub fn failures(&self, who: &Who) -> u32 {
        self.counts().get(who).map_or(0, |c| c.failures)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wait_doubles_after_the_free_failures_up_to_its_bound() {
        assert_eq!(wait_after(CLIENT, 4), Duration::zero());
        assert_eq!(wait_after(CLIENT, 5), Duration::seconds(1));
        assert_eq!(wait_after(CLIENT, 6), Duration::seconds(2));
        assert_eq!(wait_after(CLIENT, 14), Duration::seconds(512));
        assert_eq!(wait_after(CLIENT, 15), Duration::minutes(15));
        assert_eq!(wait_after(CLIENT, u32::MAX), Duration::minutes(15));
        assert_eq!(wait_after(ACCOUNT, 9), Duration::zero());
        assert_eq!(wait_after(ACCOUNT, 15), Duration::seconds(32));
        assert_eq!(wait_after(ACCOUNT, 100_000), Duration::minutes(1));
    }

    #[test]
    fn an_ipv6_client_is_counted_by_its_64() {
        let a = Who::address("2001:db8:1:2:aaaa::1".parse().unwrap());
        let b = Who::address("2001:db8:1:2:bbbb::9".parse().unwrap());
        let c = Who::address("2001:db8:1:3::1".parse().unwrap());
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(
            Who::address("::ffff:192.0.2.7".parse().unwrap()),
            Who::address("192.0.2.7".parse().unwrap())
        );
    }

    #[test]
    fn a_count_forgets_after_a_day_and_clears_on_a_success() {
        let t = Throttle::default();
        let me = [Who::address("192.0.2.7".parse().unwrap())];
        let start = DateTime::parse_from_rfc3339("2026-12-14T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        for _ in 0..5 {
            assert_eq!(t.admit(&me, start), Ok(()));
        }
        assert_eq!(t.admit(&me, start), Err(Duration::seconds(1)));
        assert_eq!(t.admit(&me, start + Duration::seconds(1)), Ok(()));
        assert_eq!(
            t.wait(&me, start + Duration::seconds(1)),
            Some(Duration::seconds(2))
        );
        assert_eq!(t.wait(&me, start + Duration::seconds(3)), None);
        // A day after the last failure the count starts again.
        let day = start + Duration::seconds(1) + FORGET;
        assert_eq!(t.wait(&me, day), None);
        assert_eq!(t.admit(&me, day), Ok(()));
        assert_eq!(t.failures(&me[0]), 1);
        for _ in 0..4 {
            assert_eq!(t.admit(&me, day), Ok(()));
        }
        assert!(t.wait(&me, day).is_some());
        t.succeeded(&me);
        assert_eq!(t.wait(&me, day), None);
        assert_eq!(t.failures(&me[0]), 0);
    }

    /// An attempt is counted when it is let in: of attempts at once, those past the free ones
    /// wait, whatever became of the ones let in.
    #[test]
    fn an_attempt_is_counted_when_it_is_let_in() {
        let t = Throttle::default();
        let account = [Who::Account];
        let now = DateTime::parse_from_rfc3339("2026-12-14T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let let_in = (0..20).filter(|_| t.admit(&account, now).is_ok()).count();
        assert_eq!(let_in, ACCOUNT.free as usize);
        assert_eq!(t.failures(&Who::Account), ACCOUNT.free);
        // At its limit: once the wait has passed, one is let in and the next waits again.
        let later = now + Duration::seconds(1);
        assert_eq!(t.admit(&account, later), Ok(()));
        assert_eq!(t.admit(&account, later), Err(Duration::seconds(2)));
    }

    /// A flood of addresses past the cap drops the oldest addresses only: the account's count
    /// and a known device's stay, so new addresses cannot buy the account's free attempts again.
    #[test]
    fn a_flood_of_addresses_ages_out_no_account_or_device_count() {
        let t = Throttle::default();
        let now = DateTime::parse_from_rfc3339("2026-12-14T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let first = Who::address("192.0.2.7".parse().unwrap());
        let device = Who::Device("a known device".to_string());
        assert_eq!(t.admit(&[first.clone(), Who::Account], now), Ok(()));
        assert_eq!(t.admit(std::slice::from_ref(&device), now), Ok(()));
        let later = now + Duration::seconds(1);
        for i in 0..=MOST_COUNTS as u32 {
            let ip = IpAddr::from(std::net::Ipv4Addr::from(0x0a00_0000 + i));
            assert_eq!(t.admit(&[Who::address(ip)], later), Ok(()));
        }
        assert!(t.counts().len() <= MOST_COUNTS);
        assert_eq!(t.failures(&Who::Account), 1);
        assert_eq!(t.failures(&device), 1);
        assert_eq!(t.failures(&first), 0, "the oldest address went");
    }
}
