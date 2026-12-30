//! Network balances and immutable movement receipts for part deliveries.
//!
//! The host resolves owners and reward pins, checks grants and rechecks every
//! snapshot version. Use one [Ledger] per part in that delivery's writer and
//! propagate any error to abort the writer, including audit and outbox writes.
//! Replay the delivery receipt before settling. Reusing an old movement inside
//! a *different* delivery must fail, or it could buy the new effects for free.

use atoll_kraken::builtin::{Reward, RewardGrant};
use atoll_store::{BlobId, ReadTransaction, Result, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode, NetworkId, players::PlayerRef};
use serde::{Deserialize, Serialize};

const BALANCES: Table<(NetworkId, Account), u64> = Table::new("control.part_balances", 1);
// The key survives retention. An empty value is a spent receipt.
const MOVEMENTS: Table<(NetworkId, BlobId), Option<Movement>> =
    Table::new("control.part_movements", 1);

/// A host-resolved owner. Never accept these identities from a proposal.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Owner {
    /// Canonical network-local [PlayerRef].
    Player(String),
    /// Stable digest of a part's declared record key, independent of revision.
    Record(String),
}

/// One currency of one owner in the selected network.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
pub struct Account {
    /// Resolved from an authorized account binding.
    pub owner: Owner,
    /// Host-selected currency key in the reviewed reward's namespace.
    pub currency: String,
}

impl Account {
    fn check(&self) -> Result<()> {
        let valid = match &self.owner {
            Owner::Player(id) => id.parse::<PlayerRef>().is_ok(),
            Owner::Record(id) => id.parse::<BlobId>().is_ok(),
        };
        if !valid || self.currency.is_empty() || self.currency.len() > 128 {
            return Err(ApiError::new(ErrorCode::InvalidInput, "Select a valid account").into());
        }
        Ok(())
    }
}

/// A balance and its guard for the delivery's frozen read set.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Balance {
    /// Whole units in this currency.
    pub amount: u64,
    /// Pass this version through the read set even if the amount is zero.
    pub version: u64,
}

/// Read one account, including the absence of an account that has never been funded.
pub fn balance(
    tx: &impl ReadTransaction,
    network: NetworkId,
    account: &Account,
) -> Result<Balance> {
    account.check()?;
    Ok(tx
        .get(BALANCES, &(network, account.clone()))?
        .map(|row| Balance {
            amount: row.value,
            version: row.version,
        })
        .unwrap_or_default())
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Reward,
}

#[derive(Serialize, Deserialize)]
struct Movement {
    part: String,
    at_ms: u64,
    kind: Kind,
    from: Option<Owner>,
    to: Option<Owner>,
    currency: String,
    amount: u64,
}

/// Cumulative monetary allowance for one part across all steps in a delivery.
pub struct Ledger<'a> {
    network: NetworkId,
    part: &'a str,
    remaining: u64,
    now_ms: u64,
}

impl<'a> Ledger<'a> {
    /// Use the trusted commit time and the part's granted ceiling in whole units.
    pub fn new(network: NetworkId, part: &'a str, ceiling: u64, now_ms: u64) -> Self {
        Self {
            network,
            part,
            remaining: ceiling,
            now_ms,
        }
    }

    /// Settle the host-approved slot of a supplied enrolment. Each currency
    /// grant has its own receipt. Index zero always exists in a valid reward,
    /// so changing the part, player, entry revision or grant list cannot pay
    /// the same enrolment and slot again.
    pub fn pay(
        &mut self,
        tx: &mut WriteTx,
        enrolment: &str,
        slot: &str,
        player: &str,
        reward: &Reward,
    ) -> Result<Vec<String>> {
        check_name(enrolment)?;
        check_name(slot)?;
        reward
            .validate()
            .map_err(|_| ApiError::new(ErrorCode::InvalidInput, "Check the pinned reward"))?;
        let mut grants = Vec::with_capacity(reward.grants.len());
        for (index, grant) in reward.grants.iter().enumerate() {
            let (currency, amount) = match grant {
                RewardGrant::Currency { currency, amount } => {
                    (currency.as_str(), u64::from(*amount))
                }
                RewardGrant::Item { .. } => {
                    return Err(ApiError::new(
                        ErrorCode::Unavailable,
                        "The server cannot confirm an item reward across a restart",
                    )
                    .into());
                }
                RewardGrant::Permission { .. } | RewardGrant::Cosmetic { .. } => {
                    return Err(ApiError::new(
                        ErrorCode::Unavailable,
                        "Atoll cannot grant a permission or cosmetic reward yet",
                    )
                    .into());
                }
            };
            let receipt = BlobId::digest(&serde_json::to_vec(&(
                "reward",
                self.network,
                enrolment,
                slot,
                index,
            ))?);
            grants.push((receipt, currency, amount));
        }
        grants
            .into_iter()
            .map(|(receipt, currency, amount)| {
                self.post(
                    tx,
                    receipt,
                    Movement {
                        part: self.part.to_owned(),
                        at_ms: self.now_ms,
                        kind: Kind::Reward,
                        from: None,
                        to: Some(Owner::Player(player.to_owned())),
                        currency: currency.to_owned(),
                        amount,
                    },
                )
            })
            .collect()
    }

    fn post(&mut self, tx: &mut WriteTx, receipt: BlobId, movement: Movement) -> Result<String> {
        let key = (self.network, receipt);
        if tx.get(MOVEMENTS, &key)?.is_some() {
            return Err(crate::conflict("This payment already has a receipt").into());
        }
        let remaining = self.remaining.checked_sub(movement.amount).ok_or_else(|| {
            ApiError::new(
                ErrorCode::Forbidden,
                "This payment exceeds the part's limit",
            )
        })?;
        if let Some(owner) = &movement.to {
            let account = Account {
                owner: owner.clone(),
                currency: movement.currency.clone(),
            };
            let prior = balance(tx, self.network, &account)?;
            let amount = prior
                .amount
                .checked_add(movement.amount)
                .ok_or_else(|| crate::conflict("This balance cannot hold the payment"))?;
            tx.put(
                BALANCES,
                &(self.network, account),
                &amount,
                Some(prior.version),
            )?;
        }
        tx.put(MOVEMENTS, &key, &Some(movement), Some(0))?;
        self.remaining = remaining;
        Ok(receipt.to_string())
    }
}

fn check_name(name: &str) -> Result<()> {
    if name.trim().is_empty() || name.len() > 256 {
        return Err(ApiError::new(
            ErrorCode::InvalidInput,
            "Give the payment a name of up to 256 bytes",
        )
        .into());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
