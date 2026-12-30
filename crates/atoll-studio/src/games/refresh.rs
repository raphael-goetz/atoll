//! Refreshing any number of game cards, their player counts and their rounds
//! leaves one notice above the page. Unmounted sections retire their notices.
use std::collections::BTreeMap;

use atoll_types::{ApiError, ErrorCode, Timestamp};
use dioxus::prelude::*;

use crate::{
    live::{self, Kept},
    workspace::Session,
};

type Source = (usize, &'static str);

/// Join missed updates from the shared session reader into the game's one
/// retry notice. Only failed reads listen for a retry.
pub(super) fn use_display<T: Clone + 'static, F: Future<Output = Result<T, ApiError>> + 'static>(
    name: &'static str,
    query: impl Fn() -> live::memory::Query + 'static,
    load: impl FnMut() -> F + 'static,
) -> live::reads::Read<T> {
    let Failures { mut since, retry } = use_context::<Failures>();
    let source = (dioxus::core::current_scope_id().0, name);
    let (mut read, delay) = live::reads::use_display(query, load);
    let mut seen = use_signal(|| *retry.peek());
    use_effect(move || {
        if let Some(at) = delay() {
            if since.peek().get(&source) != Some(&at) {
                since.write().insert(source, at);
            } else if retry() != *seen.peek() {
                read.restart();
            }
            seen.set(retry());
        } else if since.peek().contains_key(&source) {
            since.write().remove(&source);
        }
    });
    use_drop(move || {
        if let Ok(mut failed) = since.try_write() {
            failed.remove(&source);
        }
    });
    (read, delay)
}

#[derive(Clone, Copy)]
struct Failures {
    since: Signal<BTreeMap<Source, Timestamp>>,
    retry: Signal<u64>,
}

pub(super) fn use_notices() {
    use_context_provider(|| Failures {
        since: Signal::new(BTreeMap::new()),
        retry: Signal::new(0),
    });
}

#[component]
pub(super) fn RefreshNotice() -> Element {
    let Failures { since, mut retry } = use_context::<Failures>();
    let oldest = since.read().values().min().copied();
    rsx! {
        if let Some(at)=oldest {
            live::RefreshNotice { last_success:at,on_retry:move |_| retry+=1 }
        }
    }
}

// A different query, such as private instead of public rounds, must never
// inherit the preceding answer if its first read fails.
struct Last<T> {
    key: String,
    answer: Kept<T>,
}

impl<T: Clone> Last<T> {
    fn update(&mut self, key: &str, result: Result<T, ApiError>) -> Result<T, ApiError> {
        if self.key != key {
            self.key = key.to_owned();
            self.answer = Kept::default();
        }
        self.answer.update(result.clone());
        match (&self.answer.value, result) {
            (Some(last), Err(_)) => Ok(last.clone()),
            (_, other) => other,
        }
    }
}

/// One slot per data source. The key distinguishes queries of a mounted
/// component, while the parent already keys the game and network.
pub(super) fn use_last<T: Clone + 'static>(
    name: &'static str,
) -> impl FnMut(&str, Result<T, ApiError>) -> Result<T, ApiError> + Copy {
    let session = use_context::<Session>();
    let Failures { mut since, retry } = use_context::<Failures>();
    let source = (dioxus::core::current_scope_id().0, name);
    let mut last = use_signal(|| Last {
        key: String::new(),
        answer: Kept::default(),
    });
    use_drop(move || {
        if let Ok(mut failed) = since.try_write() {
            failed.remove(&source);
        }
    });
    move |key, result| {
        if result
            .as_ref()
            .is_err_and(|e| e.code == ErrorCode::Unauthorized)
        {
            session.expired.call(());
        }
        let mut last = last.write();
        let data = last.update(key, result);
        if let Some(at) = last.answer.stale_since() {
            // Only reads with a missed update subscribe to the retry button.
            retry();
            if since.peek().get(&source) != Some(&at) {
                since.write().insert(source, at);
            }
        } else if since.peek().contains_key(&source) {
            since.write().remove(&source);
        }
        data
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn temporary_failures_keep_a_read_but_permissions_and_query_changes_clear_it() {
        let mut last = Last {
            key: String::new(),
            answer: Kept::default(),
        };
        let failure = |code| Err(ApiError::new(code, "Refresh failed"));
        assert!(
            last.update("live", failure(ErrorCode::Unavailable))
                .is_err()
        );
        assert_eq!(last.update("live", Ok(5)), Ok(5));
        let at = last.answer.last_success;
        assert_eq!(last.update("live", failure(ErrorCode::RateLimited)), Ok(5));
        assert_eq!(last.answer.stale_since(), at);
        assert_eq!(last.update("live", failure(ErrorCode::Unavailable)), Ok(5));
        assert!(
            last.update("private", failure(ErrorCode::Unavailable))
                .is_err()
        );
        for code in [
            ErrorCode::Unauthorized,
            ErrorCode::Forbidden,
            ErrorCode::NotFound,
        ] {
            assert_eq!(last.update("live", Ok(7)), Ok(7));
            assert!(last.update("live", failure(code)).is_err());
            assert!(
                last.update("live", failure(ErrorCode::Unavailable))
                    .is_err()
            );
        }
    }
}
