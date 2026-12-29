//! A policy check can run once per candidate backend, even when the player
//! gets in. Only the socket that actually disconnects may request a code.

use std::{borrow::Cow, fmt};

use atoll_moderation::{appeals::web::Issuer, edge::EdgeDecision};
use atoll_types::{
    Timestamp,
    moderation::{SanctionId, SanctionKind},
    players::PlayerRef,
};

use super::UNVERIFIED;

/// A player-facing refusal. Diagnostics omit the text and all references.
pub struct Refusal {
    pub(super) message: String,
    // End of each ban's own line, verified viewer and matching decision.
    // A secondary address match is checked against the owner by the issuer.
    bans: Vec<(usize, PlayerRef, SanctionId)>,
}

impl fmt::Debug for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Refusal(..)")
    }
}

impl From<String> for Refusal {
    fn from(message: String) -> Self {
        Self {
            message,
            bans: vec![],
        }
    }
}

impl From<&str> for Refusal {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

impl Refusal {
    /// Plain text for an in-game refusal, without private appeal instructions.
    pub fn message(&self) -> &str {
        &self.message
    }

    pub(super) fn policy(decision: &EdgeDecision, viewer: Option<PlayerRef>) -> Self {
        let mut result = Self::from(String::new());
        let mut lines = decision
            .policy
            .effects
            .iter()
            .filter(|e| e.blocks || e.kind == SanctionKind::Warn)
            .peekable();
        if lines.peek().is_none() {
            return UNVERIFIED.into();
        }
        for (index, effect) in lines.enumerate() {
            if index != 0 {
                result.message.push('\n');
            }
            result.message.push_str(&effect.message);
            if effect.kind == SanctionKind::Ban
                && let Some(viewer) = viewer
            {
                result.bans.push((result.message.len(), viewer, effect.id));
            }
        }
        result
    }

    pub(crate) async fn disconnect_text(&self, issuer: Option<&Issuer>) -> Cow<'_, str> {
        let Some(issuer) = issuer.filter(|_| !self.bans.is_empty()).cloned() else {
            return self.message().into();
        };
        let bans = self.bans.clone();
        let mut text = self.message.clone();
        // The policy lock has been released. A failure to issue instructions
        // must never change the decision or erase the original reason.
        let rendered = tokio::task::spawn_blocking(move || {
            for (end, subject, id) in bans.into_iter().rev() {
                if let Ok(Some(note)) = issuer.issue(subject, id, Timestamp::now()) {
                    text.insert_str(end, &format!("\n{note}"));
                }
            }
            text
        })
        .await;
        rendered.map_or_else(|_| self.message().into(), Cow::Owned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_moderation::{
        decisions::{Change, Confirmation, NetworkPolicy, RoleLimits, commit, configure},
        edge::Status,
    };
    use atoll_store::{Storage, Store};
    use atoll_types::{
        AccountId, CaseId, NetworkId,
        moderation::{Effect, Explanation, PolicyDecision, SanctionScope},
        sanctions::Issue,
    };
    use std::time::Duration;

    #[tokio::test]
    async fn only_the_verified_banned_player_gets_instructions_and_only_at_disconnect() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let subject = PlayerRef::generate();
        let owner = AccountId::generate();
        let network = NetworkId::generate();
        let now = Timestamp::now();
        let issue = Issue {
            case_id: CaseId::generate(),
            subject,
            expected_revision: 0,
            reason: "Team only".into(),
            explanation: Explanation::plain("Not allowed"),
            scope: SanctionScope::Network,
            kind: SanctionKind::Ban,
            address: None,
            starts_at: now,
            expires_at: now.checked_add(Duration::from_secs(3600)),
        };
        let confirmation = Confirmation {
            requester: owner,
            reviewer: owner,
            permanent: false,
        };
        let id = store
            .write(|tx| {
                let policy = NetworkPolicy {
                    staff: [(owner, RoleLimits::network(2, 86400))].into(),
                    bindings: Default::default(),
                };
                configure(tx, network, &policy, 0)?;
                Ok(commit(tx, network, confirmation, Change::Issue(&issue), now)?.id)
            })
            .unwrap();
        let issuer = Issuer::new(store, network, [9; 32], "https://play.example.org".into());
        let decision = EdgeDecision {
            status: Status::Synchronized,
            unverified: false,
            policy: PolicyDecision {
                allowed: false,
                incomplete: false,
                effects: vec![
                    Effect {
                        id,
                        kind: SanctionKind::Ban,
                        message: "Not allowed".into(),
                        blocks: true,
                    },
                    Effect {
                        id: SanctionId::generate(),
                        kind: SanctionKind::Warn,
                        message: "Warning".into(),
                        blocks: false,
                    },
                ],
            },
        };
        let plain = "Not allowed\nWarning";
        for viewer in [None, Some(PlayerRef::generate())] {
            let refused = Refusal::policy(&decision, viewer);
            assert_eq!(refused.disconnect_text(Some(&issuer)).await, plain);
        }
        let refused = Refusal::policy(&decision, Some(subject));
        assert_eq!(refused.disconnect_text(None).await, plain);
        let text = refused.disconnect_text(Some(&issuer)).await;
        assert!(text.starts_with("Not allowed\nhttps://play.example.org/appeal\nCode: "));
        assert!(text.ends_with("\nWarning"));
        assert!(!text.contains("Team only"));
        assert_eq!(text, refused.disconnect_text(Some(&issuer)).await);
        assert_eq!(refused.message(), plain);
        assert_eq!(format!("{refused:?}"), "Refusal(..)");
    }
}
