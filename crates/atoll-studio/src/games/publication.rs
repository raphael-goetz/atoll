//! The plan decides whether submitting the draft will publish it. Its entry
//! counts cover the entire release, so only the draft diff can say what else
//! the person would publish alongside this game.
use std::collections::BTreeMap;

use atoll_client::Client;
use atoll_types::ApiError;
use serde_json::{Value, json};

use crate::{instances::read, kraken};

/// The dialog names the other entries, so this sentence would say it twice.
pub(super) const WHOLE_DRAFT: &str =
    "Every entry of the draft is published, not only the game's own.";

#[derive(Clone)]
pub(super) struct Publication {
    pub review: bool,
    pub extra: Option<String>,
}

impl Publication {
    pub(super) async fn load(
        client: &Client,
        key: &str,
        changes: &Value,
    ) -> Result<Self, ApiError> {
        let input = json!({"draft_id":changes["draft_id"]});
        let review = match changes["release"]["review"]["required_approvals"].as_u64() {
            Some(approvals) => approvals > 0,
            // A previously submitted draft has no new submission in the plan.
            None => {
                let draft: Value = read(client, "kraken.draft.get", &input).await?;
                draft["status"] != "approved"
            }
        };
        let rows = kraken::collect(client, "kraken.draft.diff", input).await?;
        Ok(Self {
            review,
            extra: other_changes(key, &rows),
        })
    }

    pub(super) fn action(&self) -> &'static str {
        if self.review {
            "Send for review"
        } else {
            "Publish"
        }
    }

    /// Inside an update the yes also opens the version.
    pub(super) fn on_the_way(&self) -> (&'static str, Vec<String>) {
        if self.review {
            return (self.action(), self.sentences());
        }
        let mut lines = self.sentences();
        lines[0] = "Publish this version and open it to players.".into();
        ("Publish and open", lines)
    }

    pub(super) fn sentences(&self) -> Vec<String> {
        let mut lines = vec![if self.review {
            "A reviewer must approve the tested changes before publication.".to_string()
        } else {
            "Publish the tested changes. Opening the game to players is a separate step."
                .to_string()
        }];
        if let Some(extra) = &self.extra {
            lines.push(if self.review {
                format!("The review also covers {extra}.")
            } else {
                format!("This also publishes {extra}.")
            });
        }
        lines
    }
}

fn other_changes(key: &str, rows: &[Value]) -> Option<String> {
    let own = format!("games:{key}/");
    let mut groups = BTreeMap::<&str, usize>::new();
    for row in rows {
        let entry = if row["after"].is_object() {
            &row["after"]
        } else {
            &row["before"]
        };
        if entry["key"]
            .as_str()
            .is_some_and(|path| path.starts_with(&own))
        {
            continue;
        }
        let kind = entry["schema"].as_str().unwrap_or_default();
        *groups.entry(kind).or_default() += 1;
    }
    let parts = groups
        .into_iter()
        .map(|(kind, n)| {
            let noun = kraken::counted_kind(kind, n);
            format!("{n} changed {noun}")
        })
        .collect::<Vec<_>>();
    (!parts.is_empty()).then(|| parts.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_other_changes_are_named_in_the_correct_publication_step() {
        let mut rows = vec![json!({"after":{"key":"games:hill/map","schema":"atoll.map"}})];
        assert_eq!(other_changes("hill", &rows), None);
        rows.push(json!({"after":{"key":"games:hills/item/red","schema":"atoll.item"}}));
        rows.push(json!({"before":{"key":"beach:coral","schema":"atoll.item"},"after":null}));
        let mut publication = Publication {
            review: false,
            extra: other_changes("hill", &rows),
        };
        let lines = publication.sentences();
        assert_eq!(lines[1], "This also publishes 2 changed items.");
        assert!(!lines[0].contains("review"));
        let (action, lines) = publication.on_the_way();
        assert_eq!(action, "Publish and open");
        assert_eq!(
            lines,
            [
                "Publish this version and open it to players.",
                "This also publishes 2 changed items."
            ]
        );
        publication.review = true;
        assert_eq!(publication.on_the_way().0, "Send for review");
        let lines = publication.sentences();
        assert!(lines[0].contains("reviewer"));
        assert_eq!(lines[1], "The review also covers 2 changed items.");
    }
}
