//! Two independent proofs. The provider adapter authenticates its subject
//! before planning. The proxy attests the decision from the live game handle.
//! Neither proof can be assembled by deserializing operation input.

use std::{sync::Arc, time::Duration};

mod authority;
mod staff;
pub(crate) use authority::verify_request;

use atoll_ops::{
    Context, Mutation, Operation, Preview, PrincipalKind, RegistrationError, Registry, Risk,
};
use atoll_store::{ReadTransaction, Record, Storage, WriteTransaction, WriteTx};
use atoll_types::{
    AccountId, ApiError, ErrorCode, NetworkId, OperationId, Timestamp,
    players::{AccountLink, ExternalAccount, LinkId, PlayerRef, SessionEpoch},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use subtle::ConstantTimeEq;

use super::{
    EXTERNAL, LINKED_SESSIONS, LINKS, LIVE, PENDING, PlayerSession, STAFF_LINKS, Subject,
    operations::network, random, resolve, sessions,
};
use crate::{
    Authenticator, Scope, conflict, credentials::privacy::StaffSession, denied, forbidden, invalid,
    preview,
};

const LIFETIME: Duration = Duration::from_secs(300);
pub(super) const LOCAL_PROVIDER: &str = "atoll";

fn local_id(external: &ExternalAccount) -> Result<Option<AccountId>, ApiError> {
    (external.provider == LOCAL_PROVIDER)
        .then(|| external.subject.parse().map_err(|_| denied()))
        .transpose()
}

fn check_proof(
    tx: &impl ReadTransaction,
    external: &ExternalAccount,
    staff: Option<&StaffSession>,
) -> Result<(), ApiError> {
    match (local_id(external)?, staff) {
        (Some(id), Some(session)) => session.check(tx, id),
        (None, None) => Ok(()),
        _ => Err(denied()),
    }
}

// Provider names were previously caller-defined. A matching string from a
// legacy external provider must never grant access to a local staff identity.
pub(super) fn verified_account(
    tx: &impl ReadTransaction,
    subject: Subject,
    link: &AccountLink,
) -> Result<Option<AccountId>, ApiError> {
    let id = local_id(&link.account)?;
    if let Some(id) = id
        && tx
            .get(STAFF_LINKS, &id)?
            .is_none_or(|row| row.value != (subject, link.generation))
    {
        return Err(denied());
    }
    Ok(id)
}

pub(super) fn remove_staff_link(
    tx: &mut WriteTx,
    subject: Subject,
    link: &AccountLink,
) -> Result<(), ApiError> {
    if link.account.provider == LOCAL_PROVIDER
        && let Ok(id) = link.account.subject.parse::<AccountId>()
        && let Some(row) = tx.get(STAFF_LINKS, &id)?
        && row.value == (subject, link.generation)
    {
        tx.delete(STAFF_LINKS, &id, Some(row.version))?;
    }
    Ok(())
}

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
    staff: Option<StaffSession>,
    assertion: OperationId,
}

impl VerifiedExternal {
    pub(super) fn account(&self) -> (NetworkId, &ExternalAccount) {
        (self.network, &self.account)
    }
}

/// Player-only external session bound to the exact generation of a link.
/// Revalidate with [Authenticator::linked_context] for each request.
#[derive(Clone, Copy)]
pub struct LinkedSession {
    subject: Subject,
    assertion: OperationId,
}

// Keep the verified deadline server-side. The reference and link generation
// visible to staff are insufficient to forge a worker identity after restart.
#[derive(Serialize, Deserialize)]
pub(super) struct Grant {
    assertion: OperationId,
    pub(super) generation: LinkId,
    pub(super) expires_at: Timestamp,
    staff: Option<StaffSession>,
}

pub(super) fn refers_to(pending: &Pending, id: AccountId) -> bool {
    pending.account.provider == LOCAL_PROVIDER && pending.account.subject == id.to_string()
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

pub(super) fn accounts(
    tx: &impl ReadTransaction,
    subject: Subject,
) -> Result<Vec<AccountLink>, ApiError> {
    Ok(tx
        .get(LINKS, &subject)?
        .map(|r| r.value)
        .unwrap_or_default())
}

pub(super) fn external_binding(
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
    verified_account(tx, subject, &link)?;
    Ok(Some((subject, link.generation)))
}

impl Authenticator {
    /// Install a trusted local verification adapter before sharing the host.
    pub fn with_external_verifier(mut self, verifier: impl ExternalVerifier) -> Self {
        self.external_verifier = Some(Arc::new(verifier));
        self
    }

    /// Check a provider assertion without persisting the proof or its diagnostics.
    /// The reserved `atoll` provider requires a current interactive staff
    /// session. Third-party verifiers cannot assert a local account identity.
    /// Nor can they assert a Discord account: only a signed interaction does
    /// ([Self::verify_discord]).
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
        let failure = || self.failure("player.verify_external", OperationId::generate(), denied());
        let (subject, staff) = if provider == LOCAL_PROVIDER {
            let principal =
                self.authenticate(proof, PrincipalKind::Staff, Some(Scope::Network(network)))?;
            if self.must_choose_password(&principal) {
                return Err(failure());
            }
            let session = StaffSession::new(&principal)?;
            (principal.id, Some(session))
        } else if provider == super::discord::PROVIDER {
            return Err(failure());
        } else {
            let subject = self
                .external_verifier
                .as_ref()
                .ok_or_else(failure)?
                .verify(network, provider, proof)
                .map_err(|_| failure())?;
            (subject, None)
        };
        if subject.trim().is_empty() || subject.len() > 256 || subject.contains(char::is_control) {
            return Err(failure());
        }
        let account = ExternalAccount {
            provider: provider.into(),
            subject,
        };
        self.assertion(network, account, staff)
            .map_err(|err| self.failure("player.verify_external", OperationId::generate(), err))
    }

    /// Wrap a subject whose control the caller has just verified.
    pub(super) fn assertion(
        &self,
        network: NetworkId,
        account: ExternalAccount,
        staff: Option<StaffSession>,
    ) -> Result<VerifiedExternal, ApiError> {
        let binding = self.store.read(|tx| {
            Ok(external_binding(tx, network, &account)?.map(|(_, generation)| generation))
        })?;
        Ok(VerifiedExternal {
            network,
            account,
            binding,
            expires_at: expires(Timestamp::now())?,
            staff,
            assertion: OperationId::generate(),
        })
    }

    /// Exchange fresh provider verification for a non-staff session. Only a
    /// binding that was already present at verification can be used to log in.
    pub fn linked_session(&self, external: &VerifiedExternal) -> Result<LinkedSession, ApiError> {
        self.store
            .write(|tx| {
                let now = Timestamp::now();
                if external.expires_at <= now {
                    return Err(denied().into());
                }
                let (subject, generation) =
                    external_binding(tx, external.network, &external.account)?
                        .filter(|(_, id)| Some(*id) == external.binding)
                        .ok_or_else(denied)?;
                check_proof(tx, &external.account, external.staff.as_ref())?;
                let mut grants = tx
                    .get(LINKED_SESSIONS, &subject)?
                    .map(|row| row.value)
                    .unwrap_or_default();
                if !grants
                    .iter()
                    .any(|grant| grant.assertion == external.assertion)
                {
                    grants.retain(|grant| grant.expires_at > now);
                    grants.push(Grant {
                        assertion: external.assertion,
                        generation,
                        expires_at: external.expires_at,
                        staff: external.staff.clone(),
                    });
                    tx.put(LINKED_SESSIONS, &subject, &grants, None)?;
                    super::record(tx, subject, "player.linked_session")?;
                }
                Ok(LinkedSession {
                    subject,
                    assertion: external.assertion,
                })
            })
            .map_err(|e| self.failure("player.linked_session", OperationId::generate(), e.into()))
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Pending {
    pub(super) account: ExternalAccount,
    pub(super) epoch: SessionEpoch,
    pub(super) expires_at: Timestamp,
    pub(super) verifier: [u8; 32],
    #[serde(default)]
    pub(super) staff: Option<StaffSession>,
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
    if let Some(id) = local_id(account)?
        && tx.get(STAFF_LINKS, &id)?.is_some()
    {
        return Err(conflict("Account already linked"));
    }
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
        .map(|row| row.value.session)
        .ok_or_else(|| conflict("Player must be connected"))?
        .epoch;
    check_proof(tx, &external.account, external.staff.as_ref())?;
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
            staff: external.staff.clone(),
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
        check_proof(tx, &row.value.account, row.value.staff.as_ref())?;
        available(tx, subject, &row.value.account)?;
    }
    Ok((subject, row))
}

// Both proofs were checked in this transaction, and the pair is available.
fn bind(
    tx: &mut WriteTx,
    subject: Subject,
    account: ExternalAccount,
    acts: bool,
    now: Timestamp,
) -> Result<(), ApiError> {
    tx.put(
        EXTERNAL,
        &(subject.network, account.clone()),
        &subject.player,
        Some(0),
    )?;
    let mut links = accounts(tx, subject)?;
    let generation = LinkId::generate();
    if let Some(id) = local_id(&account)? {
        tx.put(STAFF_LINKS, &id, &(subject, generation), Some(0))?;
        tx.delete(LINKED_SESSIONS, &subject, None)?;
    }
    links.push(AccountLink {
        account,
        generation,
        linked_at: now,
        acts,
    });
    tx.put(LINKS, &subject, &links, None)?;
    Ok(())
}

/// Whether this account's character was linked with a confirmation that it acts
/// for the account.
pub(super) fn acts(tx: &impl ReadTransaction, id: AccountId) -> Result<bool, ApiError> {
    let Some(row) = tx.get(STAFF_LINKS, &id)? else {
        return Ok(false);
    };
    let (subject, generation) = row.value;
    Ok(accounts(tx, subject)?
        .iter()
        .any(|link| link.generation == generation && link.acts))
}

/// Whether the staff account linked to this character is active and still
/// holds `grant` in the character's network.
pub(super) fn staff_allows(
    tx: &impl ReadTransaction,
    subject: Subject,
    grant: &str,
) -> Result<bool, ApiError> {
    for link in accounts(tx, subject)? {
        let Some(id) = local_id(&link.account)? else {
            continue;
        };
        let staff = match crate::accounts::account(tx, id) {
            Ok(row) => row.value,
            Err(error) if error.code == ErrorCode::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        if staff.state != crate::AccountState::Active {
            return Ok(false);
        }
        let scope = Scope::Network(subject.network);
        return Ok(crate::roles::grants(tx, &staff.assignments, Some(&scope))?.contains(grant));
    }
    Ok(false)
}

/// Bind a staff account to the character whose live session presented that
/// account's code and confirmed it. The interactive staff session that created the code must
/// still be valid. The confirmation says that the character acts for the
/// account, so it also renews an older link of the same two that never said so.
pub(super) fn link_staff(
    tx: &mut WriteTx,
    subject: Subject,
    id: AccountId,
    staff: &StaffSession,
    now: Timestamp,
) -> Result<(), ApiError> {
    let account = ExternalAccount {
        provider: LOCAL_PROVIDER.into(),
        subject: id.to_string(),
    };
    staff.check(tx, id)?;
    if let Some(row) = tx.get(STAFF_LINKS, &id)?
        && row.value.0 == subject
    {
        let mut links = accounts(tx, subject)?;
        let link = links
            .iter_mut()
            .find(|link| link.account == account && link.generation == row.value.1 && !link.acts)
            .ok_or_else(|| conflict("Account already linked"))?;
        (link.acts, link.linked_at) = (true, now);
        tx.put(LINKS, &subject, &links, None)?;
        return Ok(());
    }
    available(tx, subject, &account)?;
    bind(tx, subject, account, true, now)
}

/// Link the player who proved control in the game to a third-party account
/// whose control `external` proves.
pub(super) fn link_verified(
    tx: &mut WriteTx,
    subject: Subject,
    external: &VerifiedExternal,
    now: Timestamp,
) -> Result<(), ApiError> {
    if external.network != subject.network || external.expires_at <= now {
        return Err(denied());
    }
    check_proof(tx, &external.account, external.staff.as_ref())?;
    available(tx, subject, &external.account)?;
    // Such an account is no staff account, so the character acts for nobody.
    bind(tx, subject, external.account.clone(), false, now)
}

fn unbind(tx: &mut WriteTx, subject: Subject, link: AccountLink) -> Result<(), ApiError> {
    remove_staff_link(tx, subject, &link)?;
    tx.delete(LINKED_SESSIONS, &subject, None)?;
    let mut links = accounts(tx, subject)?;
    links.retain(|l| l.generation != link.generation);
    if links.is_empty() {
        tx.delete(LINKS, &subject, None)?;
    } else {
        tx.put(LINKS, &subject, &links, None)?;
    }
    tx.delete(EXTERNAL, &(subject.network, link.account), None)?;
    Ok(())
}

/// Remove a provider's link at the player's own request. False if there is none.
pub(super) fn unlink(tx: &mut WriteTx, subject: Subject, provider: &str) -> Result<bool, ApiError> {
    let link = accounts(tx, subject)?
        .into_iter()
        .find(|link| link.account.provider == provider);
    let Some(link) = link else {
        return Ok(false);
    };
    unbind(tx, subject, link)?;
    Ok(true)
}

/// Whether a character is linked to this staff account.
pub(crate) fn has_character(tx: &impl ReadTransaction, id: AccountId) -> Result<bool, ApiError> {
    Ok(tx.get(STAFF_LINKS, &id)?.is_some())
}

/// End the link of this staff account's character, whoever plays it.
pub(crate) fn unlink_staff(tx: &mut WriteTx, id: AccountId) -> Result<(), ApiError> {
    let Some(row) = tx.get(STAFF_LINKS, &id)? else {
        return Ok(());
    };
    let (subject, generation) = row.value;
    let link = accounts(tx, subject)?.into_iter().find(|link| {
        link.generation == generation
            && matches!(local_id(&link.account), Ok(Some(found)) if found == id)
    });
    match link {
        Some(link) => unbind(tx, subject, link),
        // The other side is gone, for example after a restore. Such a link
        // acts for nobody, but it would keep the person from a new one.
        None => {
            tx.delete(STAFF_LINKS, &id, Some(row.version))?;
            Ok(())
        }
    }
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
        // This question names a provider, not what a linked character may do.
        bind(tx, subject, row.value.account, false, now)?;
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
        unbind(tx, subject, link)?;
        Ok(Outcome::Unlinked)
    }
}

#[cfg(test)]
mod tests;
