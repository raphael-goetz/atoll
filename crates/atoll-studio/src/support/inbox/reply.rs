//! Sending is the staff member's confirmation. The server requires ownership
//! before it will even plan a reply, and verifies it again when sending.
use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode, OperationId, TicketId};
use atoll_ui::{Button, ButtonVariant, Glyph, TextArea};
use dioxus::prelude::*;
use serde_json::json;

use super::{REPLY, State, Thread, Ticket, apply, input, refused};

pub(super) const LIMIT: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Path {
    ClaimFirst,
    Owned,
}

pub(super) fn path(thread: &Thread, answers: bool) -> Option<Path> {
    if !answers {
        return None;
    }
    let offered = |action: &str| thread.actions.iter().any(|a| a == action);
    if offered("reply") {
        Some(Path::Owned)
    } else if thread.ticket.assignee.is_none()
        && matches!(thread.ticket.state, State::Unassigned | State::Escalated)
        && offered("claim")
    {
        Some(Path::ClaimFirst)
    } else {
        None
    }
}

#[derive(serde::Deserialize)]
struct Receipt {
    ticket: TicketId,
    seq: u64,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Outcome {
    Queued,
    EarlierVersion,
}

/// Reusing a key acknowledges the original message even when the text
/// changed. Check its exact sequence before clearing an edited draft.
async fn deliver(
    client: Client,
    id: TicketId,
    key: OperationId,
    body: &str,
    retry: bool,
) -> Result<Outcome, ApiError> {
    let reply = json!({"id":id, "key":key, "body":body});
    let plan = client.plan(REPLY, &reply).await?;
    let sent = client
        .clone()
        .confirm(&plan.digest)
        .apply::<Receipt>(REPLY, &reply, plan.plan_id, None)
        .await?
        .output;
    let missing = || ApiError::new(ErrorCode::Unavailable, "Couldn’t verify the stored reply.");
    if sent.ticket != id {
        return Err(missing());
    }
    if retry {
        let before = sent.seq.checked_add(1).ok_or_else(missing)?;
        let thread = client
            .read::<Thread>("support.get", &json!({"id":id, "before":before,"limit":1}))
            .await?
            .output;
        let stored = thread
            .messages
            .iter()
            .find(|line| line.seq == sent.seq)
            .ok_or_else(missing)?;
        if stored.body != body {
            return Ok(Outcome::EarlierVersion);
        }
    }
    Ok(Outcome::Queued)
}

/// Keep the same network client, ticket and deduplication key throughout.
/// A lost claim race must stop before any reply is sent. A later failure
/// keeps the draft and the claim, so the owner can safely retry the reply.
pub(super) async fn send(
    client: Client,
    ticket: &Ticket,
    path: Path,
    key: OperationId,
    body: &str,
    retry: bool,
) -> Result<Outcome, String> {
    if path == Path::ClaimFirst {
        apply(client.clone(), "support.claim", input(ticket, "claim", ""))
            .await
            .map_err(|error| format!("Your reply wasn’t sent. {}", refused(&error)))?;
    }
    deliver(client, ticket.id, key, body, retry)
        .await
        .map_err(|error| {
            let progress = match path {
                Path::ClaimFirst => "You have this conversation now. Your reply wasn’t confirmed.",
                Path::Owned => "Your reply wasn’t confirmed.",
            };
            let guidance = match error.code {
                ErrorCode::InvalidInput => {
                    "Remove formatting or direction changes and send plain text.".into()
                }
                _ => refused(&error),
            };
            format!("{progress} {guidance}")
        })
}

#[component]
pub(super) fn Answer(
    value: String,
    pending: bool,
    suspended: bool,
    blocked: Option<String>,
    error: Option<String>,
    on_edit: EventHandler<String>,
    on_send: EventHandler<String>,
) -> Element {
    let length = value.encode_utf16().count();
    let locked = suspended || blocked.is_some();
    // A claim can change while we type. Keep the draft editable so it can
    // be cleared, but never let a blocked conversation send it.
    let disabled = suspended || (blocked.is_some() && value.is_empty());
    let can_send = !pending && !locked && length <= LIMIT && !value.trim().is_empty();
    let draft = value.clone();
    let send = move |()| {
        if can_send {
            on_send.call(draft.clone());
        }
    };
    let enter = send.clone();
    rsx! {
        div { class: "ui-composer ui-stack", role: "group", aria_label: "Reply",
            div {
                onkeydown: move |event| {
                    if event.default_action_enabled() && event.key() == Key::Enter
                        && event.modifiers().is_empty() && !event.is_composing()
                    {
                        event.prevent_default();
                        event.stop_propagation();
                        if !event.is_auto_repeating() { enter(()); }
                    }
                },
                TextArea {
                    id: "support-reply", label: "Reply", value, rows: 2, max_length: LIMIT,
                    counter: length >= 900, disabled, read_only: pending, on_edit,
                    placeholder: "Write a reply…", error,
                    hint: blocked.unwrap_or_else(|| "Enter sends. Shift+Enter adds a line.".into()),
                }
            }
            div { class: "ui-row ui-composer-tools",
                Button { id: "support-reply-send", label: "Send", variant: ButtonVariant::Game,
                    icon: Glyph::ArrowRight, disabled: !pending && !can_send,
                    described_by: "support-reply-hint", pending: pending.then(|| "Sending".to_owned()),
                    on_press: send }
            }
        }
    }
}

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod tests {
    use super::*;
    use crate::route_tests::{member, sample_network, serve_raw};
    use atoll_api::Limits;
    use atoll_moderation::support;
    use atoll_store::{Storage, Store};
    use atoll_types::{Scope, TicketId, Timestamp, players::PlayerRef};

    #[test]
    fn a_lost_claim_allows_clearing_the_draft_but_not_sending_it() {
        use crate::route_tests::{interact, ready};
        let mut dom = VirtualDom::new(|| {
            let mut draft = use_signal(|| "Checking now".to_owned());
            rsx! {
                Answer { value: draft(), pending: false, suspended: false,
                    blocked: "Another operator has this conversation".to_owned(),
                    on_edit: move |text| draft.set(text), on_send: |_| {} }
            }
        });
        dom.rebuild_in_place();
        let page = dioxus::ssr::render(&dom);
        assert!(ready(&page, "support-reply"));
        assert!(!ready(&page, "support-reply-send"));
        interact(&mut dom, "support-reply", Some(""));
        let cleared = dioxus::ssr::render(&dom);
        assert!(!cleared.contains("Checking now"));
        assert!(!ready(&cleared, "support-reply"));
    }

    #[test]
    fn reply_counter_uses_the_same_units_as_the_field_limit() {
        fn render(text: String) -> String {
            let mut dom = VirtualDom::new_with_props(
                |value: String| {
                    rsx! {
                        Answer { value, pending: false, suspended: false, on_edit: |_| {}, on_send: |_| {} }
                    }
                },
                text,
            );
            dom.rebuild_in_place();
            dioxus::ssr::render(&dom)
        }
        let short = render("a".repeat(899));
        assert!(!short.contains("characters"));
        assert!(short.contains("Enter sends."));
        let long = render(format!("{}🌊", "a".repeat(898)));
        assert!(long.contains("900 / 1024 characters"));
    }

    async fn get(client: &Client, id: TicketId) -> Thread {
        client
            .read::<Thread>("support.get", &json!({"id":id, "limit":20}))
            .await
            .unwrap()
            .output
    }

    #[tokio::test]
    async fn a_failed_reply_keeps_ownership_and_a_lost_claim_never_answers() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(tmp.path()).unwrap();
        let (owner, server, base, _) = serve_raw(&store, Limits::default()).await;
        let network = sample_network(&owner, &store).await;
        let other = member(&owner, &store, &base, network, "supporter")
            .await
            .with_scope(Scope::Network(network));
        let owner = owner.with_scope(Scope::Network(network));
        let id = store
            .write(|tx| {
                let sent = support::send(
                    tx,
                    network,
                    PlayerRef::generate(),
                    OperationId::generate(),
                    "Can you help?",
                    support::Via::Game,
                    Timestamp::now(),
                )?;
                Ok(sent.ticket)
            })
            .unwrap();
        let initial = get(&owner, id).await;
        let stale = get(&other, id).await;
        let route = path(&initial, true).unwrap();
        assert_eq!(route, Path::ClaimFirst);
        assert_eq!(path(&stale, true), Some(route));
        // The game does not accept a formatting code, after a valid claim.
        let message = send(
            owner.clone(),
            &initial.ticket,
            route,
            OperationId::generate(),
            "§aHi",
            false,
        )
        .await
        .unwrap_err();
        assert!(message.contains("You have this conversation now"));
        let message = send(
            other.clone(),
            &stale.ticket,
            route,
            OperationId::generate(),
            "Other reply",
            false,
        )
        .await
        .unwrap_err();
        assert!(message.contains("wasn’t sent"));
        let claimed = get(&owner, id).await;
        assert_eq!(path(&claimed, true), Some(Path::Owned));
        assert_eq!(path(&get(&other, id).await, true), None);
        assert_eq!(claimed.messages.len(), 1);
        let key = OperationId::generate();
        // Treat the first receipt as lost. Edits are checked with the same
        // key and cannot silently post another message or discard the draft.
        send(
            owner.clone(),
            &claimed.ticket,
            Path::Owned,
            key,
            "Yes",
            false,
        )
        .await
        .unwrap();
        let reply = send(
            owner.clone(),
            &claimed.ticket,
            Path::Owned,
            key,
            "Yes, tomorrow",
            true,
        )
        .await
        .unwrap();
        assert_eq!(reply, Outcome::EarlierVersion);
        let same = send(
            owner.clone(),
            &claimed.ticket,
            Path::Owned,
            key,
            "Yes",
            true,
        )
        .await
        .unwrap();
        assert_eq!(same, Outcome::Queued);
        let delivered = get(&owner, id).await;
        assert_eq!(delivered.messages.len(), 2);
        assert_eq!(delivered.messages[1].body, "Yes");
        server.abort();
    }
}
