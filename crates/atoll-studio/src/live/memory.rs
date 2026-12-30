//! Display reads only. The keyed workspace owns both the answers and their
//! lifetime. A form, permission check or plan always uses its ordinary loader.
use std::{
    any::{Any, TypeId},
    collections::VecDeque,
    rc::Rc,
    time::Duration,
};

use atoll_types::{ApiError, ErrorCode, NetworkId, OperationDescriptor, Timestamp};
use dioxus::prelude::*;
use serde_json::Value;

use super::Kept;
use crate::workspace::Session;

const LIMIT: usize = 96;
// Decoded previews are at most 1024 × 1024 RGBA pixels each.
const PICTURES: usize = 6;
const MAX_AGE: Duration = Duration::from_secs(120);

#[derive(Clone, PartialEq)]
struct Key {
    network: Option<NetworkId>,
    rights: Rc<[(String, String)]>,
    operation: &'static str,
    input: Value,
}

#[derive(PartialEq)]
enum Source {
    Read(Key),
    Other(&'static str),
    Loader(TypeId),
}

struct Answer {
    key: Key,
    at: Timestamp,
    data: Rc<dyn Any>,
}

#[derive(Default)]
struct Store {
    answers: VecDeque<Answer>,
    rights: Rc<[(String, String)]>,
    scope: u64,
    refused: Vec<Source>,
    generation: u64,
    pending: VecDeque<(Key, u64)>,
}

impl Store {
    // Only the most recently started request for a key may publish.
    // Evict old tickets too, including any dropped with an unmounted page.
    fn begin(&mut self, key: &Key) -> u64 {
        self.generation += 1;
        self.pending.retain(|(old, _)| old != key);
        if self.pending.len() >= LIMIT {
            self.pending.pop_front();
        }
        self.pending.push_back((key.clone(), self.generation));
        self.generation
    }

    fn forget(&mut self, key: Option<&Key>) {
        self.pending
            .retain(|(old, _)| key.is_some_and(|k| old != k));
        self.answers.retain(|a| key.is_some_and(|k| a.key != *k));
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
    ) -> bool {
        let Some(index) = self
            .pending
            .iter()
            .position(|(active, id)| active == key && *id == generation)
        else {
            return false;
        };
        self.pending.remove(index);
        match result {
            Ok(data) => {
                self.prune(now);
                self.answers.retain(|a| a.key != *key);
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
                });
            }
            Err(error) if error.code == ErrorCode::Unauthorized => self.forget(None),
            // reject() invalidates older requests on the first denial.
            Err(error) if error.code == ErrorCode::Forbidden => self.answers.clear(),
            Err(error) if error.code == ErrorCode::NotFound => self.forget(Some(key)),
            _ => {}
        }
        true
    }
}

/// Only a change of access wakes the workspace, never an ordinary reading.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Memory(CopyValue<Store>, Signal<u64>);

impl Memory {
    pub(crate) fn new() -> Self {
        Self(CopyValue::new(Store::default()), Signal::new(0))
    }

    pub(crate) fn clear(mut self) {
        let mut store = self.0.write();
        store.forget(None);
        store.refused.clear();
    }

    /// Discovery is the source of the signed-in account's effective rights.
    /// Keep one immutable set for all the queries made with those rights.
    pub(crate) fn scope(mut self, catalog: &[OperationDescriptor]) -> u64 {
        let rights: Rc<[_]> = catalog
            .iter()
            .map(|op| (op.name.clone(), op.capability.clone()))
            .collect();
        let mut store = self.0.write();
        if rights != store.rights {
            store.forget(None);
            store.refused.clear();
            store.rights = rights;
            store.scope += 1;
        }
        store.scope
    }

    pub(crate) fn revision(self) -> u64 {
        (self.1)()
    }

    /// Rebuild mounted readers, including their private refresh snapshots.
    /// A consistently refused source must not start a remount loop.
    pub(crate) fn refused(self, source: &'static str) {
        self.reject(Source::Other(source));
    }

    fn reject(mut self, source: Source) {
        let mut store = self.0.write();
        store.answers.clear();
        if !store.refused.contains(&source) {
            // A repeated denial can arrive during the fresh reads of the
            // rebuilt workspace. Those already run under the new access.
            store.pending.clear();
            if store.refused.len() == LIMIT {
                store.refused.remove(0);
            }
            store.refused.push(source);
            drop(store);
            self.1 += 1;
        }
    }

    pub(crate) fn restored(mut self, source: &'static str) {
        self.0
            .write()
            .refused
            .retain(|name| *name != Source::Other(source));
    }

    // Some readers (including Home's independent batches) propagate
    // session expiry themselves and only need to report access changes.
    pub(crate) fn access<T>(self, label: &'static str, answer: &Result<T, ApiError>) {
        self.observe(Source::Other(label), answer);
    }

    fn observe<T>(mut self, source: Source, answer: &Result<T, ApiError>) {
        match answer {
            Err(error) if error.code == ErrorCode::Forbidden => self.reject(source),
            Ok(_) => self.0.write().refused.retain(|name| *name != source),
            _ => {}
        }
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
    /// Strict reads have no shared answer, but losing access there must
    /// invalidate the display reads of the rest of the workspace too.
    pub(crate) fn checked<T>(self, source: &'static str, answer: &Result<T, ApiError>) {
        if matches!(answer,Err(error) if error.code == ErrorCode::Unauthorized) {
            self.expired.call(());
        }
        self.memory.access(source, answer);
    }

    // Anonymous loaders in one component can share a diagnostic name.
    // Success from a sibling must not reset a persistent refusal.
    pub(crate) fn checked_hook<F: 'static, T>(self, answer: &Result<T, ApiError>) {
        if matches!(answer,Err(error) if error.code == ErrorCode::Unauthorized) {
            self.expired.call(());
        }
        self.memory
            .observe(Source::Loader(TypeId::of::<F>()), answer);
    }

    /// For an aggregate, include every input that selects its rows or projection.
    pub(crate) fn query(self, operation: &'static str, input: Value) -> Query {
        Query {
            memory: self.memory,
            expired: self.expired,
            key: Key {
                network: self.network,
                rights: self.memory.0.read().rights.clone(),
                operation,
                input,
            },
        }
    }
}

impl Query {
    #[cfg(target_arch = "wasm32")]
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
        self.run_projected(load, |value| value).await
    }

    /// The caller receives the complete fresh answer. Only the display
    /// projection is allowed to outlive the mounted page.
    pub(crate) async fn run_projected<T: Clone + 'static>(
        &self,
        load: impl Future<Output = Result<T, ApiError>>,
        project: impl FnOnce(T) -> T,
    ) -> Result<T, ApiError> {
        let mut memory = self.memory;
        let generation = memory.0.write().begin(&self.key);
        let result = load.await;
        if !memory.0.write().record(
            &self.key,
            generation,
            result.clone().map(project),
            Timestamp::now(),
        ) {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "A newer read replaced this one.",
            ));
        }
        match &result {
            Err(error) if error.code == ErrorCode::Unauthorized => self.expired.call(()),
            Err(error) if error.code == ErrorCode::Forbidden => {
                memory.reject(Source::Read(self.key.clone()))
            }
            Ok(_) => memory
                .0
                .write()
                .refused
                .retain(|name| !matches!(name, Source::Read(key) if *key == self.key)),
            _ => {}
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn key(input: u32) -> Key {
        Key {
            network: None,
            rights: Rc::default(),
            operation: "game.list",
            input: json!({"page":input}),
        }
    }

    fn put<T: Clone + 'static>(
        store: &mut Store,
        key: &Key,
        result: Result<T, ApiError>,
        now: Timestamp,
    ) {
        let request = store.begin(key);
        assert!(store.record(key, request, result, now));
    }

    #[test]
    fn exact_scope_input_operation_age_and_capacity_bound_reuse() {
        let mut store = Store::default();
        let now = Timestamp::now();
        for n in 0..=LIMIT as u32 {
            put(&mut store, &key(n), Ok(n), now);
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
        put(&mut store, &key(0), Ok(1u8), now);
        for n in 0..=PICTURES as u32 {
            put(
                &mut store,
                &Key {
                    operation: "tiles.thumbnail",
                    ..key(n)
                },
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
        let request = store.begin(&key(2));
        store.forget(Some(&key(1)));
        assert!(store.record(&key(2), request, Ok(2u32), now));
        assert_eq!(store.get::<u32>(&key(2), now).value, Some(2));
        let first = store.begin(&key(0));
        for n in 1..=LIMIT as u32 {
            store.begin(&key(n));
        }
        assert!(store.pending.len() <= LIMIT);
        assert!(!store.record(&key(0), first, Ok(1u32), now));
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
                put(&mut store, &key(n), Ok(n), now);
            }
            let fail = |code| Err::<u32, _>(ApiError::new(code, "Unavailable"));
            put(&mut store, &key(1), fail(ErrorCode::Unavailable), now);
            assert_eq!(store.get::<u32>(&key(1), now).value, Some(1));
            let late = store.begin(&key(1));
            put(&mut store, &key(1), fail(code), now);
            assert!(!store.record(&key(1), late, Ok(1u32), now));
            assert!(store.get::<u32>(&key(1), now).value.is_none());
            assert_eq!(
                store.get::<u32>(&key(0), now).value.is_none(),
                code != ErrorCode::NotFound
            );
        }
    }
}
