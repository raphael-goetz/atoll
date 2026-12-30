//! A single scoped workspace owns the refresh task and its bounded event
//! subscriptions. Navigating inside it keeps both replay positions and the current join address.

use std::collections::BTreeMap;

use atoll_client::Client;
use atoll_types::{ErrorCode, GroupId, OperationDescriptor, Timestamp};
use atoll_ui::Connection;
use dioxus::prelude::*;
use serde::Deserialize;

mod kept;
pub(crate) mod memory;
/// Reads that a form or list keeps while a refresh fails.
pub(crate) mod reads;
pub(crate) use kept::{Kept, RefreshNotice, use_check, use_kept, use_listing};

const HISTORY: usize = 50;
const MAX_STREAMS: usize = 4;

/// This clock is separate from permissions and event data. Only the
/// connection indicator and the shared badge follow every successful read.
#[derive(Clone, Copy, Default, PartialEq)]
pub(crate) struct Heartbeat {
    pub count: u64,
    pub at: Option<Timestamp>,
}

impl Heartbeat {
    fn advance(&mut self) {
        self.count += 1;
        self.at = Some(Timestamp::now());
    }
}

fn publish_catalog(
    memory: memory::Memory,
    mut catalog: Signal<Vec<OperationDescriptor>>,
    mut live: Signal<Live>,
    items: Vec<OperationDescriptor>,
) {
    if *catalog.peek() != items {
        memory.clear();
        live.write().retain(&topics(&items));
        catalog.set(items);
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(super) struct JoinAddress {
    pub address: Option<String>,
    pub local_only: bool,
    #[serde(default)]
    pub access: atoll_types::access::Access,
    #[serde(default)]
    pub open: bool,
    #[serde(default)]
    pub friends: Option<Friends>,
    pub hosts: Vec<Host>,
}

/// How other computers get in. Only people who may change the network
/// receive it.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(super) struct Friends {
    pub addresses: Vec<String>,
    pub ports: Vec<u16>,
    pub open_command: String,
    pub close_command: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(super) struct Host {
    pub group_id: Option<GroupId>,
    pub address: Option<String>,
    pub local_only: bool,
    pub room: bool,
    pub selection: String,
}

impl JoinAddress {
    pub(super) fn for_group(&self, group: GroupId) -> Option<&Host> {
        self.hosts
            .iter()
            .filter(|host| host.group_id == Some(group) && host.selection != "deny")
            .min_by_key(|host| (host.address.is_none(), !host.room, host.local_only))
    }
}

#[derive(Clone, Default, PartialEq)]
pub(super) struct Snapshot {
    pub updated: Option<String>,
    pub events: BTreeMap<u64, String>,
    pub occurred: BTreeMap<u64, Timestamp>,
}

#[derive(Default, Clone, PartialEq)]
pub(super) struct Live {
    pub latest: Snapshot,
    pub paused: Option<Snapshot>,
    pub join: Option<JoinAddress>,
    positions: BTreeMap<String, u64>,
    failed: BTreeMap<String, Timestamp>,
    api_ok: bool,
    unavailable: Option<Timestamp>,
    pub throttled: bool,
}

impl Live {
    /// The workspace only mounts after authenticated discovery succeeded.
    /// The optional join address may still be loading at this point.
    pub(super) fn discovered() -> Self {
        let mut live = Self::default();
        live.refresh();
        live
    }

    fn starting(&self) -> bool {
        !self.api_ok && self.latest.updated.is_none() && self.unavailable.is_none()
    }

    pub(super) fn visible(&self) -> &Snapshot {
        self.paused.as_ref().unwrap_or(&self.latest)
    }

    pub(super) fn reconnect(&mut self) {
        self.failed.clear();
        self.api_ok = false;
    }

    fn record(&mut self, operation: &str, cursor: u64, at: Timestamp) {
        let last = self.positions.entry(operation.into()).or_default();
        if cursor <= *last {
            return;
        }
        *last = cursor;
        self.latest.events.insert(cursor, operation.into());
        self.latest.occurred.insert(cursor, at);
        if self.latest.events.len() > HISTORY {
            self.latest.events.pop_first();
            self.latest.occurred.pop_first();
        }
    }

    fn refresh(&mut self) {
        self.latest.updated = Some(Timestamp::now().to_string());
        self.api_ok = true;
        self.unavailable = None;
        self.throttled = false;
    }

    pub(crate) fn unavailable(&mut self, code: ErrorCode, at: Timestamp) {
        self.api_ok = false;
        self.unavailable.get_or_insert(at);
        if code == ErrorCode::RateLimited {
            // Socket permits count against the same principal's HTTP limit.
            self.throttled = true;
            self.failed.clear();
        }
        if code == ErrorCode::Forbidden {
            self.join = None;
            self.retain(&[]);
        }
    }

    /// Opening a page adds subscriptions. An unopened subscription says
    /// nothing about connectivity. Only a failed request starts the clock.
    pub(super) fn failure_since(&self, topics: &[String]) -> Option<Timestamp> {
        self.unavailable
            .into_iter()
            .chain(
                topics
                    .iter()
                    .filter_map(|name| self.failed.get(name).copied()),
            )
            .min()
    }

    pub(super) fn connection(&self, topics: &[String]) -> Connection {
        let last_updated = self.latest.updated.clone().unwrap_or_default();
        if self.failure_since(topics).is_some() {
            Connection::Offline { last_updated }
        } else if !self.api_ok {
            Connection::Reconnecting { last_updated }
        } else {
            Connection::Connected
        }
    }

    /// Home shows its own partial-read warning only when the frame has
    /// no connection failure to explain first.
    pub(super) fn updates_available(&self) -> bool {
        self.api_ok && self.failed.is_empty()
    }

    fn disconnected(&mut self, operation: &str, code: ErrorCode) {
        self.failed
            .entry(operation.into())
            .or_insert_with(Timestamp::now);
        if matches!(code, ErrorCode::Forbidden | ErrorCode::Conflict) {
            self.positions.remove(operation);
            self.latest.events.retain(|_, name| name != operation);
            self.latest
                .occurred
                .retain(|cursor, _| self.latest.events.contains_key(cursor));
        }
    }

    fn retain(&mut self, topics: &[String]) {
        self.failed.retain(|name, _| topics.contains(name));
        self.positions.retain(|name, _| topics.contains(name));
        self.latest.events.retain(|_, name| topics.contains(name));
        self.latest
            .occurred
            .retain(|cursor, _| self.latest.events.contains_key(cursor));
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

#[cfg(target_arch = "wasm32")]
pub(super) fn hidden() -> bool {
    web_sys::window()
        .and_then(|window| window.document())
        .is_some_and(|document| document.hidden())
}

/// Check visibility again after the browser wakes a throttled timer.
pub(super) async fn wait_until_visible() {
    #[cfg(target_arch = "wasm32")]
    while hidden() {
        wait(1_000).await;
    }
}

pub(super) async fn interval() {
    wait(15_000).await;
    wait_until_visible().await;
}

/// Observe state changes, including failures, without polling or reserving
/// another slot on the host. A caller owns the deadline and the pending UI.
pub(super) async fn wait_for_first(live: Signal<Live>, timeout: impl Future<Output = ()>) -> bool {
    use dioxus::dioxus_core::ReactiveContext;
    use futures_util::{
        StreamExt,
        future::{Either, select},
    };
    if !live.peek().starting() {
        return live.peek().api_ok;
    }
    let (observer, mut changes) = ReactiveContext::new();
    let ready = async {
        while observer.run_in(|| live.read().starting()) {
            if changes.next().await.is_none() {
                return false;
            }
        }
        live.peek().api_ok
    };
    match select(std::pin::pin!(ready), std::pin::pin!(timeout)).await {
        Either::Left((connected, _)) => connected,
        Either::Right(_) => false,
    }
}

pub(super) async fn wait(_millis: u32) {
    #[cfg(target_arch = "wasm32")]
    gloo_timers::future::TimeoutFuture::new(_millis).await;
    #[cfg(not(target_arch = "wasm32"))]
    std::future::pending::<()>().await;
}

/// The connection needs a heartbeat every 15 seconds, but the join address
/// is shared across pages and only needs one read a minute. A manual retry
/// starts a fresh schedule and gaining access forces an immediate read.
#[derive(Default)]
struct JoinRefresh(u8);

impl JoinRefresh {
    fn due(&mut self, allowed: bool) -> bool {
        if !allowed {
            self.0 = 0;
            return false;
        }
        let due = self.0 == 0;
        self.0 = (self.0 + 1) % 4;
        due
    }
}

/// Refresh the catalog and join address once for the entire workspace. A
/// retry drops the old task, including its outstanding reads.
pub(super) fn use_refresh(
    memory: memory::Memory,
    client: Signal<Client>,
    catalog: Signal<Vec<OperationDescriptor>>,
    mut live: Signal<Live>,
    expired: EventHandler<()>,
    mut heartbeat: Signal<Heartbeat>,
) -> UseFuture {
    let network = use_route::<crate::Route>().network().ok().flatten();
    let account = use_context::<Signal<crate::auth::SignedIn>>();
    let mut address = use_context::<Signal<crate::workspace::JoinAddress>>();
    use_effect(move || {
        let value = live
            .read()
            .join
            .as_ref()
            .map(|join| crate::workspace::JoinAddress {
                address: join.address.clone(),
                local_only: join.local_only,
                access: join.access,
                shares: join.friends.is_some(),
            })
            .unwrap_or_default();
        if *address.peek() != value {
            address.set(value);
        }
    });
    let mut initial = use_signal(|| true);
    use_future(move || async move {
        let mut join = JoinRefresh::default();
        loop {
            wait_until_visible().await;
            let client = client();
            let result = async {
                if !std::mem::take(&mut *initial.write()) {
                    let session = client.discover_session().await?;
                    if session.handle.is_some() && session.handle != account.peek().0 {
                        expired.call(());
                        return Ok(());
                    }
                    let operations =
                        crate::auth::studio_catalog(session.operations, session.can_erase);
                    publish_catalog(memory, catalog, live, operations);
                }
                let allowed =
                    network.is_some() && crate::insights::offers(&catalog.peek(), "network.join");
                if join.due(allowed) {
                    // This competes with the page's own reads for the same slots.
                    let address = reads::patient(async || {
                        client
                            .read::<JoinAddress>("network.join", &serde_json::json!({}))
                            .await
                    })
                    .await;
                    match address {
                        Ok(response) => {
                            if live.peek().join.as_ref() != Some(&response.output) {
                                live.write().join = Some(response.output);
                            }
                        }
                        Err(error) => {
                            if error.code == ErrorCode::Forbidden {
                                memory.refused("network.join");
                            }
                            if matches!(error.code, ErrorCode::Unauthorized | ErrorCode::Forbidden)
                            {
                                live.write().join = None;
                            }
                            if matches!(
                                error.code,
                                ErrorCode::Unauthorized | ErrorCode::RateLimited
                            ) {
                                return Err(error);
                            }
                        }
                    }
                } else if !allowed && live.peek().join.is_some() {
                    live.write().join = None;
                }
                Ok(())
            }
            .await;
            match result {
                Ok(()) => {
                    heartbeat.write().advance();
                    if !live.peek().api_ok {
                        live.write().refresh();
                    }
                }
                Err(error) if error.code == ErrorCode::Unauthorized => {
                    expired.call(());
                    return;
                }
                Err(error) => {
                    if error.code == ErrorCode::Forbidden {
                        publish_catalog(memory, catalog, live, Vec::new());
                    }
                    let mut state = live.write();
                    state.latest.updated = heartbeat.peek().at.map(|at| at.to_string());
                    state.unavailable(error.code, Timestamp::now());
                }
            }
            interval().await;
        }
    })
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
            state.failed.remove(&name);
        }
    });
    use_future(move || {
        let operation = operation.clone();
        async move {
            let mut asked_again = false;
            loop {
                wait_until_visible().await;
                let after = live.peek().positions.get(&operation).copied().unwrap_or(0);
                let error = match client().events(&operation, after).await {
                    Ok(mut stream) => {
                        asked_again = false;
                        if live.peek().failed.contains_key(&operation) {
                            live.write().failed.remove(&operation);
                        }
                        loop {
                            match stream.recv().await {
                                Ok(event) => {
                                    // Applied events get a fresh server ULID in the
                                    // commit transaction. Replay time is not event time.
                                    let epoch = "1970-01-01T00:00:00Z".parse::<Timestamp>();
                                    let elapsed = std::time::Duration::from_millis(
                                        event.id.into_ulid().timestamp_ms(),
                                    );
                                    if let Some(at) =
                                        epoch.ok().and_then(|t| t.checked_add(elapsed))
                                    {
                                        live.write().record(&operation, event.cursor, at);
                                    }
                                }
                                Err(error) => break error,
                            }
                        }
                    }
                    Err(error) => error,
                };
                // A new password gives this browser another session, and what
                // was opened with the first one ends. The host cannot tell
                // that from a right that was taken away. Only a second refusal
                // means that the person is signed out or lost the right.
                if matches!(error.code, ErrorCode::Unauthorized | ErrorCode::Forbidden)
                    && !std::mem::replace(&mut asked_again, true)
                {
                    // The new session may still be on its way to this browser.
                    #[cfg(target_arch = "wasm32")]
                    wait(1_000).await;
                    continue;
                }
                live.write().disconnected(&operation, error.code);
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
    fn identical_discovery_only_wakes_the_clock_and_a_changed_schema_wakes_readers() {
        fn probe() -> Element {
            use dioxus::dioxus_core::ReactiveContext;
            use futures_util::{FutureExt, StreamExt};
            let mut item: OperationDescriptor = serde_json::from_value(serde_json::json!({
                "name":"game.list","version":1,"summary":"","description":"",
                "capability":"game.read","risk":"read","idempotent":true,
                "supports_plan":false,"input_schema":{},"output_schema":{}
            }))
            .unwrap();
            let catalog = Signal::new(vec![item.clone()]);
            let live = Signal::new(Live::default());
            let memory = memory::Memory::new();
            let mut clock = Signal::new(Heartbeat::default());
            let (page, mut reads) = ReactiveContext::new();
            let (badge, mut ticks) = ReactiveContext::new();
            page.run_in(|| {
                let _catalog = catalog.read();
                let _live = live.read();
            });
            badge.run_in(|| {
                let _heartbeat = clock.read();
            });
            publish_catalog(memory, catalog, live, vec![item.clone()]);
            clock.write().advance();
            assert_eq!(ticks.next().now_or_never(), Some(Some(())));
            assert_eq!(reads.next().now_or_never(), None);
            assert_eq!(clock.peek().count, 1);
            assert!(clock.peek().at.is_some());
            item.output_schema = serde_json::json!({"type":"array"});
            publish_catalog(memory, catalog, live, vec![item]);
            assert_eq!(reads.next().now_or_never(), Some(Some(())));
            assert_eq!(catalog.peek()[0].output_schema["type"], "array");
            publish_catalog(memory, catalog, live, Vec::new());
            assert!(catalog.peek().is_empty());
            rsx! {}
        }
        VirtualDom::new(probe).rebuild_in_place();
    }

    #[test]
    fn address_refreshes_once_a_minute_and_immediately_after_regaining_access() {
        let mut schedule = JoinRefresh::default();
        for _ in 0..2 {
            assert!(schedule.due(true));
            for _ in 0..3 {
                assert!(!schedule.due(true));
            }
        }
        assert!(schedule.due(true));
        assert!(!schedule.due(false));
        assert!(schedule.due(true));
    }

    #[test]
    fn replay_ignores_duplicates_caps_history_and_forgets_revoked_topics() {
        let mut live = Live::default();
        for cursor in 1..100 {
            live.record("role.create", cursor, Timestamp::now());
        }
        live.record("role.create", 2, Timestamp::now());
        assert_eq!(live.latest.events.len(), HISTORY);
        assert_eq!(live.latest.events.first_key_value().unwrap().0, &50);
        live.record("group.scale", 100, Timestamp::now());
        live.retain(&["group.scale".to_string()]);
        assert_eq!(live.latest.events.len(), 1);
        assert_eq!(live.latest.occurred.len(), 1);
        live.disconnected("group.scale", ErrorCode::Forbidden);
        assert!(live.latest.events.is_empty() && live.latest.occurred.is_empty());
    }

    #[test]
    fn a_restored_history_can_resume_at_a_lower_cursor() {
        let mut live = Live::default();
        live.record("group.scale", 10, Timestamp::now());
        live.disconnected("group.scale", ErrorCode::Unavailable);
        assert_eq!(live.positions["group.scale"], 10);
        live.disconnected("group.scale", ErrorCode::Conflict);
        live.record("group.scale", 2, Timestamp::now());
        assert_eq!(live.positions["group.scale"], 2);
        assert_eq!(live.latest.events.len(), 1);
        assert_eq!(live.latest.events[&2], "group.scale");
    }

    #[test]
    fn a_press_waits_for_the_first_answer_only_until_its_deadline() {
        fn probe() -> Element {
            use futures_util::FutureExt;
            let mut live = Signal::new(Live::default());
            let mut pending = std::pin::pin!(wait_for_first(live, std::future::pending()));
            assert!(pending.as_mut().now_or_never().is_none());
            assert_eq!(
                wait_for_first(live, std::future::ready(())).now_or_never(),
                Some(false)
            );
            live.set(Live::discovered());
            assert_eq!(pending.now_or_never(), Some(true));
            live.write()
                .unavailable(ErrorCode::Unavailable, Timestamp::now());
            assert_eq!(
                wait_for_first(live, std::future::pending()).now_or_never(),
                Some(false)
            );
            live.write().reconnect();
            assert_eq!(
                wait_for_first(live, std::future::pending()).now_or_never(),
                Some(false)
            );
            rsx! {}
        }
        VirtualDom::new(probe).rebuild_in_place();
    }

    #[test]
    fn new_topics_are_quiet_and_only_an_actual_failure_has_an_age() {
        let mut live = Live::default();
        live.refresh();
        let home = ["group.scale".to_string()];
        assert!(live.connection(&home).is_connected());
        assert_eq!(live.failure_since(&home), None);
        live.disconnected("group.scale", ErrorCode::Unavailable);
        let failed = live.failure_since(&home);
        assert!(failed.is_some());
        live.refresh();
        assert_eq!(live.failure_since(&home), failed);
        assert_eq!(live.failure_since(&[]), None);
        live.retain(&[]);
        assert!(live.connection(&home).is_connected());
    }

    #[test]
    fn failure_after_a_sample_keeps_its_time_until_recovery() {
        let mut live = Live::default();
        live.refresh();
        let sample = live.latest.updated.clone();
        live.unavailable(ErrorCode::RateLimited, Timestamp::now());
        assert!(live.throttled);
        assert!(!live.updates_available());
        assert!(!live.connection(&[]).is_connected());
        assert_eq!(live.latest.updated, sample);
        live.reconnect();
        live.refresh();
        assert!(!live.throttled);
        assert!(live.connection(&[]).is_connected());
        assert!(live.updates_available());
        live.disconnected("group.scale", ErrorCode::Unavailable);
        assert!(!live.updates_available());
    }
}
