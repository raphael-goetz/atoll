//! A single scoped workspace owns the refresh task and its bounded event
//! subscriptions. Navigating inside it keeps both replay positions and pause.

use std::collections::{BTreeMap, BTreeSet};

use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode, OperationDescriptor};
use atoll_ui::{Connection, ReadState};
use dioxus::prelude::*;
use serde::Deserialize;

const HISTORY: usize = 50;
// One authorized mutation per socket. Leave HTTP capacity for interactive work.
const MAX_STREAMS: usize = 4;

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(super) struct Info {
    pub version: String,
    pub build: String,
    pub uptime_seconds: u64,
    pub operation_count: usize,
}

#[derive(Clone, Default, PartialEq)]
pub(super) struct Snapshot {
    pub system: ReadState<Info>,
    pub updated: Option<String>,
    pub events: BTreeMap<u64, String>,
}

#[derive(Default, Clone, PartialEq)]
pub(super) struct Live {
    pub latest: Snapshot,
    pub paused: Option<Snapshot>,
    pending: BTreeMap<String, usize>,
    positions: BTreeMap<String, u64>,
    open: BTreeSet<String>,
    failed: BTreeSet<String>,
    api_ok: bool,
    pub throttled: bool,
}

impl Live {
    pub(super) fn visible(&self) -> &Snapshot {
        self.paused.as_ref().unwrap_or(&self.latest)
    }

    pub(super) fn reconnect(&mut self) {
        self.open.clear();
        self.failed.clear();
        self.api_ok = false;
    }

    pub(super) fn toggle(&mut self) {
        self.paused = self.paused.is_none().then(|| self.latest.clone());
        self.pending.clear();
    }

    pub(super) fn pending(&self) -> usize {
        self.pending
            .values()
            .copied()
            .fold(0, usize::saturating_add)
    }

    fn record(&mut self, operation: &str, cursor: u64, now: String) {
        let last = self.positions.entry(operation.into()).or_default();
        if cursor <= *last {
            return;
        }
        *last = cursor;
        self.latest.events.insert(cursor, operation.into());
        if self.latest.events.len() > HISTORY {
            self.latest.events.pop_first();
        }
        if self.paused.is_some() {
            let count = self.pending.entry(operation.into()).or_default();
            *count = count.saturating_add(1);
        }
        self.latest.updated = Some(now);
    }

    fn refresh(&mut self, info: Option<Info>, now: String) {
        self.latest.system = info.map_or(ReadState::Empty, ReadState::Ready);
        self.latest.updated = Some(now);
        self.api_ok = true;
        self.throttled = false;
    }

    fn unavailable(&mut self, code: ErrorCode) {
        self.api_ok = false;
        if code == ErrorCode::RateLimited {
            // Socket permits count against the same principal's HTTP limit.
            // Let the polling request recover before resuming from the cursors.
            self.throttled = true;
            self.open.clear();
            self.failed.clear();
        }
        if code == ErrorCode::Forbidden {
            if let Some(frame) = &mut self.paused {
                frame.system = ReadState::Empty;
            }
            self.latest.system = ReadState::Empty;
            return;
        }
        self.latest.system = match &self.latest.system {
            ReadState::Ready(data) => ReadState::Stale {
                data: data.clone(),
                last_updated: self.timestamp(),
            },
            stale @ ReadState::Stale { .. } => stale.clone(),
            _ => ReadState::Failed {
                message: "Could not refresh the installation. Check your connection and retry."
                    .into(),
            },
        };
    }

    fn timestamp(&self) -> String {
        self.latest.updated.clone().unwrap_or_else(|| "—".into())
    }

    pub(super) fn connection(&self, topics: &[String]) -> Connection {
        let last_updated = self.timestamp();
        if topics.iter().any(|name| self.failed.contains(name))
            || (!self.api_ok && !matches!(self.latest.system, ReadState::Loading))
        {
            Connection::Offline { last_updated }
        } else if !self.api_ok || topics.iter().any(|name| !self.open.contains(name)) {
            Connection::Reconnecting { last_updated }
        } else {
            Connection::Connected
        }
    }

    fn disconnected(&mut self, operation: &str, forbidden: bool) {
        self.open.remove(operation);
        self.failed.insert(operation.into());
        // A follow-up discovery can fail independently of an explicit denial.
        // Do not wait for that response to hide data no longer authorized.
        if forbidden {
            self.positions.remove(operation);
            self.pending.remove(operation);
            for frame in std::iter::once(&mut self.latest).chain(self.paused.as_mut()) {
                frame.events.retain(|_, name| name != operation);
            }
        }
    }

    // A grant can disappear while a view is paused. Discard its history too.
    fn retain(&mut self, topics: &[String], system_allowed: bool) {
        self.open.retain(|name| topics.contains(name));
        self.failed.retain(|name| topics.contains(name));
        self.positions.retain(|name, _| topics.contains(name));
        self.pending.retain(|name, _| topics.contains(name));
        for frame in std::iter::once(&mut self.latest).chain(self.paused.as_mut()) {
            frame.events.retain(|_, name| topics.contains(name));
            if !system_allowed {
                frame.system = ReadState::Empty;
            }
        }
    }
}

pub(super) fn topics(catalog: &[OperationDescriptor]) -> Vec<String> {
    // A ticket, CSRF proof and upgrade each consume one request. Prioritize
    // operator changes rather than starting sockets for every registry entry.
    // job.cancel belongs to the job.get stream and cannot be subscribed alone.
    let priority = [
        "group.create",
        "group.scale",
        "instance.stop",
        "role.create",
    ];
    let mut names: Vec<_> = catalog
        .iter()
        .filter(|op| op.supports_plan && op.name != "job.cancel")
        .map(|op| op.name.clone())
        .collect();
    names.sort_by_key(|name| {
        priority
            .iter()
            .position(|op| op == name)
            .unwrap_or(priority.len())
    });
    names.truncate(MAX_STREAMS);
    names
}

pub(super) fn now() -> String {
    #[cfg(target_arch = "wasm32")]
    {
        let date = js_sys::Date::new_0();
        format!(
            "{:02}:{:02}:{:02} UTC",
            date.get_utc_hours(),
            date.get_utc_minutes(),
            date.get_utc_seconds()
        )
    }
    #[cfg(not(target_arch = "wasm32"))]
    String::new()
}

pub(super) async fn interval() {
    wait(15_000).await;
}

pub(super) async fn wait(_millis: u32) {
    #[cfg(target_arch = "wasm32")]
    gloo_timers::future::TimeoutFuture::new(_millis).await;
    #[cfg(not(target_arch = "wasm32"))]
    std::future::pending::<()>().await;
}

async fn system(client: &Client, allowed: bool) -> Result<Option<Info>, ApiError> {
    if allowed {
        Ok(Some(
            client
                .read("system.info", &serde_json::json!({}))
                .await?
                .output,
        ))
    } else {
        Ok(None)
    }
}

/// A restart cancels the previous refresh, including any outstanding read.
pub(super) fn use_refresh(
    client: Signal<Client>,
    mut catalog: Signal<Vec<OperationDescriptor>>,
    mut live: Signal<Live>,
    expired: EventHandler<()>,
    overview: bool,
) -> UseFuture {
    let mut initial = use_signal(|| true);
    let mut previous = use_signal(|| overview);
    let mut refresh = use_future(move || async move {
        loop {
            let client = client();
            let result = async {
                // The gate has already discovered the initial catalog.
                if !std::mem::take(&mut *initial.write()) {
                    let items = client.discover().await?;
                    let allowed = items
                        .iter()
                        .any(|op| op.name == "system.info" && !op.supports_plan);
                    live.write().retain(&topics(&items), allowed);
                    catalog.set(items);
                }
                if overview {
                    let allowed = catalog
                        .peek()
                        .iter()
                        .any(|op| op.name == "system.info" && !op.supports_plan);
                    system(&client, allowed).await
                } else {
                    Ok(None)
                }
            }
            .await;
            match result {
                Ok(info) if overview => live.write().refresh(info, now()),
                Ok(_) => {
                    let mut state = live.write();
                    state.api_ok = true;
                    state.throttled = false;
                }
                Err(error) if error.code == ErrorCode::Unauthorized => {
                    expired.call(());
                    return;
                }
                Err(error) => live.write().unavailable(error.code),
            }
            interval().await;
        }
    });
    use_effect(use_reactive((&overview,), move |(visible,)| {
        if *previous.peek() != visible {
            previous.set(visible);
            refresh.restart();
        }
    }));
    refresh
}

#[component]
pub(super) fn Watch(
    operation: String,
    client: Signal<Client>,
    mut live: Signal<Live>,
    on_expired: EventHandler<()>,
    on_forbidden: EventHandler<()>,
) -> Element {
    let name = operation.clone();
    use_drop(move || {
        if let Ok(mut state) = live.try_write() {
            state.open.remove(&name);
            state.failed.remove(&name);
        }
    });
    use_future(move || {
        let operation = operation.clone();
        async move {
            loop {
                let after = live.peek().positions.get(&operation).copied().unwrap_or(0);
                let error = match client().events(&operation, after).await {
                    Ok(mut stream) => {
                        live.write().failed.remove(&operation);
                        live.write().open.insert(operation.clone());
                        loop {
                            match stream.recv().await {
                                Ok(event) => live.write().record(&operation, event.cursor, now()),
                                Err(error) => break error,
                            }
                        }
                    }
                    Err(error) => error,
                };
                live.write()
                    .disconnected(&operation, error.code == ErrorCode::Forbidden);
                match error.code {
                    ErrorCode::Unauthorized => {
                        on_expired.call(());
                        return;
                    }
                    ErrorCode::Forbidden => on_forbidden.call(()),
                    _ => {}
                }
                interval().await;
            }
        }
    });
    rsx! {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pause_pins_the_visible_window_while_acknowledged_replay_continues() {
        let mut live = Live::default();
        live.record("role.assign", 3, "first".into());
        live.toggle();
        for cursor in 4..100 {
            live.record("role.create", cursor, "later".into());
        }
        live.record("role.assign", 3, "duplicate".into());
        assert_eq!(live.pending(), 96);
        assert_eq!(live.visible().events.len(), 1);
        assert_eq!(live.visible().updated.as_deref(), Some("first"));
        assert_eq!(live.latest.events.len(), HISTORY);
        live.retain(&["role.create".into()], false);
        assert!(live.visible().events.is_empty());
        live.toggle();
        assert_eq!(live.visible().events.last_key_value().unwrap().0, &99);
        assert_eq!(live.pending(), 0);
    }

    #[test]
    fn failure_after_a_sample_keeps_its_time_and_values_until_recovery() {
        let mut live = Live::default();
        live.unavailable(ErrorCode::Unavailable);
        assert!(matches!(live.latest.system, ReadState::Failed { .. }));
        let info = Info {
            version: "test".into(),
            build: "test".into(),
            uptime_seconds: 18,
            operation_count: 7,
        };
        live.refresh(Some(info.clone()), "first".into());
        live.toggle();
        live.unavailable(ErrorCode::RateLimited);
        assert!(live.throttled);
        live.unavailable(ErrorCode::Unavailable);
        assert_eq!(
            live.latest.system,
            ReadState::Stale {
                data: info,
                last_updated: "first".into()
            }
        );
        assert!(!live.connection(&[]).is_connected());
        live.unavailable(ErrorCode::Forbidden);
        assert_eq!(live.visible().system, ReadState::Empty);
        assert_eq!(live.latest.system, ReadState::Empty);
        live.refresh(None, "later".into());
        assert!(!live.throttled);
        assert_eq!(live.latest.system, ReadState::Empty);
        assert!(live.connection(&[]).is_connected());
    }

    #[test]
    fn retry_rechecks_every_socket_and_denial_clears_the_paused_view() {
        let mut live = Live::default();
        let topics = ["role.create".to_string()];
        live.refresh(None, "first".into());
        live.open.insert(topics[0].clone());
        assert!(live.connection(&topics).is_connected());
        live.record(&topics[0], 1, "first".into());
        live.toggle();
        live.record(&topics[0], 2, "later".into());
        live.disconnected(&topics[0], true);
        assert!(!live.connection(&topics).is_connected());
        assert!(live.visible().events.is_empty());
        assert!(live.latest.events.is_empty());
        assert_eq!(live.pending(), 0);
        live.reconnect();
        live.refresh(None, "latest".into());
        assert!(!live.connection(&topics).is_connected());
    }
}
