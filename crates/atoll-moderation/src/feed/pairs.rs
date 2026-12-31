//! One reciprocal, network-local link. Only the authenticated game adapter
//! supplies the two references, after checking both live sessions in this writer.

use atoll_types::moderation::{Explanation, SanctionKind};

use super::*;

#[derive(Serialize, Deserialize)]
pub(super) struct Half {
    peer: PlayerRef,
    erase_after_ban: bool,
}

pub(super) const PAIRS: Table<(NetworkId, PlayerRef), Half> = Table::new("moderation.ban_pairs", 1);

/// Keep scope and timing. Neither the original explanation nor its address
/// selectors belong to the second account.
pub(crate) fn shared_bans(terms: &[Restriction], peer: PlayerRef) -> Vec<Restriction> {
    terms
        .iter()
        .filter(|r| r.kind == SanctionKind::Ban)
        .map(|r| {
            let mut explanation = Explanation::plain("A linked account is banned.");
            explanation
                .translations
                .insert("de".into(), "Ein verknüpftes Konto ist gesperrt.".into());
            Restriction {
                subject: peer,
                explanation,
                address: None,
                address_exemptions: Default::default(),
                ..r.clone()
            }
        })
        .collect()
}

/// The other account, if both halves of this link agree.
pub fn partner(
    tx: &impl ReadTransaction,
    network: NetworkId,
    subject: PlayerRef,
) -> Result<Option<PlayerRef>, ApiError> {
    let Some(row) = tx.get(PAIRS, &(network, subject))? else {
        return Ok(None);
    };
    let other = row.value.peer;
    if subject == other
        || tx
            .get(PAIRS, &(network, other))?
            .is_none_or(|r| r.value.peer != subject)
    {
        return Err(gap());
    }
    Ok(Some(other))
}

pub(crate) fn banned(
    tx: &impl ReadTransaction,
    network: NetworkId,
    subject: PlayerRef,
    now: Timestamp,
) -> Result<bool, ApiError> {
    Ok(for_subject(tx, network, subject)?
        .iter()
        .any(|term| term.kind == SanctionKind::Ban && term.expires_at.is_none_or(|end| end > now)))
}

// A link never changes the audience of an outstanding decision. This also
// covers scheduled bans and bans scoped to a different game.
fn fixed() -> ApiError {
    ApiError::new(ErrorCode::Conflict, "Cannot change this account link")
}

/// Commit both live players' consent. Neither side can replace an existing link.
pub fn link(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    left: PlayerRef,
    right: PlayerRef,
    now: Timestamp,
) -> Result<(), ApiError> {
    if left == right {
        return Err(fixed());
    }
    for player in [left, right] {
        if partner(tx, network, player)?.is_some() || banned(tx, network, player, now)? {
            return Err(fixed());
        }
    }
    for (owner, peer) in [(left, right), (right, left)] {
        tx.put(
            PAIRS,
            &(network, owner),
            &Half {
                peer,
                erase_after_ban: false,
            },
            Some(0),
        )?;
    }
    Ok(())
}

/// Either owner can withdraw. A current or scheduled ban keeps the pair
/// in force, including across erasure and a subsequent new profile.
pub fn unlink(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    player: PlayerRef,
    now: Timestamp,
) -> Result<bool, ApiError> {
    let Some(other) = partner(tx, network, player)? else {
        return Ok(true);
    };
    if banned(tx, network, player, now)? || banned(tx, network, other, now)? {
        return Ok(false);
    }
    tx.delete(PAIRS, &(network, player), None)?;
    tx.delete(PAIRS, &(network, other), None)?;
    Ok(true)
}

// Keep the request independent of the login binding. A profile restored
// while a ban is active can consume that binding before retention runs.
pub(crate) fn erase(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    player: PlayerRef,
    now: Timestamp,
) -> Result<bool, ApiError> {
    if unlink(tx, network, player, now)? {
        return Ok(true);
    }
    let key = (network, player);
    let mut row = tx.get(PAIRS, &key)?.ok_or_else(gap)?;
    row.value.erase_after_ban = true;
    tx.put(PAIRS, &key, &row.value, Some(row.version))?;
    Ok(false)
}

pub(crate) fn retain(tx: &mut impl WriteTransaction, now: Timestamp) -> Result<(), ApiError> {
    let mut pending = Vec::new();
    tx.visit(PAIRS, |key, row| {
        if row.value.erase_after_ban {
            pending.push(key);
        }
        Ok(())
    })?;
    for (network, player) in pending {
        unlink(tx, network, player, now)?;
    }
    Ok(())
}
