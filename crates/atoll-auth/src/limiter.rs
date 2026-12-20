//! Two independent token buckets per login. A handle gets five attempts and
//! a source gets twenty. Each bucket refills continuously over one minute.

use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

use atoll_types::{ApiError, ErrorCode};

const WINDOW: Duration = Duration::from_secs(60);
const MAX_KEYS: usize = 4096;

#[derive(Default)]
pub(crate) struct Limiter {
    buckets: Mutex<Buckets>,
}

// Each value is the instant the bucket will next be full. Fixed-size keys keep
// memory bounded even if a caller supplies long or constantly changing names.
type Quotas = HashMap<blake3::Hash, Instant>;

#[derive(Default)]
struct Buckets {
    sources: Quotas,
    handles: Quotas,
    last_cleanup: Option<Instant>,
}

impl Limiter {
    /// Use the canonical handle and a trusted, transport-provided source.
    pub(crate) fn check(&self, normalized_handle: &str, source: &str) -> Result<(), ApiError> {
        self.check_at(normalized_handle, source, Instant::now())
    }

    fn check_at(&self, handle: &str, source: &str, now: Instant) -> Result<(), ApiError> {
        let source = blake3::hash(source.as_bytes());
        let handle = blake3::hash(handle.as_bytes());
        let mut buckets = self
            .buckets
            .lock()
            .map_err(|_| ApiError::new(ErrorCode::Unavailable, "Login service unavailable"))?;
        if buckets
            .last_cleanup
            .is_none_or(|last| now.duration_since(last) >= WINDOW)
        {
            buckets.sources.retain(|_, full| *full > now);
            buckets.handles.retain(|_, full| *full > now);
            buckets.last_cleanup = Some(now);
        }
        // A throttled source cannot exhaust the quotas of additional handles.
        charge(&mut buckets.sources, source, now, WINDOW / 20)?;
        charge(&mut buckets.handles, handle, now, WINDOW / 5)
    }
}

fn charge(
    quotas: &mut Quotas,
    key: blake3::Hash,
    now: Instant,
    cost: Duration,
) -> Result<(), ApiError> {
    let limited = || {
        let mut error = ApiError::new(ErrorCode::RateLimited, "Too many login attempts");
        error.retryable = true;
        error
    };
    // Fail closed on new keys at capacity. Eviction would let a flood of
    // distinct names reset an already exhausted quota.
    if quotas.len() >= MAX_KEYS && !quotas.contains_key(&key) {
        return Err(limited());
    }
    let full = quotas.entry(key).or_insert(now);
    let next = now.max(*full) + cost;
    if next > now + WINDOW {
        return Err(limited());
    }
    *full = next;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotating_sources_cannot_bypass_a_handle_limit() {
        let limiter = Limiter::default();
        let now = Instant::now();
        for n in 0..5 {
            limiter.check_at("staff", &n.to_string(), now).unwrap();
        }
        let retry = now + WINDOW / 5;
        let denied = limiter.check_at("staff", "new", retry - Duration::from_millis(1));
        assert_eq!(denied.unwrap_err().code, ErrorCode::RateLimited);
        limiter.check_at("staff", "new", retry).unwrap();
        assert!(limiter.check_at("staff", "new", retry).is_err());
    }

    #[test]
    fn rotating_handles_cannot_bypass_a_source_limit() {
        let limiter = Limiter::default();
        let now = Instant::now();
        for n in 0..20 {
            limiter.check_at(&n.to_string(), "source", now).unwrap();
        }
        let denied = limiter.check_at("new", "source", now);
        assert_eq!(denied.unwrap_err().code, ErrorCode::RateLimited);
        limiter.check_at("new", "other", now).unwrap();
        limiter
            .check_at("new", "source", now + WINDOW / 20)
            .unwrap();
    }

    #[test]
    fn overflow_cannot_evict_active_buckets_and_idle_entries_expire() {
        let limiter = Limiter::default();
        let now = Instant::now();
        for n in 0..MAX_KEYS {
            let key = n.to_string();
            limiter.check_at(&key, &key, now).unwrap();
        }
        assert!(limiter.check_at("new", "new", now).is_err());
        limiter.check_at("0", "0", now).unwrap();
        limiter.check_at("new", "new", now + WINDOW).unwrap();
        assert_eq!(limiter.buckets.lock().unwrap().handles.len(), 1);
    }
}
