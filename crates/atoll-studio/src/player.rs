//! A single network-scoped presence lookup. Never place the name or reference
//! in a route, browser storage, or a request URL.

use atoll_client::Client;
use atoll_types::{
    ApiError, CallRequest, ErrorCode,
    players::{PlayerRef, Session},
};
use atoll_ui::{
    Alert, AlertTone, Button, ButtonVariant, Card, Divider, Glyph, KeyValue, ReadState, Skeleton,
    Status, StatusPill, Tag, TagTone, TextField,
};
use dioxus::prelude::*;
use serde_json::json;

#[derive(Clone, Default, PartialEq)]
struct Presence {
    reference: Option<PlayerRef>,
    session: ReadState<Session>,
    updated: String,
}

impl Presence {
    fn failed(&mut self, code: ErrorCode) {
        self.session = match (code, &self.session) {
            (ErrorCode::NotFound, _) => ReadState::Empty,
            (ErrorCode::Forbidden, _) => ReadState::Failed {
                message: "You no longer have permission to view this session.".into(),
            },
            (_, ReadState::Ready(data) | ReadState::Stale { data, .. }) => ReadState::Stale {
                data: data.clone(),
                last_updated: self.updated.clone(),
            },
            _ => ReadState::Failed {
                message: "Could not check the session. Retry the lookup.".into(),
            },
        };
    }
}

async fn latest(client: &Client, reference: PlayerRef) -> Result<Option<Session>, ApiError> {
    let mut call = CallRequest {
        input: json!({ "reference": reference }),
        ..Default::default()
    };
    let mut latest = None;
    // The registry appends the active epoch after all closed epochs. Commit
    // only a complete read so a failed page can never imply a disconnect.
    loop {
        let page = client
            .invoke::<Vec<Session>>("player.sessions", &call)
            .await?;
        latest = page.output.into_iter().next_back().or(latest);
        let Some(next) = page.next_cursor else {
            return Ok(latest);
        };
        if call.cursor.as_ref() == Some(&next) {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "Repeated session cursor",
            ));
        }
        call.cursor = Some(next);
    }
}

// Unmounting this child cancels the timer and any in-flight request. The
// parent keeps the last confirmed sample and pinned reference through pause.
#[component]
fn Poll(
    client: Signal<Client>,
    name: String,
    mut presence: Signal<Presence>,
    on_expired: EventHandler<()>,
) -> Element {
    use_future(move || {
        let name = name.clone();
        async move {
            loop {
                let client = client();
                let result = async {
                    let pinned = presence.peek().reference;
                    let reference = match pinned {
                        Some(reference) => reference,
                        None => {
                            let found = client
                                .read::<PlayerRef>("player.lookup", &json!({"name": name}))
                                .await?;
                            presence.write().reference = Some(found.output);
                            found.output
                        }
                    };
                    latest(&client, reference).await
                }
                .await;
                match result {
                    Ok(session) => {
                        let mut reading = presence.write();
                        reading.session = session.map_or(ReadState::Empty, ReadState::Ready);
                        reading.updated = crate::live::now();
                    }
                    Err(error) if error.code == ErrorCode::Unauthorized => {
                        on_expired.call(());
                        return;
                    }
                    Err(error) => {
                        presence.write().failed(error.code);
                        if error.code == ErrorCode::Forbidden {
                            return;
                        }
                    }
                }
                crate::live::interval().await;
            }
        }
    });
    rsx! {}
}

#[component]
pub(super) fn PlayerLookup(
    client: Signal<Client>,
    paused: bool,
    on_expired: EventHandler<()>,
) -> Element {
    let mut name = use_signal(String::new);
    let mut presence = use_signal(Presence::default);
    let mut attempt = use_signal(|| 0u64);
    let mut active = use_signal(|| false);
    let searching = active();
    let loading = searching && matches!(presence.read().session, ReadState::Loading);
    rsx! {
        Card { title: "Player session", tag: rsx! { Tag { label: "Presence", tone: TagTone::Blue } },
            div { class: "ui-stack",
                form { class: "ui-row studio-player-search", aria_label: "Player lookup",
                    method: "post", autocomplete: "off",
                    onsubmit: move |event| {
                        event.prevent_default();
                        if !paused && !loading && !name.peek().trim().is_empty() {
                            attempt += 1;
                            active.set(true);
                        }
                    },
                    TextField { label: "Current player name", id: "player-name", required: true,
                        autocomplete: "off", value: name(), disabled: paused, icon: Glyph::Players,
                        hint: "Checks the selected player every 15 seconds while live.",
                        on_edit: move |value| {
                            name.set(value);
                            active.set(false);
                            presence.set(Presence::default());
                        } }
                    Button { label: if searching { "Refresh session" } else { "Look up player" },
                        icon: if searching { Glyph::Retry } else { Glyph::Search },
                        variant: ButtonVariant::Primary, submit: true,
                        disabled: paused || loading || name.read().trim().is_empty(),
                        described_by: paused.then(|| "player-paused".to_owned()) }
                }
                if paused { p { class: "ui-pane-meta", id: "player-paused", "Resume updates to check player sessions." } }
                if searching {
                    if !paused {
                        for id in [attempt()] {
                            Poll { key: "{id}", client, name: name().trim().to_owned(), presence, on_expired }
                        }
                    }
                    Divider { decorative: true }
                    Reading { presence: presence(), paused }
                }
            }
        }
    }
}

#[component]
fn Reading(presence: Presence, paused: bool) -> Element {
    let stale = paused || matches!(presence.session, ReadState::Stale { .. });
    match presence.session {
        ReadState::Loading => rsx! {
            div { aria_busy: "true", Skeleton {} span { class: "ui-sr-only", "Checking player session" } }
        },
        ReadState::Failed { message } => rsx! {
            Alert { title: "Session unavailable", tone: AlertTone::Danger, body: message }
        },
        ReadState::Empty => rsx! {
            p { role: "status",
                if presence.reference.is_some() { "No retained sessions for this player." }
                else { "No player found with that name in this network." }
            }
        },
        ReadState::Ready(session) | ReadState::Stale { data: session, .. } => rsx! {
            div { class: "ui-stack",
                div { class: "ui-row",
                    span { role: "status",
                        if stale { StatusPill { status: Status::Stale } }
                        else if session.ended_at.is_some() { StatusPill { status: Status::Offline, label: "Session ended" } }
                        else { StatusPill { status: Status::Healthy, label: "Active session" } }
                    }
                    span { class: "ui-pane-meta", "Last updated {presence.updated}" }
                }
                KeyValue { items: vec![
                    ("Last confirmed world".into(), session.destination.world),
                    ("Backend".into(), session.destination.backend.to_string()),
                    ("World confirmed".into(), session.world_confirmed_at.to_string()),
                ] }
                if let Some(ended) = session.ended_at { p { "Session ended " time { datetime: "{ended}", "{ended}" } } }
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_types::{
        InstanceId, Timestamp,
        players::{Destination, SessionEpoch},
    };

    fn sample(ended: bool) -> Presence {
        let t: Timestamp = "2026-01-02T03:04:05Z".parse().unwrap();
        Presence {
            reference: Some(PlayerRef::generate()),
            session: ReadState::Ready(Session {
                epoch: SessionEpoch::generate(),
                destination: Destination {
                    proxy: InstanceId::generate(),
                    backend: InstanceId::generate(),
                    world: "spawn".into(),
                },
                proxy_confirmed_at: t,
                backend_confirmed_at: t,
                world_confirmed_at: t,
                started_at: t,
                ended_at: ended.then_some(t),
            }),
            updated: "03:04 UTC".into(),
        }
    }

    fn render(presence: Presence, paused: bool) -> String {
        dioxus::ssr::render_element(rsx! { Reading { presence, paused } })
    }

    #[test]
    fn paused_lookup_explains_why_the_named_form_is_unavailable() {
        let mut dom = VirtualDom::new(|| {
            let client = use_signal(|| Client::new("http://localhost").unwrap());
            rsx! { PlayerLookup { client, paused: true, on_expired: |_| {} } }
        });
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        for fragment in [
            "ui-tag-blue",
            "aria-label=\"Player lookup\"",
            "for=\"player-name\"",
            "autocomplete=\"off\"",
            "Look up player",
            "aria-describedby=\"player-paused\"",
            "id=\"player-paused\"",
            "Resume updates to check player sessions.",
        ] {
            assert!(html.contains(fragment), "missing {fragment}");
        }
        assert!(
            html.split_once("<button")
                .unwrap()
                .1
                .split_once('>')
                .unwrap()
                .0
                .contains("disabled")
        );
    }

    #[test]
    fn only_a_confirmed_running_session_is_shown_as_active() {
        assert!(render(sample(false), false).contains("Active session"));
        assert!(render(sample(true), false).contains("Session ended"));
        let html = render(sample(false), true);
        assert!(html.contains("Stale") && html.contains("spawn"));
        assert!(html.contains("ui-key-value") && html.contains("World confirmed"));
        assert!(!html.contains("Active session"));
    }

    #[test]
    fn retryable_failure_preserves_location_but_denial_removes_it() {
        let mut presence = sample(false);
        presence.failed(ErrorCode::Unavailable);
        let html = render(presence.clone(), false);
        assert!(html.contains("Stale") && html.contains("spawn") && html.contains("03:04 UTC"));
        presence.failed(ErrorCode::Forbidden);
        let denied = render(presence, false);
        assert!(!denied.contains("spawn"));
        assert!(denied.contains("role=\"alert\"") && denied.contains("ui-alert"));
        let mut missing = Presence::default();
        missing.failed(ErrorCode::NotFound);
        assert!(render(missing, false).contains("No player found"));
    }
}
