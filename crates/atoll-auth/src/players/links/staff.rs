//! A character linked to a staff account acts for that account in game. The
//! link, confirmed for exactly this, and the live game session are the proof. No password, token or
//! interactive session is involved, so approvals and identity data stay out.

use std::collections::BTreeSet;

use atoll_ops::{
    Authority, Principal, PrincipalKind,
    build::MAPS_AUDIT,
    control::{NODE_ASSIGNMENTS, NODE_REPORT},
};
use atoll_store::{ReadTransaction, Storage, Store, WriteTx};
use atoll_types::{AccountId, ApiError, ErrorCode, NetworkId, PlayerId, TokenId, players::LinkId};
use uuid::Uuid;

use super::{Authenticator, Subject, accounts, denied, verified_account};
use crate::{AccountState, Scope};

/// Identity, privacy, access and audit administration need an interactive
/// session. So does naming the application that proves Discord accounts.
fn excluded(grant: &str) -> bool {
    ["players.", "privacy.", "auth.", "audit."]
        .iter()
        .any(|prefix| grant.starts_with(prefix))
        || matches!(
            grant,
            NODE_ASSIGNMENTS | NODE_REPORT | MAPS_AUDIT | "cms.audit" | "discord.manage"
        )
}

struct Linked {
    account: AccountId,
    generation: LinkId,
    grants: BTreeSet<String>,
}

fn linked(tx: &impl ReadTransaction, subject: Subject) -> Result<Linked, ApiError> {
    for link in accounts(tx, subject)? {
        // Refuses a link that the account's own row does not name exactly.
        let Some(id) = verified_account(tx, subject, &link)? else {
            continue;
        };
        // Links from before characters acted for accounts never asked for it.
        if !link.acts {
            return Err(denied());
        }
        let account = match crate::accounts::account(tx, id) {
            Ok(row) => row.value,
            Err(error) if error.code == ErrorCode::NotFound => return Err(denied()),
            Err(error) => return Err(error),
        };
        if account.state != AccountState::Active {
            return Err(denied());
        }
        let scope = Scope::Network(subject.network);
        let mut grants = crate::roles::grants(tx, &account.assignments, Some(&scope))?;
        grants.retain(|grant| !excluded(grant));
        return Ok(Linked {
            account: id,
            generation: link.generation,
            grants,
        });
    }
    Err(denied())
}

pub(super) struct Proof {
    pub(super) store: Store,
    pub(super) subject: Subject,
    pub(super) generation: LinkId,
}

impl Proof {
    fn check_live(
        &self,
        tx: &impl ReadTransaction,
        principal: &Principal,
        capability: &str,
    ) -> Result<(), ApiError> {
        let live = linked(tx, self.subject)?;
        if live.generation != self.generation
            || principal.id != live.account.to_string()
            || principal.kind() != PrincipalKind::Api
            || principal.scope != format!("network:{}", self.subject.network)
            || principal.credential() != Some(TokenId::from_ulid(self.generation.into_ulid()))
            || !live.grants.contains(capability)
        {
            return Err(denied());
        }
        Ok(())
    }
}

impl Authority for Proof {
    fn generation(&self) -> Option<String> {
        Some(self.generation.to_string())
    }

    fn check(
        &self,
        principal: &Principal,
        capability: &str,
        tx: Option<&WriteTx>,
    ) -> Result<(), ApiError> {
        if let Some(tx) = tx {
            return self.check_live(tx, principal, capability);
        }
        self.store
            .read(|tx| Ok(self.check_live(tx, principal, capability)?))
            .map_err(Into::into)
    }
}

impl Authenticator {
    /// The staff account linked to a player who is in game on this network,
    /// with its grants there. The caller must have authenticated the player.
    /// A link whose confirmation did not say that the character acts for the
    /// account is refused.
    /// Every later check reads the link, the account and its roles again.
    /// Identity, privacy, access, audit and node grants are never included.
    ///
    /// A refusal is not audited here: any player can cause one. Call this
    /// from a blocking worker.
    pub fn linked_staff(&self, network: NetworkId, player: Uuid) -> Result<Principal, ApiError> {
        let subject = Subject {
            network,
            player: PlayerId(player),
        };
        let linked = self.store.read(|tx| Ok(linked(tx, subject)?))?;
        let mut principal = Principal::new(linked.account.to_string(), linked.grants);
        principal.scope = format!("network:{network}");
        // `Api` is the kind of a credential that acts for an account without
        // the person at a login. Approvals and consent require `Staff`, so
        // this principal can never give them. `Local` would pass for a linked
        // player's self-service session. The link generation stands in for
        // the credential and has no row in the credential table, so a job
        // cannot regain this authority after a restart.
        Ok(principal.authenticated(
            PrincipalKind::Api,
            TokenId::from_ulid(linked.generation.into_ulid()),
            Proof {
                store: self.store.clone(),
                subject,
                generation: linked.generation,
            },
        ))
    }
}
