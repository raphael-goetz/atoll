//! Compiled code of the last minutes. Compiling takes much longer than most
//! calls, but parts that nobody uses must not take up memory.

use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, Instant},
};

/// How long code stays after its last use.
const KEEP: Duration = Duration::from_secs(5 * 60);
/// Room for the code of all parts together. The newest stays in any case.
const BYTES: usize = 128 << 20;

pub(super) type Digest = [u8; 32];

struct Item<T> {
    code: Arc<T>,
    bytes: usize,
    used: Instant,
}

pub(super) struct Recent<T>(BTreeMap<Digest, Item<T>>);

impl<T> Default for Recent<T> {
    fn default() -> Self {
        Self(BTreeMap::new())
    }
}

impl<T> Recent<T> {
    pub(super) fn find(&mut self, digest: &Digest, now: Instant) -> Option<Arc<T>> {
        let item = self.0.get_mut(digest)?;
        item.used = now;
        Some(item.code.clone())
    }

    pub(super) fn keep(&mut self, digest: Digest, code: Arc<T>, bytes: usize, now: Instant) {
        let used = now;
        self.0.insert(digest, Item { code, bytes, used });
        while self.0.values().map(|item| item.bytes).sum::<usize>() > BYTES {
            let others = self.0.iter().filter(|(other, _)| **other != digest);
            let Some(oldest) = others.min_by_key(|(_, item)| item.used).map(|(id, _)| *id) else {
                return;
            };
            self.0.remove(&oldest);
        }
    }

    /// Drop what nobody has used for some minutes.
    pub(super) fn forget(&mut self, now: Instant) {
        self.0
            .retain(|_, item| now.saturating_duration_since(item.used) < KEEP);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_goes_some_minutes_after_its_last_use_or_to_make_room() {
        let start = Instant::now();
        let minute = |n: u64| start + Duration::from_secs(n * 60);
        let mut recent = Recent::default();
        let known = |recent: &Recent<u8>| recent.0.keys().map(|id| id[0]).collect::<Vec<_>>();
        recent.keep([1; 32], Arc::new(1), BYTES / 2, minute(0));
        recent.keep([2; 32], Arc::new(2), BYTES / 2, minute(1));
        // A use counts, the time since the compilation does not.
        assert_eq!(recent.find(&[1; 32], minute(4)).as_deref(), Some(&1));
        recent.forget(minute(6));
        assert_eq!(known(&recent), [1]);
        assert!(recent.find(&[2; 32], minute(6)).is_none());

        recent.keep([3; 32], Arc::new(3), BYTES / 2, minute(6));
        recent.keep([4; 32], Arc::new(4), 1, minute(7));
        assert_eq!(known(&recent), [3, 4]);
        recent.keep([5; 32], Arc::new(5), BYTES + 1, minute(8));
        assert_eq!(known(&recent), [5]);
        recent.forget(minute(13));
        assert!(known(&recent).is_empty());
    }
}
