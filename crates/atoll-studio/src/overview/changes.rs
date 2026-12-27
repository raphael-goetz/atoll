//! Public activity summaries. Audit targets are intentionally opaque. Don't
//! guess the actor from the most recent sign-in, or a target from the latest
//! version of a game. Events without audit access carry no actor at all.

use atoll_client::Client;
use atoll_types::{
    ApiError, CallRequest, Cursor, ErrorCode, Mode, NetworkId, Page, Risk, Timestamp,
};
use atoll_ui::{
    Button, Sheet,
    page::{Ago, Trouble, Waiting},
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::json;

use super::data::Account;

#[derive(Deserialize)]
struct Change {
    timestamp: Timestamp,
    operation: String,
    actor: String,
    kind: String,
    metadata: Metadata,
}

#[derive(Deserialize)]
struct Metadata {
    risk: Option<Risk>,
    plan_id: Option<String>,
    request: Option<Request>,
}

#[derive(Deserialize)]
struct Request {
    mode: Mode,
}

impl Change {
    fn committed(&self) -> bool {
        self.metadata.plan_id.is_some()
            && self
                .metadata
                .request
                .as_ref()
                .is_none_or(|request| request.mode == Mode::Apply)
            && matches!(
                self.metadata.risk,
                Some(Risk::Write | Risk::Production | Risk::Destructive)
            )
            && !matches!(
                self.operation.as_str(),
                "auth.login"
                    | "auth.logout"
                    | "node.heartbeat"
                    | "node.report"
                    | "node.results"
                    | "node.live"
                    | "group.reconcile"
                    | "group.rollout.advance"
            )
    }

    fn sentence(&self, accounts: &[Account]) -> String {
        let actor = match self.kind.as_str() {
            "staff" => accounts
                .iter()
                .find(|a| a.id.to_string() == self.actor)
                .map_or("A team member", |a| a.display_name.as_str()),
            "agent" => "An automated assistant",
            "api" => "An API client",
            "node" => "A machine",
            "server" => "A server",
            _ => "Atoll",
        };
        format!("{actor} {}", action(&self.operation))
    }
}

pub(super) fn action(name: &str) -> &'static str {
    match name {
        "game.publish" => "published a game",
        "game.launch" => "opened a game to players",
        "game.deploy" => "updated a test server",
        "game.test" => "started a game test",
        "game.scaffold" => "saved a game",
        "game.rollback" => "restored a game version",
        "template.create" => "added a server template",
        "group.create" => "added a server",
        "group.scale" => "changed how many servers run",
        "group.scaling.set" => "changed when servers start",
        "instance.stop" => "stopped a server",
        "instance.drain" => "closed a server to new players",
        "group.rollout.begin" => "started a server update",
        "group.rollout.rollback" => "reverted a server update",
        "routing.policy.publish" => "changed where players join",
        "queue.settings.set" => "changed how players wait",
        "role.create" => "created a role",
        "role.assign" => "changed a team member’s rights",
        "account.create" => "added a team member",
        "account.disable" => "disabled a team account",
        "kraken.review.approve" => "approved a change",
        "kraken.review.request" => "asked for a review",
        "kraken.release.publish" => "published content",
        "kraken.release.promote" => "submitted content for publication",
        "support.reply" => "answered a player",
        "support.resolve" => "resolved a support request",
        _ => match name.split('.').next() {
            Some("game") => "updated a game",
            Some("group" | "template" | "instance") => "updated a server",
            Some("map") => "updated a map",
            Some("kraken") => "updated content",
            Some("moderation") => "updated a moderation case",
            Some("support") => "updated a support request",
            Some("backup") => "managed backups",
            Some("token") => "updated access tokens",
            Some("role" | "account") => "changed team settings",
            _ => "changed network settings",
        },
    }
}

async fn page(
    client: &Client,
    network: Option<NetworkId>,
    cursor: Option<Cursor>,
) -> Result<Page<Change>, ApiError> {
    let scope = network
        .map(|id| format!("network:{id}"))
        .unwrap_or_else(|| "local".into());
    let mut request = CallRequest {
        input: json!({"scope": scope, "outcome": "success", "limit": 50}),
        cursor,
        ..Default::default()
    };
    let mut changes = vec![];
    // Sparse searches have continuations even for empty pages. Bound the
    // work on busy installations where automated calls dominate the audit.
    for _ in 0..4 {
        let page = client
            .invoke::<Page<Change>>("audit.query", &request)
            .await?;
        changes.extend(page.output.items.into_iter().filter(Change::committed));
        if page.next_cursor.is_some() && page.next_cursor == request.cursor {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "The list of changes stopped updating.",
            ));
        }
        request.cursor = page.next_cursor;
        if changes.len() >= 5 || request.cursor.is_none() {
            break;
        }
    }
    Ok(Page {
        items: changes,
        next_cursor: request.cursor,
    })
}

// The audit grant is installation-wide. Keep the network filter even when
// the workspace automatically selects its only network.
#[component]
pub(super) fn History(can_name: bool) -> Element {
    let mut open = use_signal(|| false);
    let link_id = "home-all-changes";
    rsx! {
        a { class: "ui-page-link", id: link_id, href: "#home-history",
            aria_haspopup: "dialog", onclick: move |event| { event.prevent_default(); open.set(true); },
            "All changes"
        }
        if open() {
            Sheet { id: "home-history", title: "All changes", on_dismiss: move |_| open.set(false),
                Pages { can_name }
            }
        }
    }
}

#[component]
fn Pages(can_name: bool) -> Element {
    let session = use_context::<crate::workspace::Session>();
    let installation = use_hook(crate::origin_client);
    // Actor names are optional and have a separate permission. A failure
    // here must not conceal the history or block paging through it.
    let directory = installation.clone();
    let accounts = use_resource(move || {
        let client = directory.clone();
        async move {
            if can_name && let Some(client) = client {
                crate::live::wait_until_visible().await;
                match crate::control::list::<Account>(&client, "account.list", json!({})).await {
                    Ok(names) => return names,
                    Err(error) if error.code == ErrorCode::Unauthorized => session.expired.call(()),
                    Err(_) => {}
                }
            }
            Vec::new()
        }
    });
    let names = accounts.read();
    let actors = names.as_deref().unwrap_or_default();
    let mut history = use_signal(Vec::<Cursor>::new);
    let mut results = use_resource(move || {
        let client = installation.clone();
        async move {
            let client = client
                .ok_or_else(|| ApiError::new(ErrorCode::Unavailable, "Can’t reach Atoll."))?;
            let cursor = history.read().last().cloned();
            crate::live::wait_until_visible().await;
            let result = page(&client, session.network, cursor).await;
            if matches!(&result, Err(error) if error.code == ErrorCode::Unauthorized) {
                session.expired.call(());
            }
            result
        }
    });
    let view = results.read();
    let loading = results.pending();
    rsx! {
        if loading {
            Waiting { what: "changes" }
        } else {
            match view.as_ref() {
                Some(Ok(page)) => rsx! {
                    if page.items.is_empty() {
                        p { "No changes in this part of the history." }
                    }
                    for change in &page.items {
                        div { class: "home-change",
                            span { {change.sentence(actors)} }
                            Ago { at: change.timestamp.to_string() }
                        }
                    }
                    div { class: "ui-page-actions",
                        if !history.read().is_empty() {
                            Button { label: "Newer changes", on_press: move |_| { history.write().pop(); } }
                        }
                        if let Some(next) = page.next_cursor.clone() {
                            Button { label: "Older changes", on_press: move |_| history.write().push(next.clone()) }
                        }
                    }
                },
                Some(Err(error)) => rsx! {
                    Trouble { title: "Can’t read changes", body: crate::words::error(error.code),
                        on_retry: move |_| results.restart() }
                },
                None => rsx! { Waiting { what: "changes" } },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_types::AccountId;

    #[test]
    fn only_a_successful_apply_can_describe_an_actors_change() {
        let actor = AccountId::generate();
        let account: Account = serde_json::from_value(json!({
            "id":actor,"display_name":"Owner","state":"active","assignments":[]
        }))
        .unwrap();
        let mut row = json!({
            "timestamp":Timestamp::now(), "kind":"staff", "actor":actor, "operation":"game.publish",
            "metadata":{"risk":"production","plan_id":"plan","request":{"mode":"plan"}}
        });
        let preview: Change = serde_json::from_value(row.clone()).unwrap();
        assert!(!preview.committed());
        row["metadata"]["request"]["mode"] = json!("apply");
        let applied: Change = serde_json::from_value(row).unwrap();
        assert!(applied.committed());
        assert_eq!(applied.sentence(&[account]), "Owner published a game");
        assert_eq!(applied.sentence(&[]), "A team member published a game");
    }
}
