//! Network-scoped mutation evidence. Sequences and change digests are permanent.
//! [crate::privacy] can remove personal attribution without creating gaps.

use std::collections::BTreeSet;

use atoll_store::{BlobId, ReadTransaction, Storage, Table, WriteTransaction};
use atoll_types::{
    AccountId, ApiError, Cursor, ErrorCode, NetworkId, OperationId, Page, PlanId, Timestamp,
    TokenId,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Kraken, Result, check_limit, publish::hash, schema::invalid};

/// Trusted identity responsible for a write. Embedded maintenance tasks have
/// no human identity. Automatic recovery records the account that authorized it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Subject {
    /// A former account whose attribution was erased or expired.
    Redacted,
    /// An embedded system task.
    System,
    /// An authenticated author, publisher or delegate's issuer.
    Account(AccountId),
    /// A consumer, represented by a digest of its grant identity.
    Consumer(#[schemars(with = "String")] BlobId),
}

/// Operational reason, without user-supplied free text.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// Local maintenance or bootstrap.
    Maintenance,
    /// A direct editorial request.
    Editorial,
    /// The caller applied this reviewed plan.
    Plan(PlanId),
    /// Redeploy prior pins without invoking a generator.
    Restore,
    /// Distinct rejecting consumers met the authorized canary threshold.
    RejectionThreshold(usize),
    /// A distribution assignment or acknowledgement.
    Delivery,
}

/// Trusted request metadata for a direct Rust API call. Hosts must derive it
/// from their authenticated context. An absent correlation mints a fresh ID.
#[derive(Clone, Debug)]
pub struct Attribution {
    /// Responsible actor.
    pub actor: Subject,
    /// Opaque credential reference for a delegated request.
    pub delegation: Option<TokenId>,
    /// Correlation shared with the host's audit log.
    pub correlation: Option<OperationId>,
    /// Purpose of this change.
    pub reason: Reason,
    /// Staff confirmations, including review votes when applicable.
    pub approvals: BTreeSet<AccountId>,
}

impl Attribution {
    /// Maintenance performed by the embedded service.
    pub fn system() -> Self {
        Self {
            actor: Subject::System,
            delegation: None,
            correlation: None,
            reason: Reason::Maintenance,
            approvals: BTreeSet::new(),
        }
    }

    /// An authenticated account acting on its own behalf.
    pub fn account(account: AccountId) -> Self {
        Self {
            actor: Subject::Account(account),
            reason: Reason::Editorial,
            ..Self::system()
        }
    }

    pub(crate) fn by(&self, account: AccountId) -> Self {
        let mut attribution = self.clone();
        if attribution.actor == Subject::System {
            attribution.actor = Subject::Account(account);
            attribution.reason = Reason::Editorial;
        }
        attribution
    }
}

/// Only committed changes belong to this log. Failed and denied attempts
/// remain in the host's separate access audit.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// Mutation and evidence committed together.
    Accepted,
}

/// One committed change, ordered independently of wall-clock changes.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MutationAudit {
    /// One-based commit order within the network.
    pub sequence: u64,
    /// Authorization scope.
    pub network: NetworkId,
    /// Who performed the change.
    pub actor: Subject,
    /// Delegated credential reference, if applicable.
    pub delegation: Option<TokenId>,
    /// Stable operation name.
    pub action: String,
    /// Digest of the affected identifiers. Never a user-supplied name.
    #[schemars(with = "String")]
    pub target: BlobId,
    /// Server UTC time.
    pub at: Timestamp,
    /// Purpose of the change or reference to the reviewed plan.
    pub reason: Reason,
    /// Request or automatic decision correlation.
    pub correlation: OperationId,
    /// Digest of the checked state.
    #[schemars(with = "String")]
    pub before: BlobId,
    /// Digest of the committed state or mutation receipt.
    #[schemars(with = "String")]
    pub after: BlobId,
    /// Staff confirmations and review votes.
    pub approvals: BTreeSet<AccountId>,
    /// Commit result.
    pub outcome: Outcome,
}

const TAIL: Table<NetworkId, u64> = Table::new("kraken.audit_tail", 1);
pub(crate) const LOG: Table<(NetworkId, u64), MutationAudit> = Table::new("kraken.mutations", 1);

fn tail(tx: &impl ReadTransaction, network: NetworkId) -> atoll_store::Result<u64> {
    Ok(tx.get(TAIL, &network)?.map_or(0, |row| row.value))
}

fn read(
    tx: &impl ReadTransaction,
    network: NetworkId,
    sequence: u64,
) -> atoll_store::Result<MutationAudit> {
    Ok(tx
        .get(LOG, &(network, sequence))?
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "missing Kraken mutation audit"))?
        .value)
}

pub(crate) fn record(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    who: Attribution,
    action: &'static str,
    target: &impl Serialize,
    before: &impl Serialize,
    after: &impl Serialize,
) -> atoll_store::Result<()> {
    let sequence = tail(tx, network)?
        .checked_add(1)
        .ok_or(atoll_store::Error::Exhausted)?;
    let row = MutationAudit {
        sequence,
        network,
        actor: who.actor,
        delegation: who.delegation,
        action: action.to_owned(),
        target: hash(target)?,
        at: Timestamp::now(),
        reason: who.reason,
        correlation: who.correlation.unwrap_or_else(OperationId::generate),
        before: hash(before)?,
        after: hash(after)?,
        approvals: who.approvals,
        outcome: Outcome::Accepted,
    };
    tx.put(LOG, &(network, sequence), &row, Some(0))?;
    tx.put(TAIL, &network, &sequence, None)?;
    Ok(())
}

pub(crate) fn all(
    tx: &impl ReadTransaction,
    network: NetworkId,
) -> atoll_store::Result<Vec<MutationAudit>> {
    (1..=tail(tx, network)?)
        .map(|i| read(tx, network, i))
        .collect()
}

pub(crate) fn load(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    rows: &[MutationAudit],
) -> atoll_store::Result<()> {
    if tail(tx, network)? != 0 {
        return Err(crate::release::conflict("import requires an empty mutation history").into());
    }
    for (i, row) in rows.iter().enumerate() {
        if row.sequence != i as u64 + 1
            || row.network != network
            || !row.action.starts_with("kraken.")
        {
            return Err(invalid("invalid mutation history").into());
        }
        tx.put(LOG, &(network, row.sequence), row, Some(0))?;
    }
    tx.put(TAIL, &network, &(rows.len() as u64), Some(0))?;
    Ok(())
}

pub(crate) fn page(
    tx: &impl ReadTransaction,
    network: NetworkId,
    limit: usize,
    cursor: Option<&Cursor>,
) -> atoll_store::Result<Page<MutationAudit>> {
    check_limit(limit)?;
    let mut next = tail(tx, network)?;
    if let Some(cursor) = cursor {
        let bad = || invalid("invalid audit cursor");
        let (owner, position): (NetworkId, u64) =
            serde_json::from_str(cursor.as_str()).map_err(|_| bad())?;
        if owner != network || !(1..=next).contains(&position) {
            return Err(bad().into());
        }
        next = position;
    }
    let mut items = Vec::with_capacity(limit);
    while next != 0 && items.len() < limit {
        items.push(read(tx, network, next)?);
        next -= 1;
    }
    let next_cursor = (next != 0)
        .then(|| serde_json::to_string(&(network, next)).map(Cursor::new))
        .transpose()?;
    Ok(Page { items, next_cursor })
}

impl<S: Storage> Kraken<S> {
    /// Attach trusted actor and request metadata to subsequent direct writes.
    pub fn with_attribution(mut self, attribution: Attribution) -> Self {
        self.attribution = attribution;
        self
    }

    /// Read accepted changes newest first, with a network-bound continuation.
    pub fn mutation_history(
        &self,
        limit: usize,
        cursor: Option<&Cursor>,
    ) -> Result<Page<MutationAudit>> {
        Ok(self
            .store
            .read(|tx| page(tx, self.network, limit, cursor))?)
    }
}
