use atoll_store::{ReadTransaction, WriteTransaction};
use atoll_types::{
    ApiError, NetworkId, Timestamp,
    moderation::Check,
    players::PlayerRef,
    social::{
        AudienceAction, FriendAction, FriendChange, Hide, InviteOutcome, PartyAction, PartyId,
        Preferences, SocialEventKind, SocialReceipt,
    },
};
use serde_json::Value;

use crate::{audience, conflict, queries::permitted, repository::Draft, unavailable};

const MAX_FRIENDS: usize = 200;
const MAX_REQUESTS: usize = 64;
const MAX_BLOCKS: usize = 256;
const MAX_OFFERS: usize = 32;

/// A command after authenticating the actor and resolving the network.
#[derive(Clone, Copy, Debug)]
pub enum Change {
    /// Transition one relationship.
    Friend(FriendChange),
    /// Change membership, an invitation or a party-local restriction.
    Party(PartyAction),
    /// Replace the caller's own preferences.
    Preferences(Preferences),
    /// Staff-only concealment. The subject is the target of the staff action.
    Hide(Hide),
}

impl Change {
    /// Resolve any caller-supplied reference in the authenticated directory.
    pub fn target(&self) -> Option<PlayerRef> {
        match self {
            Self::Friend(input) => Some(input.target),
            Self::Hide(input) => Some(input.target),
            Self::Party(PartyAction::Invite { request }) => Some(request.recipient),
            Self::Party(
                PartyAction::Transfer { member }
                | PartyAction::Kick { member }
                | PartyAction::Mute { member, .. },
            ) => Some(*member),
            _ => None,
        }
    }

    fn kind(&self) -> SocialEventKind {
        match self {
            Self::Friend(_) => SocialEventKind::Relationship,
            Self::Party(_) => SocialEventKind::Party,
            Self::Preferences(_) | Self::Hide(_) => SocialEventKind::Visibility,
        }
    }
}

/// Validate against a snapshot. Return the private preconditions for the plan
/// digest, never a player-facing representation.
pub fn preview(
    tx: &impl ReadTransaction,
    network: NetworkId,
    actor: PlayerRef,
    change: &Change,
    now: Timestamp,
) -> Result<Value, ApiError> {
    let draft = prepare(tx, network, actor, change, now)?;
    if matches!(
        change,
        Change::Friend(FriendChange {
            action: FriendAction::Block,
            ..
        })
    ) {
        // A block is unconditional on the previous relationship. A concurrent
        // acceptance cannot invalidate it. Still fence a later unblock and
        // recheck current ownership, limits and all reverse edges at apply.
        return Ok(Value::from(
            crate::repository::person(tx, network, actor)?.block_revision,
        ));
    }
    Ok(draft.observed())
}

/// Apply inside the registry's authorized write transaction, after comparing
/// [preview] to the reviewed plan. The caller commits audit and retry receipt
/// in this same transaction. Do not retry a command outside that boundary.
pub fn commit(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    actor: PlayerRef,
    change: &Change,
    now: Timestamp,
) -> Result<SocialReceipt, ApiError> {
    let draft = prepare(tx, network, actor, change, now)?;
    let revision = draft.save(tx, change.kind())?;
    let invite = match change {
        Change::Party(PartyAction::Invite { .. }) => Some(InviteOutcome::Pending),
        Change::Party(PartyAction::Accept { .. }) => Some(InviteOutcome::Accepted),
        Change::Party(PartyAction::Revoke { .. }) => Some(InviteOutcome::Revoked),
        Change::Party(PartyAction::Decline { .. }) => Some(InviteOutcome::Declined),
        _ => None,
    };
    Ok(SocialReceipt { revision, invite })
}

fn prepare(
    tx: &impl ReadTransaction,
    network: NetworkId,
    actor: PlayerRef,
    change: &Change,
    now: Timestamp,
) -> Result<Draft, ApiError> {
    let mut draft = Draft::new(network);
    match *change {
        Change::Preferences(settings) => draft.player(tx, actor)?.preferences = settings,
        Change::Hide(input) if input.target == actor => {
            draft.player(tx, actor)?.hidden = input.hidden
        }
        Change::Hide(_) => return Err(unavailable()),
        Change::Friend(input) => friend(tx, network, actor, input, now, &mut draft)?,
        Change::Party(action) => party(tx, network, actor, action, now, &mut draft)?,
    }
    Ok(draft)
}

fn friend(
    tx: &impl ReadTransaction,
    network: NetworkId,
    actor: PlayerRef,
    input: FriendChange,
    now: Timestamp,
    draft: &mut Draft,
) -> Result<(), ApiError> {
    let target = input.target;
    if actor == target {
        return Err(unavailable());
    }
    let mut us = draft.player(tx, actor)?.clone();
    let them = draft.player(tx, target)?;
    let full = us.friends.len() >= MAX_FRIENDS || them.friends.len() >= MAX_FRIENDS;
    let request = AudienceAction::FriendRequest;
    match input.action {
        FriendAction::Request => {
            if full
                || us.outgoing.len() >= MAX_REQUESTS
                || them.incoming.len() >= MAX_REQUESTS
                || us.friends.contains(&target)
                || us.incoming.contains(&target)
                || !audience(tx, network, actor, target, request, now)?
                || !us.outgoing.insert(target)
            {
                return Err(unavailable());
            }
            them.incoming.insert(actor);
        }
        FriendAction::Accept => {
            if full
                || !us.incoming.remove(&target)
                || !them.outgoing.remove(&actor)
                || !audience(tx, network, target, actor, request, now)?
                || !permitted(
                    tx,
                    network,
                    actor,
                    Check::Chat {
                        channel: "direct".into(),
                    },
                    now,
                )?
            {
                return Err(unavailable());
            }
            us.friends.insert(target);
            them.friends.insert(actor);
        }
        FriendAction::Refuse => {
            if !us.incoming.remove(&target) || !them.outgoing.remove(&actor) {
                return Err(unavailable());
            }
        }
        FriendAction::Remove => {
            if us.outgoing.remove(&target) {
                them.incoming.remove(&actor);
            } else if us.friends.remove(&target) {
                them.friends.remove(&actor);
            } else {
                return Err(unavailable());
            }
        }
        FriendAction::Block => {
            // Allow safety actions on existing edges, without turning a new
            // block into a probe for a concealed account.
            if them.hidden
                && !us.blocked.contains(&target)
                && !us.friends.contains(&target)
                && !us.incoming.contains(&target)
                && !us.outgoing.contains(&target)
            {
                return Err(unavailable());
            }
            if !us.blocked.contains(&target) && us.blocked.len() >= MAX_BLOCKS {
                return Err(unavailable());
            }
            us.set_block(target, true)?;
            us.friends.remove(&target);
            us.incoming.remove(&target);
            us.outgoing.remove(&target);
            them.friends.remove(&actor);
            them.incoming.remove(&actor);
            them.outgoing.remove(&actor);
        }
        FriendAction::Unblock => {
            if !us.set_block(target, false)? {
                return Err(unavailable());
            }
        }
    }
    let parties = [us.party, them.party];
    *draft.player(tx, actor)? = us;
    if input.action == FriendAction::Block {
        for id in parties.into_iter().flatten() {
            draft.edit(tx, id, |party| {
                party.block(actor, target);
                Ok(())
            })?;
        }
    }
    Ok(())
}

fn membership(
    tx: &impl ReadTransaction,
    draft: &mut Draft,
    player: PlayerRef,
    now: Timestamp,
) -> Result<Option<PartyId>, ApiError> {
    if let Some(id) = draft.player(tx, player)?.party {
        draft.expire(tx, id, now)?;
    }
    Ok(draft.player(tx, player)?.party)
}

fn party(
    tx: &impl ReadTransaction,
    network: NetworkId,
    actor: PlayerRef,
    action: PartyAction,
    now: Timestamp,
    draft: &mut Draft,
) -> Result<(), ApiError> {
    use PartyAction::*;
    let own = membership(tx, draft, actor, now)?;
    // Departures and refusals remain possible while restricted.
    if !matches!(action, Leave | Decline { .. } | Revoke { .. } | Disband)
        && !permitted(tx, network, actor, Check::Command { channel: None }, now)?
    {
        return Err(unavailable());
    }
    let id = match action {
        Create | Accept { .. } if own.is_some() => return Err(conflict()),
        Create => {
            draft.create(tx, actor)?;
            return joined(tx, draft, actor, now);
        }
        Accept { party, .. } | Decline { party, .. } => {
            if !draft.player(tx, actor)?.invites.contains(&party) {
                return Err(unavailable());
            }
            party
        }
        _ => own.ok_or_else(unavailable)?,
    };
    if let Invite { request } = action {
        let target = request.recipient;
        if !audience(tx, network, actor, target, AudienceAction::Invite, now)?
            || membership(tx, draft, target, now)?.is_some()
        {
            return Err(unavailable());
        }
        // Reclaim expired offers before testing the recipient's quota.
        if draft.player(tx, target)?.invites.len() >= MAX_OFFERS {
            for other in draft.player(tx, target)?.invites.clone() {
                draft.expire(tx, other, now)?;
            }
            if draft.player(tx, target)?.invites.len() >= MAX_OFFERS {
                return Err(unavailable());
            }
        }
    }
    // Blocking a leader must not protect a known member from local moderation.
    // Keep staff concealment absolute and never return a member in the receipt.
    if let Kick { member } | Mute { member, .. } = action
        && draft.player(tx, member)?.hidden
    {
        return Err(unavailable());
    }
    if let Transfer { member } = action
        && !audience(tx, network, actor, member, AudienceAction::Lookup, now)?
    {
        return Err(unavailable());
    }
    draft.edit(tx, id, |party| {
        party.expire(now)?;
        if matches!(action, Accept { .. })
            && !audience(
                tx,
                network,
                party.leader(),
                actor,
                AudienceAction::Invite,
                now,
            )?
        {
            return Err(unavailable());
        }
        party.apply(actor, &action, now)
    })?;
    if matches!(action, Accept { .. }) {
        joined(tx, draft, actor, now)?;
    }
    Ok(())
}

fn joined(
    tx: &impl ReadTransaction,
    draft: &mut Draft,
    actor: PlayerRef,
    now: Timestamp,
) -> Result<(), ApiError> {
    // Linked players may act off-server. Joining while disconnected must
    // never hold a seat indefinitely without a future disconnect event.
    let player = draft.player(tx, actor)?;
    let offers = player.invites.clone();
    if player.online.is_none() {
        let id = player.party.ok_or_else(conflict)?;
        draft.edit(tx, id, |party| party.session(actor, false, now))?;
    }
    for other in offers {
        draft.edit(tx, other, |party| party.remove(actor).map(|_| ()))?;
    }
    Ok(())
}
