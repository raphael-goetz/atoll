//! Two independent proofs. The provider adapter authenticates its subject
//! before planning. The proxy attests the decision from the live game handle.
//! Neither proof can be assembled by deserializing operation input.

use std::{sync::Arc, time::Duration};

use atoll_ops::{Context, Mutation, Operation, Preview, RegistrationError, Registry, Risk};
use atoll_store::{ReadTransaction, Record, Storage, WriteTransaction, WriteTx};
use atoll_types::{
    ApiError, ErrorCode, NetworkId, Timestamp,
    players::{AccountLink, ExternalAccount, LinkId, PlayerRef, SessionEpoch},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use subtle::ConstantTimeEq;

use super::{
    EXTERNAL, LINKS, LIVE, PENDING, PlayerSession, Subject, operations::network, random, resolve,
    sessions,
};
use crate::{Authenticator, conflict, denied, forbidden, invalid, preview};

const LIFETIME: Duration = Duration::from_secs(300);

/// Provider integration installed by the host. Verify account control and
/// audience, returning only the provider's canonical, stable account subject.
/// Runs outside database transactions. Reject expired and replayed proofs.
pub trait ExternalVerifier: Send + Sync + 'static {
    /// Verify a provider-specific proof in this network.
    fn verify(&self, network: NetworkId, provider: &str, proof: &str) -> Result<String, ApiError>;
}

/// Short-lived result of host verification. Attach through [Context::with_service]
/// on the start request. Never accept its fields from a client.
#[derive(Clone)]
pub struct VerifiedExternal {
    network: NetworkId,
    account: ExternalAccount,
    binding: Option<LinkId>,
    expires_at: Timestamp,
}

/// Player-only external session bound to the exact generation of a link.
/// Revalidate with [Authenticator::linked_context] for each request.
pub struct LinkedSession {
    subject: Subject,
    generation: LinkId,
    expires_at: Timestamp,
}

/// The exact challenge and choice observed by the authenticated proxy.
#[derive(Clone)]
pub struct LinkDecision {
    subject: Subject,
    epoch: SessionEpoch,
    verifier: [u8; 32],
    accept: bool,
}

impl PlayerSession {
    /// Bind an in-game choice to this connection. The trusted proxy attaches
    /// the result to the confirmation request using [Context::with_service].
    pub fn link_decision(&self, confirmation: &str, accept: bool) -> LinkDecision {
        LinkDecision {
            subject: self.subject(),
            epoch: self.session().epoch,
            verifier: verifier(confirmation),
            accept,
        }
    }
}

fn verifier(confirmation: &str) -> [u8; 32] {
    blake3::derive_key("atoll player link confirmation v1", confirmation.as_bytes())
}

fn expires(now: Timestamp) -> Result<Timestamp, ApiError> {
    now.checked_add(LIFETIME).ok_or_else(denied)
}

fn accounts(tx: &impl ReadTransaction, subject: Subject) -> Result<Vec<AccountLink>, ApiError> {
    Ok(tx
        .get(LINKS, &subject)?
        .map(|r| r.value)
        .unwrap_or_default())
}

fn external_binding(
    tx: &impl ReadTransaction,
    network: NetworkId,
    account: &ExternalAccount,
) -> Result<Option<(Subject, LinkId)>, ApiError> {
    let Some(row) = tx.get(EXTERNAL, &(network, account.clone()))? else {
        return Ok(None);
    };
    let subject = Subject {
        network,
        player: row.value,
    };
    let link = accounts(tx, subject)?
        .into_iter()
        .find(|l| l.account == *account)
        .ok_or_else(denied)?;
    Ok(Some((subject, link.generation)))
}

impl Authenticator {
    /// Install a trusted local verification adapter before sharing the host.
    pub fn with_external_verifier(mut self, verifier: impl ExternalVerifier) -> Self {
        self.external_verifier = Some(Arc::new(verifier));
        self
    }

    /// Check a provider assertion without persisting the proof or its diagnostics.
    pub fn verify_external(
        &self,
        network: NetworkId,
        provider: &str,
        proof: &str,
    ) -> Result<VerifiedExternal, ApiError> {
        if provider.is_empty()
            || provider.len() > 64
            || !provider
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-'))
        {
            return Err(invalid("Invalid provider namespace"));
        }
        let subject = self
            .external_verifier
            .as_ref()
            .ok_or_else(denied)?
            .verify(network, provider, proof)
            .map_err(|_| denied())?;
        if subject.trim().is_empty() || subject.len() > 256 || subject.contains(char::is_control) {
            return Err(denied());
        }
        let account = ExternalAccount {
            provider: provider.into(),
            subject,
        };
        let binding = self.store.read(|tx| {
            Ok(external_binding(tx, network, &account)?.map(|(_, generation)| generation))
        })?;
        Ok(VerifiedExternal {
            network,
            account,
            binding,
            expires_at: expires(Timestamp::now())?,
        })
    }

    /// Exchange fresh provider verification for a non-staff session. Only a
    /// binding that was already present at verification can be used to log in.
    pub fn linked_session(&self, external: &VerifiedExternal) -> Result<LinkedSession, ApiError> {
        self.store
            .read(|tx| {
                if external.expires_at <= Timestamp::now() {
                    return Err(denied().into());
                }
                let (subject, generation) =
                    external_binding(tx, external.network, &external.account)?
                        .filter(|(_, id)| Some(*id) == external.binding)
                        .ok_or_else(denied)?;
                Ok(LinkedSession {
                    subject,
                    generation,
                    expires_at: external.expires_at,
                })
            })
            .map_err(Into::into)
    }

    /// Recheck expiry and link generation. Re-linking the same accounts cannot
    /// bring a previously issued session back to life.
    pub fn linked_context(&self, session: &LinkedSession) -> Result<Context, ApiError> {
        self.store
            .read(|tx| {
                if session.expires_at <= Timestamp::now()
                    || !accounts(tx, session.subject)?
                        .iter()
                        .any(|l| l.generation == session.generation)
                {
                    return Err(denied().into());
                }
                Ok(self.unprivileged(tx, session.subject)?)
            })
            .map_err(Into::into)
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Pending {
    pub(super) account: ExternalAccount,
    pub(super) epoch: SessionEpoch,
    pub(super) expires_at: Timestamp,
    pub(super) verifier: [u8; 32],
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ProviderInput {
    reference: PlayerRef,
    provider: String,
}

#[derive(Serialize, JsonSchema)]
struct Challenge {
    confirmation: String,
    expires_at: Timestamp,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Confirmation {
    reference: PlayerRef,
    confirmation: String,
    accept: bool,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Linked,
    Refused,
    Unlinked,
}

macro_rules! change {
    ($operation:ident, $name:literal, $summary:literal, $input:ty, $output:ty) => {
        struct $operation;
        impl Operation for $operation {
            type Input = $input;
            type Output = $output;
            const NAME: &'static str = $name;
            const SUMMARY: &'static str = $summary;
            const DESCRIPTION: &'static str = $summary;
            const CAPABILITY: &'static str = "players.links";
            const RISK: Risk = Risk::Write;
            const IDEMPOTENT: bool = false;
        }
    };
}

change!(
    Start,
    "player.link.start",
    "Issue a single-use challenge for a verified external account",
    ProviderInput,
    Challenge
);
change!(
    Confirm,
    "player.link.confirm",
    "Consume the current player's acceptance or refusal",
    Confirmation,
    Outcome
);
change!(
    Unlink,
    "player.unlink",
    "Remove a provider link and invalidate dependent sessions",
    ProviderInput,
    Outcome
);

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_mutation(Start)?;
    registry.register_mutation(Confirm)?;
    registry.register_mutation(Unlink)
}

fn available(
    tx: &impl ReadTransaction,
    subject: Subject,
    account: &ExternalAccount,
) -> Result<(), ApiError> {
    if tx
        .get(EXTERNAL, &(subject.network, account.clone()))?
        .is_some()
        || accounts(tx, subject)?
            .iter()
            .any(|l| l.account.provider == account.provider)
    {
        return Err(conflict("Account already linked"));
    }
    Ok(())
}

fn start_state<'a>(
    tx: &impl ReadTransaction,
    ctx: &'a Context,
    input: &ProviderInput,
) -> Result<(Subject, &'a VerifiedExternal, SessionEpoch, u64), ApiError> {
    let network = network(ctx)?;
    let external = ctx.service::<VerifiedExternal>().map_err(|_| forbidden())?;
    let now = Timestamp::now();
    if external.network != network
        || external.binding.is_some()
        || external.account.provider != input.provider
        || external.expires_at <= now
    {
        return Err(forbidden());
    }
    let subject = resolve(tx, network, input.reference)?;
    let epoch = tx
        .get(LIVE, &subject)?
        .map(|row| row.value)
        .ok_or_else(|| conflict("Player must be connected"))?
        .epoch;
    available(tx, subject, &external.account)?;
    let pending = tx.get(PENDING, &subject)?;
    if pending
        .as_ref()
        .is_some_and(|p| p.value.epoch == epoch && p.value.expires_at > now)
    {
        return Err(conflict("Confirmation already pending"));
    }
    Ok((
        subject,
        external,
        epoch,
        pending.map_or(0, |row| row.version),
    ))
}

impl Mutation for Start {
    const SENSITIVE_INPUT: bool = true;
    const ONE_TIME_OUTPUT: bool = true;

    fn preview(
        &self,
        ctx: &Context,
        input: &ProviderInput,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let (_, external, epoch, version) = start_state(tx, ctx, input)?;
        Ok(preview(
            input.reference,
            json!([external.account, epoch, version]),
            json!({"start_link":input.provider, "expires_at":external.expires_at}),
        ))
    }

    fn apply(
        &self,
        ctx: &Context,
        input: ProviderInput,
        tx: &mut WriteTx,
    ) -> Result<Challenge, ApiError> {
        let (subject, external, epoch, version) = start_state(tx, ctx, &input)?;
        let confirmation = blake3::Hash::from_bytes(random()?).to_hex().to_string();
        let expires_at = external.expires_at;
        let pending = Pending {
            account: external.account.clone(),
            epoch,
            expires_at,
            verifier: verifier(&confirmation),
        };
        tx.put(PENDING, &subject, &pending, Some(version))?;
        Ok(Challenge {
            confirmation,
            expires_at,
        })
    }
}

fn confirmation(
    tx: &impl ReadTransaction,
    ctx: &Context,
    input: &Confirmation,
    now: Timestamp,
) -> Result<(Subject, Record<Pending>), ApiError> {
    let subject = resolve(tx, network(ctx)?, input.reference)?;
    let choice = ctx.service::<LinkDecision>().map_err(|_| forbidden())?;
    if choice.subject != subject
        || choice.accept != input.accept
        || input.confirmation.len() != 64
        || !bool::from(choice.verifier.ct_eq(&verifier(&input.confirmation)))
    {
        return Err(forbidden());
    }
    let row = tx
        .get(PENDING, &subject)?
        .ok_or_else(|| conflict("No pending confirmation"))?;
    if row.value.expires_at <= now
        || row.value.epoch != choice.epoch
        || !bool::from(row.value.verifier.ct_eq(&choice.verifier))
    {
        return Err(denied());
    }
    sessions::current(tx, subject, choice.epoch)?;
    if input.accept {
        available(tx, subject, &row.value.account)?;
    }
    Ok((subject, row))
}

impl Mutation for Confirm {
    const SENSITIVE_INPUT: bool = true;

    fn preview(
        &self,
        ctx: &Context,
        input: &Confirmation,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let (_, row) = confirmation(tx, ctx, input, Timestamp::now())?;
        Ok(preview(
            input.reference,
            row.version,
            json!({"provider":row.value.account.provider, "accept":input.accept}),
        ))
    }

    fn apply(
        &self,
        ctx: &Context,
        input: Confirmation,
        tx: &mut WriteTx,
    ) -> Result<Outcome, ApiError> {
        let now = Timestamp::now();
        let (subject, row) = confirmation(tx, ctx, &input, now)?;
        tx.delete(PENDING, &subject, Some(row.version))?;
        if !input.accept {
            // Refusal must commit consumption rather than rolling it back.
            return Ok(Outcome::Refused);
        }
        let account = row.value.account;
        tx.put(
            EXTERNAL,
            &(subject.network, account.clone()),
            &subject.player,
            Some(0),
        )?;
        let mut links = accounts(tx, subject)?;
        links.push(AccountLink {
            account,
            generation: LinkId::generate(),
            linked_at: now,
        });
        tx.put(LINKS, &subject, &links, None)?;
        Ok(Outcome::Linked)
    }
}

fn binding(
    tx: &impl ReadTransaction,
    ctx: &Context,
    input: &ProviderInput,
) -> Result<(Subject, AccountLink), ApiError> {
    let subject = resolve(tx, network(ctx)?, input.reference)?;
    let link = accounts(tx, subject)?
        .into_iter()
        .find(|l| l.account.provider == input.provider)
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "Unknown link"))?;
    Ok((subject, link))
}

impl Mutation for Unlink {
    const SENSITIVE_INPUT: bool = true;
    const HUMAN_CONFIRMATION: bool = true;

    fn preview(
        &self,
        ctx: &Context,
        input: &ProviderInput,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let (_, link) = binding(tx, ctx, input)?;
        Ok(preview(
            input.reference,
            json!(link.generation),
            json!({"unlink":input.provider, "invalidate_sessions":true}),
        ))
    }

    fn apply(
        &self,
        ctx: &Context,
        input: ProviderInput,
        tx: &mut WriteTx,
    ) -> Result<Outcome, ApiError> {
        let (subject, link) = binding(tx, ctx, &input)?;
        let mut links = accounts(tx, subject)?;
        links.retain(|l| l.generation != link.generation);
        if links.is_empty() {
            tx.delete(LINKS, &subject, None)?;
        } else {
            tx.put(LINKS, &subject, &links, None)?;
        }
        tx.delete(EXTERNAL, &(subject.network, link.account), None)?;
        Ok(Outcome::Unlinked)
    }
}

#[cfg(test)]
mod tests;
