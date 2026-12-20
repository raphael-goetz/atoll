//! A linked session grants self-service privacy and social operations. A game
//! session, an opaque reference or a caller-supplied scope is insufficient.

use atoll_ops::{Authority, Context, Principal, PrincipalKind, jobs::JobOwner};
use atoll_store::{ReadTransaction, Storage, Store, WriteTx};
use atoll_types::{ApiError, OperationId, Timestamp, TokenId, players::LinkId};

use super::{
    Authenticator, LINKED_SESSIONS, LOCAL_PROVIDER, LinkedSession, accounts, check_proof, denied,
    resolve, verified_account,
};
use crate::players::PROFILES;

const GRANTS: [&str; 5] = [
    "privacy.export",
    "privacy.erase",
    "jobs.read",
    "social.read",
    "social.write",
];

struct Proof {
    store: Store,
    session: LinkedSession,
    generation: LinkId,
}

impl LinkedSession {
    fn restore(tx: &impl ReadTransaction, owner: &JobOwner) -> Result<Self, ApiError> {
        let network = owner
            .scope
            .strip_prefix("network:")
            .and_then(|id| id.parse().ok())
            .ok_or_else(denied)?;
        let reference = owner.subject.parse().map_err(|_| denied())?;
        let assertion = owner
            .policy_revision
            .strip_prefix("link-v1/")
            .and_then(|id| id.parse().ok())
            .ok_or_else(denied)?;
        let subject = resolve(tx, network, reference).map_err(|_| denied())?;
        Ok(Self { subject, assertion })
    }

    fn verify(&self, tx: &impl ReadTransaction) -> Result<LinkId, ApiError> {
        let grant = tx
            .get(LINKED_SESSIONS, &self.subject)?
            .ok_or_else(denied)?
            .value
            .into_iter()
            .find(|g| g.assertion == self.assertion && g.expires_at > Timestamp::now())
            .ok_or_else(denied)?;
        let links = accounts(tx, self.subject)?;
        // When an Atoll account is linked, only a fresh proof from that
        // account can authorize privacy access. A social login never suffices.
        if grant.staff.is_none() && links.iter().any(|l| l.account.provider == LOCAL_PROVIDER) {
            return Err(denied());
        }
        let link = links
            .into_iter()
            .find(|l| l.generation == grant.generation)
            .ok_or_else(denied)?;
        verified_account(tx, self.subject, &link)?;
        check_proof(tx, &link.account, grant.staff.as_ref())?;
        Ok(grant.generation)
    }
}

pub(crate) fn verify_request(
    tx: &impl ReadTransaction,
    principal: &Principal,
) -> Result<(), ApiError> {
    let owner = JobOwner::from(principal);
    let session = LinkedSession::restore(tx, &owner)?;
    let generation = session.verify(tx)?;
    if owner.kind != PrincipalKind::Local
        || owner.generation != Some(generation.to_string())
        || owner.credential != Some(TokenId::from_ulid(generation.into_ulid()))
    {
        return Err(denied());
    }
    Ok(())
}

impl Proof {
    fn check_live(&self, tx: &impl ReadTransaction, principal: &Principal) -> Result<(), ApiError> {
        let subject = self.session.subject;
        if principal.kind() != PrincipalKind::Local
            || principal.scope != format!("network:{}", subject.network)
            || principal.credential() != Some(TokenId::from_ulid(self.generation.into_ulid()))
            || self.session.verify(tx)? != self.generation
            || tx
                .get(PROFILES, &subject)?
                .is_none_or(|row| row.value.reference.to_string() != principal.id)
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

    fn policy_revision(&self) -> String {
        // A fresh login to this link may read a receipt without extending the
        // original worker's access. Its proof must still exist at publication.
        format!("link-v1/{}", self.session.assertion)
    }

    fn check(
        &self,
        principal: &Principal,
        capability: &str,
        tx: Option<&WriteTx>,
    ) -> Result<(), ApiError> {
        if !GRANTS.contains(&capability) {
            return Err(denied());
        }
        if let Some(tx) = tx {
            return self.check_live(tx, principal);
        }
        self.store
            .read(|tx| Ok(self.check_live(tx, principal)?))
            .map_err(Into::into)
    }
}

impl Authenticator {
    fn linked_principal(
        &self,
        tx: &impl ReadTransaction,
        session: &LinkedSession,
    ) -> Result<Principal, ApiError> {
        let generation = session.verify(tx)?;
        let subject = session.subject;
        let reference = tx
            .get(PROFILES, &subject)?
            .ok_or_else(denied)?
            .value
            .reference;
        let mut principal = Principal::new(reference.to_string(), GRANTS);
        principal.scope = format!("network:{}", subject.network);
        let proof = Proof {
            store: self.store.clone(),
            generation,
            session: *session,
        };
        Ok(principal.authenticated(
            PrincipalKind::Local,
            TokenId::from_ulid(generation.into_ulid()),
            proof,
        ))
    }

    /// Recheck expiry and link generation. Re-linking the same accounts cannot
    /// bring a previously issued session back to life.
    pub fn linked_context(&self, session: &LinkedSession) -> Result<Context, ApiError> {
        self.store
            .read(|tx| Ok(self.context(self.linked_principal(tx, session)?)))
            .map_err(|e| self.failure("player.linked_context", OperationId::generate(), e.into()))
    }

    pub(crate) fn linked_job_context(&self, owner: &JobOwner) -> Result<Context, ApiError> {
        self.store
            .read(|tx| {
                let session = LinkedSession::restore(tx, owner)?;
                let principal = self.linked_principal(tx, &session)?;
                if JobOwner::from(&principal) != *owner {
                    return Err(denied().into());
                }
                Ok(self.context(principal))
            })
            .map_err(Into::into)
    }
}
