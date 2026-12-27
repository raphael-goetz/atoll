//! Public activity summaries. Audit targets are intentionally opaque. Don't
//! guess the actor from the most recent sign-in, or a target from the latest
//! version of a game. Events without audit access carry no actor at all.

use atoll_client::Client;
use atoll_types::{ApiError, CallRequest, Mode, NetworkId, Page, Risk, Timestamp};
use serde::Deserialize;
use serde_json::json;

use super::data::Account;

#[derive(Deserialize)]
pub(super) struct Change {
    pub timestamp: Timestamp,
    pub operation: String,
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

    pub fn sentence(&self, accounts: &[Account]) -> String {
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

pub(super) async fn latest(
    client: &Client,
    network: Option<NetworkId>,
) -> Result<Vec<Change>, ApiError> {
    let scope = network
        .map(|id| format!("network:{id}"))
        .unwrap_or_else(|| "local".into());
    let mut request = CallRequest {
        input: json!({"scope": scope, "outcome": "success", "limit": 50}),
        ..Default::default()
    };
    let mut changes = vec![];
    // Sparse searches have continuations even for empty pages. Bound the
    // work on busy installations where automated calls dominate the audit.
    for _ in 0..4 {
        let page = client
            .invoke::<Page<Change>>("audit.query", &request)
            .await?;
        changes.extend(
            page.output
                .items
                .into_iter()
                .filter(Change::committed)
                .take(5 - changes.len()),
        );
        if changes.len() == 5 || page.next_cursor.is_none() || page.next_cursor == request.cursor {
            break;
        }
        request.cursor = page.next_cursor;
    }
    Ok(changes)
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
