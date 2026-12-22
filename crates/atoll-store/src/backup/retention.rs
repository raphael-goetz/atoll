//! Hourly, daily and weekly generation retention.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

/// How many generations to keep per period, plus a storage limit. The newest
/// generation in each of the latest `hourly` hours, `daily` days and `weekly`
/// ISO weeks survives; the newest generation overall always survives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Retention {
    /// Hours with one retained generation each.
    pub hourly: u32,
    /// Days with one retained generation each.
    pub daily: u32,
    /// Weeks with one retained generation each.
    pub weekly: u32,
    /// Maximum bytes the repository may hold. A backup that would exceed it
    /// fails and leaves every existing generation intact.
    pub max_bytes: Option<u64>,
}

impl Default for Retention {
    fn default() -> Self {
        Self {
            hourly: 24,
            daily: 7,
            weekly: 4,
            max_bytes: None,
        }
    }
}

/// Maps Unix seconds to a period number.
type Period = fn(u64) -> u64;

impl Retention {
    /// Select the generations to keep from `(id, created_at)` pairs, where
    /// `created_at` is in Unix seconds.
    pub fn keep<'a>(&self, generations: &[(&'a str, u64)]) -> BTreeSet<&'a str> {
        let mut sorted = generations.to_vec();
        // Newest first; ties broken by ID so the choice is deterministic.
        sorted.sort_by(|a, b| b.1.cmp(&a.1).then(b.0.cmp(a.0)));
        let mut keep = BTreeSet::new();
        if let Some((id, _)) = sorted.first() {
            keep.insert(*id);
        }
        // Weeks start on Monday; 1970-01-01 was a Thursday.
        let buckets: [(u32, Period); 3] = [
            (self.hourly, |t| t / 3600),
            (self.daily, |t| t / 86_400),
            (self.weekly, |t| (t / 86_400 + 3) / 7),
        ];
        for (count, period) in buckets {
            let mut seen = BTreeSet::new();
            for (id, created) in &sorted {
                if seen.len() as u32 >= count {
                    break;
                }
                if seen.insert(period(*created)) {
                    keep.insert(*id);
                }
            }
        }
        keep
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rollover_keeps_one_generation_per_period() {
        // Every 30 minutes for 15 days.
        let ids: Vec<String> = (0..15 * 48).map(|i| format!("g{i:04}")).collect();
        let generations: Vec<(&str, u64)> = ids
            .iter()
            .enumerate()
            .map(|(i, id)| (id.as_str(), 1_700_000_000 + i as u64 * 1800))
            .collect();
        let policy = Retention {
            hourly: 3,
            daily: 2,
            weekly: 2,
            max_bytes: None,
        };
        let keep = policy.keep(&generations);
        let last = generations.len() - 1;
        // Newest, then the newest of the two previous hours, the previous day
        // and the previous week.
        assert!(keep.contains(generations[last].0));
        assert!(keep.contains(generations[last - 2].0));
        assert!(keep.contains(generations[last - 4].0));
        assert!(keep.len() <= 3 + 2 + 2);
        assert!(keep.len() >= 4);
        let none = Retention {
            hourly: 0,
            daily: 0,
            weekly: 0,
            max_bytes: None,
        };
        assert_eq!(none.keep(&generations).len(), 1);
    }
}
