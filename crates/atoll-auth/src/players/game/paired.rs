//! Each character must name the other on its own connection. No code sent
//! in chat, remembered name, shared address or client UUID is proof.

use std::time::Duration;

use atoll_moderation::feed::pairs;
use atoll_store::{WriteTransaction, WriteTx};
use atoll_types::{PlayerId, players::Edition};

use super::*;
use crate::players::{LOCAL, XBOX};

// Development logins live in separate namespaces and can only pair with
// each other. In particular a local name cannot bind a verified account.
fn compatible(java: PlayerId, bedrock: PlayerId) -> bool {
    matches!(
        (java.0.get_version_num(), bedrock.0.as_u64_pair().0),
        (4, XBOX) | (3, LOCAL)
    )
}

#[test]
fn local_players_cannot_attach_themselves_to_verified_characters() {
    let java = "00000000-0000-4000-8000-000000000001".parse().unwrap();
    let local_java = "00000000-0000-3000-8000-000000000001".parse().unwrap();
    let xbox = "61746f6c-6c00-8001-8000-000000000001".parse().unwrap();
    let local_bedrock = "61746f6c-6c00-8002-8000-000000000001".parse().unwrap();
    assert!(compatible(java, xbox));
    assert!(compatible(local_java, local_bedrock));
    assert!(!compatible(java, local_bedrock));
    assert!(!compatible(local_java, xbox));
    assert!(!compatible(xbox, java));
}

pub(super) fn share(
    tx: &mut WriteTx,
    session: &PlayerSession,
    player: PlayerRef,
    name: &str,
    now: Timestamp,
) -> Result<String, ApiError> {
    let me = session.subject();
    let network = me.network;
    let other = tx
        .get(NAMES, &(network, name.to_ascii_lowercase()))?
        .ok_or_else(unavailable)?;
    let other = Subject {
        network,
        player: other.value,
    };
    let peer = profile(tx, other)?.reference;
    if atoll_social::lookup(tx, network, Some(player), peer, now)?.is_none_or(|p| !p.online) {
        return Err(unavailable());
    }
    let mut mine = tx.get(LIVE, &me)?.ok_or_else(unavailable)?;
    let mut theirs = tx.get(LIVE, &other)?.ok_or_else(unavailable)?;
    let allowed = match (mine.value.edition, theirs.value.edition) {
        (Edition::Java, Edition::Bedrock) => compatible(me.player, other.player),
        (Edition::Bedrock, Edition::Java) => compatible(other.player, me.player),
        _ => false,
    };
    if !allowed || pairs::partner(tx, network, player)?.is_some() {
        return Err(unavailable());
    }
    let answer = if theirs
        .value
        .ban_offer
        .is_some_and(|(target, expires)| target == session.session().epoch && now < expires)
    {
        pairs::link(tx, network, player, peer, now)?;
        mine.value.ban_offer = None;
        theirs.value.ban_offer = None;
        tx.put(LIVE, &other, &theirs.value, Some(theirs.version))?;
        record(tx, other, "player.social")?;
        "Accounts linked. A ban on either account now applies to both. Use /link separate to undo this when neither account has a ban."
    } else {
        let until = now
            .checked_add(Duration::from_secs(300))
            .ok_or_else(unavailable)?;
        mine.value.ban_offer = Some((theirs.value.session.epoch, until));
        "Bans will apply to both accounts. Use /link bans with this character's name on the other account within five minutes. Use /link separate to cancel."
    };
    tx.put(LIVE, &me, &mine.value, Some(mine.version))?;
    record(tx, me, "player.social")?;
    Ok(answer.into())
}

pub(super) fn separate(
    tx: &mut WriteTx,
    me: Subject,
    player: PlayerRef,
    now: Timestamp,
) -> Result<String, ApiError> {
    if !pairs::unlink(tx, me.network, player, now)? {
        return Ok("You cannot separate accounts while a ban is active or scheduled.".into());
    }
    let mut mine = tx.get(LIVE, &me)?.ok_or_else(unavailable)?;
    mine.value.ban_offer = None;
    tx.put(LIVE, &me, &mine.value, Some(mine.version))?;
    record(tx, me, "player.social")?;
    Ok("The accounts are separate. Any pending request from this character was cancelled.".into())
}
