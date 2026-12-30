//! Display reads only. The keyed workspace owns both the answers and their
//! lifetime. A form, permission check or plan always uses its ordinary loader.
use std::{any::Any, collections::VecDeque, rc::Rc, time::Duration};

use atoll_types::{ApiError, ErrorCode, NetworkId, Timestamp};
use dioxus::prelude::*;
use futures_util::{
    FutureExt,
    future::{LocalBoxFuture, Shared},
};
use serde_json::Value;

use super::Kept;
use crate::workspace::Session;

const LIMIT: usize = 96;
// Decoded previews are at most 1024 × 1024 RGBA pixels each.
const PICTURES: usize = 6;
const MAX_AGE: Duration = Duration::from_secs(120);
const HANDOFF: Duration = Duration::from_secs(5);

type Request<T> = Shared<LocalBoxFuture<'static, Result<T, ApiError>>>;

struct Ahead {
    key: Key,
    started: u64,
    request: Box<dyn Any>,
    claimed: bool,
}

#[derive(Clone, PartialEq)]
struct Key {
    network: Option<NetworkId>,
    operation: &'static str,
    input: Value,
}

struct Answer {
    key: Key,
    at: Timestamp,
    data: Rc<dyn Any>,
    ahead: bool,
}

#[derive(Default)]
struct Store {
    answers: VecDeque<Answer>,
    ahead: Option<Ahead>,
    generation: u64,
    cleared: u64,
    removed: VecDeque<(Key, u64)>,
}

impl Store {
    fn forget(&mut self, key: Option<&Key>) {
        // A request from before the refusal must not restore a removed row.
        self.generation += 1;
        if key.is_none_or(|key| self.ahead.as_ref().is_some_and(|job| job.key == *key)) {
            self.ahead = None;
        }
        if let Some(key) = key {
            self.removed.retain(|(old, _)| old != key);
            if self.removed.len() >= LIMIT
                && let Some((_, version)) = self.removed.pop_front()
            {
                self.cleared = version;
            }
            self.removed.push_back((key.clone(), self.generation));
        } else {
            self.cleared = self.generation;
            self.removed.clear();
        }
        self.answers.retain(|a| key.is_some_and(|k| a.key != *k));
    }

    fn accepts(&self, key: &Key, started: u64) -> bool {
        started >= self.cleared
            && !self
                .removed
                .iter()
                .any(|(removed, at)| *at > started && removed == key)
    }

    fn prune(&mut self, now: Timestamp) {
        self.answers
            .retain(|a| now.duration_since(a.at).is_some_and(|age| age < MAX_AGE));
    }

    fn get<T: Clone + 'static>(&mut self, key: &Key, now: Timestamp) -> Kept<T> {
        self.prune(now);
        let Some(answer) = self
            .answers
            .iter()
            .find(|a| a.key == *key && a.data.is::<T>())
        else {
            return Kept::default();
        };
        Kept {
            value: answer.data.downcast_ref::<T>().cloned(),
            last_success: Some(answer.at),
            error: None,
        }
    }

    fn record<T: Clone + 'static>(
        &mut self,
        key: &Key,
        generation: u64,
        result: Result<T, ApiError>,
        now: Timestamp,
    ) {
        match result {
            Ok(data) if self.accepts(key, generation) => {
                self.prune(now);
                self.answers.retain(|a| a.key != *key || !a.data.is::<T>());
                if key.operation == "tiles.thumbnail"
                    && self
                        .answers
                        .iter()
                        .filter(|a| a.key.operation == key.operation)
                        .count()
                        >= PICTURES
                    && let Some(oldest) = self
                        .answers
                        .iter()
                        .position(|a| a.key.operation == key.operation)
                {
                    self.answers.remove(oldest);
                }
                if self.answers.len() >= LIMIT {
                    self.answers.pop_front();
                }
                self.answers.push_back(Answer {
                    key: key.clone(),
                    at: now,
                    data: Rc::new(data),
                    ahead: false,
                });
            }
            Err(error) if error.code == ErrorCode::Unauthorized => self.forget(None),
            Err(error) if matches!(error.code, ErrorCode::Forbidden | ErrorCode::NotFound) => {
                self.forget(Some(key))
            }
            _ => {}
        }
    }
}

/// Non-reactive. Publishing a reading must not wake unrelated pages.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Memory(CopyValue<Store>);

impl Memory {
    pub(crate) fn new() -> Self {
        Self(CopyValue::new(Store::default()))
    }

    pub(crate) fn clear(mut self) {
        self.0.write().forget(None);
    }

    #[cfg(test)]
    pub(crate) fn empty_or_dropped(self) -> bool {
        match self.0.try_read() {
            Ok(store) => store.answers.is_empty(),
            Err(_) => true,
        }
    }
}

#[derive(Clone, PartialEq)]
pub(crate) struct Query {
    memory: Memory,
    expired: EventHandler<()>,
    key: Key,
}

impl Session {
    /// For an aggregate, include every input that selects its rows or projection.
    pub(crate) fn query(self, operation: &'static str, input: Value) -> Query {
        Query {
            memory: self.memory,
            expired: self.expired,
            key: Key {
                network: self.network,
                operation,
                input,
            },
        }
    }
}

impl Query {
    /// Begin the destination's own read early. Only one speculative read
    /// runs at a time. A mount during the request joins the same future.
    pub(crate) async fn warm<T: Clone + 'static>(
        &self,
        load: impl Future<Output = Result<T, ApiError>> + 'static,
    ) {
        let mut memory = self.memory;
        let query = self.clone();
        let task = async move { query.run_projected(load, |t| t).await }
            .boxed_local()
            .shared();
        let generation = {
            let mut store = memory.0.write();
            let now = Timestamp::now();
            store.prune(now);
            if store.ahead.is_some()
                || store.answers.iter().any(|a| {
                    a.key == self.key
                        && a.data.is::<T>()
                        && now.duration_since(a.at).is_some_and(|age| age < HANDOFF)
                })
            {
                return;
            }
            store.ahead = Some(Ahead {
                key: self.key.clone(),
                started: store.generation,
                request: Box::new(task.clone()),
                claimed: false,
            });
            store.generation
        };
        let result = task.await;
        let mut store = memory.0.write();
        if let Some(ahead) = store
            .ahead
            .take_if(|job| job.started == generation && job.key == self.key)
            && store.accepts(&self.key, generation)
            && !ahead.claimed
            && result.is_ok()
            && let Some(answer) = store
                .answers
                .iter_mut()
                .find(|a| a.key == self.key && a.data.is::<T>())
        {
            answer.ahead = true;
        }
    }

    pub(crate) fn forget(&self) {
        let mut memory = self.memory;
        memory.0.write().forget(Some(&self.key));
    }

    pub(crate) fn last<T: Clone + 'static>(&self) -> Kept<T> {
        let mut memory = self.memory;
        memory.0.write().get(&self.key, Timestamp::now())
    }

    pub(crate) async fn run<T: Clone + 'static>(
        &self,
        load: impl Future<Output = Result<T, ApiError>>,
    ) -> Result<T, ApiError> {
        let mut memory = self.memory;
        let shared = {
            let mut store = memory.0.write();
            if let Some(answer) = store
                .answers
                .iter_mut()
                .find(|a| a.ahead && a.key == self.key && a.data.is::<T>())
            {
                answer.ahead = false;
                if Timestamp::now()
                    .duration_since(answer.at)
                    .is_some_and(|age| age < HANDOFF)
                    && let Some(value) = answer.data.downcast_ref::<T>()
                {
                    return Ok(value.clone());
                }
            }
            store
                .ahead
                .as_mut()
                .filter(|a| a.key == self.key)
                .and_then(|a| {
                    let request = a.request.downcast_ref::<Request<T>>()?.clone();
                    a.claimed = true;
                    Some(request)
                })
        };
        match shared {
            Some(request) => request.await,
            None => self.run_projected(load, |value| value).await,
        }
    }

    /// The caller receives the complete fresh answer. Only the display
    /// projection is allowed to outlive the mounted page.
    pub(crate) async fn run_projected<T: Clone + 'static>(
        &self,
        load: impl Future<Output = Result<T, ApiError>>,
        project: impl FnOnce(T) -> T,
    ) -> Result<T, ApiError> {
        let mut memory = self.memory;
        let generation = memory.0.read().generation;
        let result = load.await;
        memory.0.write().record(
            &self.key,
            generation,
            result.clone().map(project),
            Timestamp::now(),
        );
        if result
            .as_ref()
            .is_err_and(|e| e.code == ErrorCode::Unauthorized)
        {
            self.expired.call(());
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn focus_touch_and_mount_share_one_request_then_a_return_refreshes() {
        fn probe() -> Element {
            let memory = use_hook(Memory::new);
            let expired = use_callback(|()| panic!("unexpected expiry"));
            let mut done = use_signal(|| false);
            use_future(move || async move {
                let query = Query {
                    memory,
                    expired,
                    key: key(0),
                };
                let mut started = false;
                let first = query.warm(async move {
                    std::future::poll_fn(move |cx| {
                        if std::mem::replace(&mut started, true) {
                            std::task::Poll::Ready(Ok(5u8))
                        } else {
                            cx.waker().wake_by_ref();
                            std::task::Poll::Pending
                        }
                    })
                    .await
                });
                let again = query.warm(async { Ok(6u8) });
                let mounted = query.run(async { Ok(7u8) });
                let (_, _, read) = futures_util::future::join3(first, again, mounted).await;
                assert_eq!(read, Ok(5));
                assert_eq!(query.last::<u8>().value, Some(5));
                assert_eq!(query.run(async { Ok(8u8) }).await, Ok(8));
                let next = Query {
                    key: key(1),
                    ..query
                };
                next.warm(async { Ok(9u8) }).await;
                assert_eq!(next.last::<u8>().value, Some(9));
                assert_eq!(next.run(async { Ok(10u8) }).await, Ok(9));
                assert_eq!(next.run(async { Ok(11u8) }).await, Ok(11));
                done.set(true);
            });
            rsx! { if done() { "done" } }
        }
        let mut dom = VirtualDom::new(probe);
        dom.rebuild_in_place();
        crate::route_tests::settle(&mut dom, "the display handoff", |html| {
            html.contains("done")
        })
        .await;
    }

    fn key(input: u32) -> Key {
        Key {
            network: None,
            operation: "game.list",
            input: json!({"page":input}),
        }
    }

    #[test]
    fn exact_scope_input_operation_age_and_capacity_bound_reuse() {
        let mut store = Store::default();
        let now = Timestamp::now();
        for n in 0..=LIMIT as u32 {
            store.record(&key(n), 0, Ok(n), now);
        }
        let get = |store: &mut Store, key: Key, at| store.get::<u32>(&key, at).value;
        assert_eq!(get(&mut store, key(0), now), None);
        assert_eq!(get(&mut store, key(1), now), Some(1));
        assert_eq!(
            get(
                &mut store,
                Key {
                    network: Some(NetworkId::generate()),
                    ..key(1)
                },
                now
            ),
            None
        );
        assert_eq!(
            get(
                &mut store,
                Key {
                    operation: "map.list",
                    ..key(1)
                },
                now
            ),
            None
        );
        assert_eq!(
            get(&mut store, key(1), now.checked_add(MAX_AGE).unwrap()),
            None
        );
        assert!(store.answers.is_empty());
    }

    #[test]
    fn thumbnails_share_the_session_limit_and_have_a_smaller_pixel_budget() {
        let mut store = Store::default();
        let now = Timestamp::now();
        store.record(&key(0), 0, Ok(1u8), now);
        for n in 0..=PICTURES as u32 {
            store.record(
                &Key {
                    operation: "tiles.thumbnail",
                    ..key(n)
                },
                0,
                Ok(n),
                now,
            );
        }
        assert_eq!(store.answers.len(), PICTURES + 1);
        assert_eq!(store.get::<u8>(&key(0), now).value, Some(1u8));
    }

    #[test]
    fn an_absent_preview_does_not_discard_unrelated_in_flight_lists() {
        let now = Timestamp::now();
        let mut store = Store::default();
        store.forget(Some(&key(1)));
        store.record(&key(2), 0, Ok(2u32), now);
        assert_eq!(store.get::<u32>(&key(2), now).value, Some(2));
        for n in 0..=LIMIT as u32 {
            store.forget(Some(&key(n)));
        }
        assert!(store.removed.len() <= LIMIT);
        assert!(!store.accepts(&key(0), 0));
    }

    #[test]
    fn a_late_success_cannot_undo_a_denial_or_a_session_change() {
        for code in [
            ErrorCode::NotFound,
            ErrorCode::Forbidden,
            ErrorCode::Unauthorized,
        ] {
            let now = Timestamp::now();
            let mut store = Store::default();
            for n in 0..2 {
                store.record(&key(n), 0, Ok(n), now);
            }
            let fail = |code| Err::<u32, _>(ApiError::new(code, "Unavailable"));
            store.record(&key(1), 0, fail(ErrorCode::Unavailable), now);
            assert_eq!(store.get::<u32>(&key(1), now).value, Some(1));
            store.record(&key(1), 0, fail(code), now);
            store.record(&key(1), 0, Ok(1u32), now);
            assert!(store.get::<u32>(&key(1), now).value.is_none());
            assert_eq!(
                store.get::<u32>(&key(0), now).value.is_none(),
                code == ErrorCode::Unauthorized
            );
        }
    }
}
