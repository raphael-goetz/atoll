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

pub mod privacy;

const BALANCES: Table<(NetworkId, Account), u64> = Table::new("control.part_balances", 1);
// The key survives retention. An empty value is a spent receipt.
const MOVEMENTS: Table<(NetworkId, BlobId), Option<Movement>> =
    Table::new("control.part_movements", 1);
// The original receipt, not the guest's choice of reversal name, is unique.
const REVERSALS: Table<(NetworkId, BlobId), BlobId> = Table::new("control.part_reversals", 1);

// How many movements of a part still have their details. Their receipts do
// not name it, and a later part with its ID can reverse them.
const PAYMENTS: Table<(NetworkId, String), u64> = Table::new("control.part_payments", 1);

/// How many payments of this part the history still holds.
pub fn payments(tx: &impl ReadTransaction, network: NetworkId, part: &str) -> Result<u64> {
    let count = tx.get(PAYMENTS, &(network, part.to_owned()))?;
    Ok(count.map_or(0, |row| row.value))
}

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
    Transfer,
    Reversal,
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

/// One confirmed offer supplied by the host. This type has no wire decoder
/// and cannot be supplied by a guest or by an operation's input body.
#[derive(Clone)]
pub struct Approval {
    network: NetworkId,
    part: String,
    name: String,
    payer: Owner,
    recipient: Account,
    maximum: u64,
    confirmed_at_ms: u64,
}

impl Approval {
    /// Mint only from the authenticated player's confirmation of the displayed
    /// order, recipient, currency and maximum price. Valid for one minute.
    pub fn confirmed(
        network: NetworkId,
        part: &str,
        name: &str,
        player: PlayerRef,
        to: &Account,
        maximum: u64,
        confirmed_at_ms: u64,
    ) -> Self {
        Self {
            network,
            part: part.into(),
            name: name.into(),
            payer: Owner::Player(player.to_string()),
            recipient: to.clone(),
            maximum,
            confirmed_at_ms,
        }
    }

    /// Check the authenticated caller separately from the account selected
    /// by the proposal. A staff actor cannot reuse a player's confirmation.
    pub fn belongs_to(&self, network: NetworkId, caller: &super::Caller) -> bool {
        self.network == network
            && matches!(caller, super::Caller::Player(id) if self.payer == Owner::Player(id.to_string()))
    }

    fn allows(
        &self,
        ledger: &Ledger<'_>,
        name: &str,
        payer: &Owner,
        to: &Account,
        amount: u64,
    ) -> bool {
        self.network == ledger.network
            && self.part == ledger.part
            && self.name == name
            && &self.payer == payer
            && &self.recipient == to
            && amount <= self.maximum
            && ledger
                .now_ms
                .checked_sub(self.confirmed_at_ms)
                .is_some_and(|age| age < 60_000)
    }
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
    /// the same enrolment and slot again. A player who starts over after a
    /// reset comes to the same slot once more. What was paid stays paid, and
    /// the slot is left out without a movement.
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
        if let Some((first, ..)) = grants.first()
            && tx.get(MOVEMENTS, &(self.network, *first))?.is_some()
        {
            return Ok(Vec::new());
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

    fn named(&self, name: &str) -> Result<BlobId> {
        check_name(name)?;
        Ok(BlobId::digest(&serde_json::to_vec(&(
            "movement",
            self.network,
            self.part,
            name,
        ))?))
    }

    /// Transfer between two resolved handles. The order name spends the
    /// approval exactly once even if two deliveries race to consume it.
    pub fn transfer(
        &mut self,
        tx: &mut WriteTx,
        name: &str,
        from: &Account,
        to: &Account,
        amount: u64,
        approval: Option<&Approval>,
    ) -> Result<String> {
        if amount == 0 || from == to || from.currency != to.currency {
            return Err(ApiError::new(
                ErrorCode::InvalidInput,
                "Move a positive amount between different accounts of the same currency",
            )
            .into());
        }
        if matches!(from.owner, Owner::Player(_))
            && !approval.is_some_and(|a| a.allows(self, name, &from.owner, to, amount))
        {
            return Err(ApiError::new(
                ErrorCode::Forbidden,
                "Ask the player to confirm this order and price again",
            )
            .into());
        }
        self.post(
            tx,
            self.named(name)?,
            Movement {
                part: self.part.to_owned(),
                at_ms: self.now_ms,
                kind: Kind::Transfer,
                from: Some(from.owner.clone()),
                to: Some(to.owner.clone()),
                currency: from.currency.clone(),
                amount,
            },
        )
    }

    /// Undo one of this part's grants or transfers using the original amount
    /// and endpoints. An erased endpoint closes the reversal window.
    pub fn reverse(&mut self, tx: &mut WriteTx, name: &str, receipt: &str) -> Result<String> {
        let denied = || ApiError::new(ErrorCode::Forbidden, "This part cannot reverse the payment");
        let original: BlobId = receipt.parse().map_err(|_| denied())?;
        let key = (self.network, original);
        let movement = tx
            .get(MOVEMENTS, &key)?
            .and_then(|row| row.value)
            .filter(|m| {
                m.part == self.part
                    && m.to.is_some()
                    && match m.kind {
                        Kind::Reward => m.from.is_none(),
                        Kind::Transfer => m.from.is_some(),
                        Kind::Reversal => false,
                    }
            })
            .ok_or_else(denied)?;
        if tx.get(REVERSALS, &key)?.is_some() {
            return Err(crate::conflict("This payment was already reversed").into());
        }
        let reversal = self.named(name)?;
        let answer = self.post(
            tx,
            reversal,
            Movement {
                part: movement.part,
                at_ms: self.now_ms,
                kind: Kind::Reversal,
                from: movement.to,
                to: movement.from,
                currency: movement.currency,
                amount: movement.amount,
            },
        )?;
        tx.put(REVERSALS, &key, &reversal, Some(0))?;
        Ok(answer)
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
        for (debit, owner) in [(true, &movement.from), (false, &movement.to)] {
            let Some(owner) = owner else { continue };
            let account = Account {
                owner: owner.clone(),
                currency: movement.currency.clone(),
            };
            let prior = balance(tx, self.network, &account)?;
            let amount = if debit {
                prior
                    .amount
                    .checked_sub(movement.amount)
                    .ok_or_else(|| crate::conflict("The account has too little money"))?
            } else {
                prior
                    .amount
                    .checked_add(movement.amount)
                    .ok_or_else(|| crate::conflict("This balance cannot hold the payment"))?
            };
            tx.put(
                BALANCES,
                &(self.network, account),
                &amount,
                Some(prior.version),
            )?;
        }
        tx.put(MOVEMENTS, &key, &Some(movement), Some(0))?;
        let count = payments(tx, self.network, self.part)?.saturating_add(1);
        tx.put(
            PAYMENTS,
            &(self.network, self.part.to_owned()),
            &count,
            None,
        )?;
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
