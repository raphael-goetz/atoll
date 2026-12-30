//! Refreshing any number of game cards, their player counts and their rounds
//! leaves one notice above the page. Unmounted sections retire their notices.
use std::collections::BTreeMap;

use atoll_types::{ApiError, Timestamp};
use dioxus::prelude::*;

use crate::live;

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
