//! Pure selection rule. The cache owner must determine eligibility while
//! holding its registry lock, and retain that lock through removal.
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
pub(super) struct Policy {
    pub max_open: Option<usize>,
    pub idle_for: Option<Duration>,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            max_open: Some(3),
            idle_for: Some(Duration::from_secs(30 * 60)),
        }
    }
}

impl Policy {
    pub(super) fn configured() -> Self {
        let defaults = Self::default();
        fn setting(name: &str, fallback: Option<u64>) -> Option<u64> {
            match std::env::var(name) {
                Ok(raw) => match raw.trim().parse::<u64>() {
                    Ok(0) => None,
                    Ok(value) => Some(value),
                    Err(_) => {
                        log::warn!("Invalid {name}; using default");
                        fallback
                    }
                },
                Err(_) => fallback,
            }
        }
        Self {
            max_open: setting("MYCL_RDF_MAX_OPEN", defaults.max_open.map(|v| v as u64))
                .map(|v| usize::try_from(v).unwrap_or(usize::MAX)),
            idle_for: setting(
                "MYCL_RDF_IDLE_SECONDS",
                defaults.idle_for.map(|v| v.as_secs()),
            )
            .map(Duration::from_secs),
        }
    }

    pub(super) fn victims<K: Ord>(
        self,
        now: Instant,
        entries: impl IntoIterator<Item = (K, Instant, bool)>,
    ) -> Vec<K> {
        let mut count = 0usize;
        let mut eligible = Vec::new();
        for (key, touched, safe_to_close) in entries {
            count += 1;
            if safe_to_close {
                eligible.push((touched, key));
            }
        }
        eligible.sort_unstable();
        let mut victims = Vec::new();
        for (touched, key) in eligible {
            let expired = self
                .idle_for
                .is_some_and(|ttl| now.saturating_duration_since(touched) >= ttl);
            if !expired && !self.max_open.is_some_and(|cap| count > cap) {
                break;
            }
            victims.push(key);
            count -= 1;
        }
        victims
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protects_busy_and_visible_even_over_cap() {
        let n = Instant::now();
        let p = Policy {
            max_open: Some(1),
            idle_for: Some(Duration::ZERO),
        };
        assert_eq!(
            p.victims(n, [(1, n, false), (2, n, false), (3, n, true)]),
            [3]
        );
    }

    #[test]
    fn trims_by_last_touch_not_open_order() {
        let n = Instant::now();
        let old = n - Duration::from_secs(10);
        let p = Policy {
            max_open: Some(2),
            idle_for: None,
        };
        assert_eq!(
            p.victims(n, [(1, n, true), (2, old, true), (3, n, false)]),
            [2]
        );
    }

    #[test]
    fn timeout_works_under_cap_and_each_limit_can_be_disabled() {
        let n = Instant::now();
        let rows = [(1, n - Duration::from_secs(1800), true), (2, n, true)];
        assert_eq!(Policy::default().victims(n, rows), [1]);
        assert_eq!(
            Policy {
                max_open: None,
                ..Policy::default()
            }
            .victims(n, rows),
            [1]
        );
        assert!(Policy {
            max_open: None,
            idle_for: None
        }
        .victims(n, rows)
        .is_empty());
    }
}
