//! A bearer code for exactly one ban. Only a trusted, authenticated refusal
//! may mint one. The public form cannot name a player or choose a sanction.
//! Keep the installation secret outside the store and never log the code.

use std::time::Duration;

use atoll_store::{ReadTransaction, Record, Storage, Store, Table, WriteTransaction};
use atoll_types::{
    ApiError, AppealId, ErrorCode, NetworkId, OperationId, Timestamp,
    moderation::{SanctionId, SanctionKind},
    players::PlayerRef,
    sanctions::{Explain, Sanction},
};
use serde::{Deserialize, Serialize};

use super::{APPEALED, Appeal, Outcome, Via, for_sanction, invalid, missing, record_filing};
use crate::{decisions, policy};

type Key = (NetworkId, SanctionId);
const TICKETS: Table<Key, Ticket> = Table::new("moderation.ban_codes", 1);
const BY_HASH: Table<(NetworkId, String), SanctionId> = Table::new("moderation.ban_code_hashes", 1);
pub(crate) const TABLES: &[&str] = &[TICKETS.name, BY_HASH.name];

// Avoid O/0, I/L/1, S/5, B/8 and Z/2. Three groups, over 56 bits.
const ALPHABET: &[u8] = b"234679ACDEFGHJKMNPQRTUVWXY";
const LENGTH: usize = 12;
const RECEIPT: Duration = Duration::from_secs(24 * 3600);

#[derive(Serialize, Deserialize)]
struct Ticket {
    nonce: OperationId,
    digest: String,
    // Filings with this very code. Outlives the statement on a long or
    // permanent ban. A replacement after an erasure starts at zero, but
    // [APPEALED] still tells that the ban was appealed.
    filings: u8,
}

/// The only information a code holder may read. No general player session.
pub struct Status {
    /// Public host identifying this network.
    pub network: String,
    /// Localized, player-facing text. Empty on a lift receipt.
    pub reason: String,
    /// Current end of the ban. A permanent ban has none.
    pub expires_at: Option<Timestamp>,
    /// A lifted ban has no filing or ban-detail access.
    pub active: bool,
    /// The moderator may explicitly allow one second filing.
    pub can_file: bool,
    /// Number to put on the form to prevent an old POST using a new invitation.
    pub round: u8,
    /// A reviewer has not replied yet.
    pub pending: bool,
    /// Just the current outcome and the reply addressed to the player.
    pub answer: Option<(Outcome, String)>,
}

/// Shared by the online-mode edge and the installation's dedicated listener.
#[derive(Clone)]
pub struct Issuer {
    store: Store,
    network: NetworkId,
    key: [u8; 32],
    origin: String,
}

struct Lookup {
    ticket: Record<Ticket>,
    sanction: Sanction,
    last: Option<Appeal>,
    active: bool,
    can_file: bool,
}

enum Issuance {
    Denied,
    Existing(String),
    Create,
}

// A game or linked session must not turn a declined code appeal into a
// fresh filing after its regular cooldown, even if the text was swept or an
// erasure has revoked the code.
pub(super) fn filed(
    tx: &impl ReadTransaction,
    network: NetworkId,
    sanction: &Sanction,
    appeals: &[Appeal],
) -> Result<bool, ApiError> {
    Ok(sanction.original.kind == SanctionKind::Ban
        && (appeals.iter().any(|a| a.via == Via::Code)
            || tx
                .get(APPEALED, &(network, sanction.original.id))?
                .is_some_and(|row| row.value == Via::Code)))
}

fn active(record: &Sanction, now: Timestamp) -> bool {
    record.original.kind == SanctionKind::Ban
        && record.original.starts_at <= now
        && super::current(record).is_some_and(|terms| terms.expires_at.is_none_or(|end| now < end))
}

// A lift takes effect immediately. For one day the player can still collect
// the result, without the previous restriction, reason or any filing rights.
// Natural expiry has no grace period, and a later lift gives none either.
fn receipt(record: &Sanction, now: Timestamp) -> bool {
    let Some((lift, earlier)) = record.adjustments.split_last() else {
        return false;
    };
    let at = lift.decision.decided_at;
    let end = earlier
        .last()
        .map_or(record.original.expires_at, |change| change.expires_at);
    lift.expires_at.is_none()
        && end.is_none_or(|end| at < end)
        && now.duration_since(at).is_some_and(|age| age < RECEIPT)
}

impl Issuer {
    /// Supply a dedicated key derived from the installation secret and a
    /// validated public HTTPS origin without a trailing slash.
    pub fn new(store: Store, network: NetworkId, key: [u8; 32], origin: String) -> Self {
        Self {
            store,
            network,
            key,
            origin,
        }
    }

    fn code(&self, id: SanctionId, nonce: OperationId) -> String {
        let mut hash = blake3::Hasher::new_keyed(&self.key);
        hash.update(b"code-v1");
        hash.update(&self.network.into_ulid().to_bytes());
        hash.update(&id.into_ulid().to_bytes());
        hash.update(&nonce.into_ulid().to_bytes());
        let mut stream = hash.finalize_xof();
        let mut code = String::new();
        // Reject the incomplete final group instead of favoring some letters.
        for index in 0..LENGTH {
            if index != 0 && index % 4 == 0 {
                code.push('-');
            }
            loop {
                let mut byte = [0];
                stream.fill(&mut byte);
                let n = usize::from(byte[0]);
                if n < 256 / ALPHABET.len() * ALPHABET.len() {
                    code.push(char::from(ALPHABET[n % ALPHABET.len()]));
                    break;
                }
            }
        }
        code
    }

    // Hash the full attempt before touching storage. Even malformed attempts
    // follow the indexed miss path. No scan or prefix comparison on codes.
    fn digest(&self, code: &str) -> String {
        let normalized: Vec<_> = code
            .bytes()
            .filter(|&b| !matches!(b, b' ' | b'-'))
            .map(|b| b.to_ascii_uppercase())
            .collect();
        let mut hash = blake3::Hasher::new_keyed(&self.key);
        hash.update(b"lookup-v1");
        hash.update(&self.network.into_ulid().to_bytes());
        hash.update(&normalized);
        hash.finalize().to_hex().to_string()
    }

    fn issuance(
        &self,
        tx: &impl ReadTransaction,
        subject: PlayerRef,
        id: SanctionId,
        now: Timestamp,
    ) -> atoll_store::Result<Issuance> {
        let sanction = match decisions::explain(tx, self.network, Explain { id }) {
            Ok(details) => details.sanction,
            Err(error) if error.code == ErrorCode::NotFound => return Ok(Issuance::Denied),
            Err(error) => return Err(error.into()),
        };
        if sanction.original.subject != subject || !active(&sanction, now) {
            return Ok(Issuance::Denied);
        }
        let Some(row) = tx.get(TICKETS, &(self.network, id))? else {
            return Ok(Issuance::Create);
        };
        let code = self.code(id, row.value.nonce);
        let digest = self.digest(&code);
        if digest != row.value.digest
            || tx
                .get(BY_HASH, &(self.network, digest))?
                .is_none_or(|r| r.value != id)
        {
            return Err(missing().into());
        }
        Ok(Issuance::Existing(code))
    }

    /// Issue only to the actual subject, never another player on a matching IP.
    /// Both indexes commit before the text leaves this method. A repeated
    /// refusal can reconstruct the identical code without storing it.
    pub fn issue(
        &self,
        subject: PlayerRef,
        id: SanctionId,
        now: Timestamp,
    ) -> Result<Option<String>, ApiError> {
        // Reconnecting and secondary IP matches never need a write.
        // On first use, recheck after acquiring the writer: a concurrent
        // login may have issued a code or a reviewer may have lifted the ban.
        let code = match self.store.read(|tx| self.issuance(tx, subject, id, now))? {
            Issuance::Denied => None,
            Issuance::Existing(code) => Some(code),
            Issuance::Create => self.store.write(|tx| {
                match self.issuance(tx, subject, id, now)? {
                    Issuance::Denied => return Ok(None),
                    Issuance::Existing(code) => return Ok(Some(code)),
                    Issuance::Create => {}
                }
                let nonce = OperationId::generate();
                let code = self.code(id, nonce);
                let digest = self.digest(&code);
                // Never replace a different sanction on a collision.
                tx.put(BY_HASH, &(self.network, digest.clone()), &id, Some(0))?;
                tx.put(
                    TICKETS,
                    &(self.network, id),
                    &Ticket {
                        nonce,
                        digest,
                        filings: 0,
                    },
                    Some(0),
                )?;
                Ok(Some(code))
            })?,
        };
        Ok(code.map(|code| format!("{}/appeal\nCode: {code}", self.origin)))
    }

    fn lookup(
        &self,
        tx: &impl ReadTransaction,
        code: &str,
        now: Timestamp,
    ) -> Result<Lookup, ApiError> {
        let digest = self.digest(code);
        let id = tx
            .get(BY_HASH, &(self.network, digest.clone()))?
            .ok_or_else(missing)?
            .value;
        let ticket = tx.get(TICKETS, &(self.network, id))?.ok_or_else(missing)?;
        if ticket.value.digest != digest {
            return Err(missing());
        }
        let sanction = decisions::explain(tx, self.network, Explain { id })?.sanction;
        let active = active(&sanction, now);
        if !active && !receipt(&sanction, now) {
            return Err(missing());
        }
        let mut appeals = for_sanction(tx, self.network, id)?;
        // An appeal in the game or from a linked session counts as well, also
        // after its text is gone.
        let first = ticket.value.filings == 0
            && appeals.is_empty()
            && tx.get(APPEALED, &(self.network, id))?.is_none();
        // A hold can keep the first appeal longer than the second. Then the
        // older answer is no longer the latest one.
        let last = appeals.pop().filter(|a| {
            ticket.value.filings == 1 + u8::from(a.second_web_appeal)
                && a.via == Via::Code
                && a.settled_by_erasure.is_none()
        });
        let invited = ticket.value.filings == 1
            && last
                .as_ref()
                .is_some_and(|a| a.verdict.as_ref().is_some_and(|v| v.allow_another));
        Ok(Lookup {
            ticket,
            sanction,
            last,
            active,
            can_file: active && (first || invited),
        })
    }

    /// Read the current terms from the authority, never the proxy's cached copy.
    pub fn status(
        &self,
        tx: &impl ReadTransaction,
        code: &str,
        locale: &str,
        now: Timestamp,
    ) -> Result<Status, ApiError> {
        let Lookup {
            ticket,
            sanction,
            last,
            active,
            can_file,
        } = self.lookup(tx, code, now)?;
        let terms = super::current(&sanction);
        let answer = last
            .as_ref()
            .and_then(|a| a.verdict.as_ref())
            .filter(|v| active || v.outcome == Outcome::Lift)
            .map(|v| (v.outcome, v.response.clone()));
        Ok(Status {
            network: self.origin.trim_start_matches("https://").into(),
            reason: terms
                .as_ref()
                .map(|t| policy::explanation(&t.explanation, locale))
                .unwrap_or_default(),
            expires_at: terms.and_then(|t| t.expires_at),
            active,
            can_file,
            round: ticket.value.filings.saturating_add(1),
            pending: active && last.as_ref().is_some_and(Appeal::pending),
            answer,
        })
    }

    /// Consume the indicated opportunity atomically with the case and appeal.
    /// The caller adds the redacted audit and applied event in this transaction.
    pub fn file(
        &self,
        tx: &mut impl WriteTransaction,
        code: &str,
        statement: &str,
        round: u8,
        now: Timestamp,
    ) -> Result<AppealId, ApiError> {
        let Lookup {
            mut ticket,
            sanction,
            can_file,
            ..
        } = self.lookup(tx, code, now)?;
        if !can_file || ticket.value.filings.checked_add(1) != Some(round) {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "Check the latest appeal status",
            ));
        }
        let statement = statement.replace("\r\n", "\n").replace('\n', " ");
        if statement.chars().count() > 1000 {
            return Err(invalid("Write at most 1,000 characters"));
        }
        let statement = crate::support::text(&statement, 1000)?;
        let filed = record_filing(
            tx,
            self.network,
            &sanction,
            statement,
            Via::Code,
            round == 2,
            now,
        )?;
        ticket.value.filings = round;
        tx.put(
            TICKETS,
            &(self.network, sanction.original.id),
            &ticket.value,
            Some(ticket.version),
        )?;
        Ok(filed.id)
    }
}

/// Remove both indexes even when enforcement or preservation must continue.
pub(crate) fn forget(tx: &mut impl WriteTransaction, key: Key) -> Result<(), ApiError> {
    if let Some(row) = tx.get(TICKETS, &key)? {
        tx.delete(BY_HASH, &(key.0, row.value.digest), None)?;
        tx.delete(TICKETS, &key, Some(row.version))?;
    }
    Ok(())
}

fn ended(tx: &impl ReadTransaction, now: Timestamp) -> Result<Vec<Key>, ApiError> {
    let mut keys = vec![];
    tx.visit(TICKETS, |key, _| {
        let remove = match decisions::explain(tx, key.0, Explain { id: key.1 }) {
            Ok(details) => !active(&details.sanction, now) && !receipt(&details.sanction, now),
            Err(error) if error.code == ErrorCode::NotFound => true,
            Err(error) => return Err(error.into()),
        };
        if remove {
            keys.push(key);
        }
        Ok(())
    })?;
    Ok(keys)
}

/// Count expired codes separately from the longer-lived sanction records.
pub fn preview(tx: &impl ReadTransaction, now: Timestamp) -> Result<usize, ApiError> {
    Ok(ended(tx, now)?.len())
}

/// Sweep expired codes, including those for decisions still under a hold.
pub fn retain(tx: &mut impl WriteTransaction, now: Timestamp) -> Result<usize, ApiError> {
    let keys = ended(tx, now)?;
    for &key in &keys {
        forget(tx, key)?;
    }
    Ok(keys.len())
}
