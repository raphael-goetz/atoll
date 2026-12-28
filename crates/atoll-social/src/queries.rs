//! Viewer-specific reads and trusted routing projections from a single snapshot.

use std::collections::BTreeSet;

use atoll_moderation::{decisions, policy::evaluate};
use atoll_store::ReadTransaction;
use atoll_types::{
    ApiError, GroupId, InstanceId, NetworkId, Timestamp,
    moderation::{AddressRange, Check, CheckContext, Restriction},
    players::{PlayerRef, SessionEpoch},
    social::{
        AudienceAction, FollowOutcome, FollowRequest, InviteOutcome, MoveRequest, MoveTarget,
        PartyId, PartyInvite, PartyRoster, Presence, SocialView,
    },
};

use crate::{
    conflict,
    policy::{self, Audience},
    repository::{PEOPLE, Person, current, person},
    sessions::{Online, PEERS, presence},
    unavailable,
};

/// The restrictions that can concern one player, read once for any number of
/// checks in the same transaction.
struct Terms {
    restrictions: Vec<Restriction>,
    /// Selectors of the player's own connection, once a check needs them.
    addresses: Option<BTreeSet<AddressRange>>,
}

impl Terms {
    fn read(
        tx: &impl ReadTransaction,
        network: NetworkId,
        subject: PlayerRef,
    ) -> Result<Self, ApiError> {
        Ok(Self {
            restrictions: decisions::restrictions(tx, network, subject)?,
            addresses: None,
        })
    }

    fn allow(
        &mut self,
        tx: &impl ReadTransaction,
        network: NetworkId,
        subject: PlayerRef,
        check: Check,
        route: Option<&Online>,
        now: Timestamp,
    ) -> Result<bool, ApiError> {
        let mut context = CheckContext::new(subject, check);
        if let Some(route) = route {
            context.server = Some(route.server);
            context.group = route.group;
        }
        // Missing route or peer facts fail closed when a restriction requires them.
        let decision = evaluate(&self.restrictions, &context, now);
        if !decision.incomplete {
            return Ok(decision.allowed);
        }
        if self.addresses.is_none() {
            self.addresses = tx.get(PEERS, &(network, subject))?.map(|row| row.value);
        }
        let Some(addresses) = &self.addresses else {
            return Ok(decision.allowed);
        };
        // For following, the destination belongs to the leader but peer
        // selectors always belong to the moving player.
        context.addresses.clone_from(addresses);
        Ok(evaluate(&self.restrictions, &context, now).allowed)
    }
}

fn moderation(
    tx: &impl ReadTransaction,
    network: NetworkId,
    subject: PlayerRef,
    check: Check,
    route: Option<&Online>,
    now: Timestamp,
) -> Result<bool, ApiError> {
    Terms::read(tx, network, subject)?.allow(tx, network, subject, check, route, now)
}

pub(super) fn permitted(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: PlayerRef,
    check: Check,
    now: Timestamp,
) -> Result<bool, ApiError> {
    let owner = person(tx, network, player)?;
    moderation(tx, network, player, check, owner.online.as_ref(), now)
}

/// Recheck that a captured solo has not joined a party during a handoff.
/// The admission writer separately verifies the current arrival epoch.
pub fn remains_solo(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: PlayerRef,
) -> Result<bool, ApiError> {
    let owner = person(tx, network, player)?;
    Ok(owner.online.is_some() && owner.party.is_none())
}

/// Capture the complete current party at enqueue under the verified epoch.
pub fn waiting_party(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: PlayerRef,
    epoch: SessionEpoch,
    now: Timestamp,
) -> Result<Option<PartyRoster>, ApiError> {
    let owner = person(tx, network, player)?;
    if owner.online.is_none_or(|s| s.epoch != epoch) {
        return Err(conflict());
    }
    match owner.party {
        Some(id) => roster(tx, network, id, now)?.map(Some).ok_or_else(conflict),
        None => Ok(None),
    }
}

/// Verify limbo ownership and sanctions at enqueue, including a selected
/// mode's group. An untargeted queue uses the holding proxy's group.
pub fn waiting_allowed(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: PlayerRef,
    epoch: SessionEpoch,
    group: Option<GroupId>,
    now: Timestamp,
) -> Result<bool, ApiError> {
    let Some(mut route) = person(tx, network, player)?
        .online
        .filter(|s| s.epoch == epoch)
    else {
        return Ok(false);
    };
    route.group = group.or_else(|| Some(GroupId::from_ulid(route.server.into_ulid())));
    moderation(tx, network, player, Check::Login, Some(&route), now)
}

/// Which of these groups the player could wait for from the proxy itself, with
/// the checks of [waiting_allowed]. Nothing is allowed under another epoch.
pub fn waiting_groups(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: PlayerRef,
    epoch: SessionEpoch,
    proxy: InstanceId,
    groups: impl IntoIterator<Item = GroupId>,
    now: Timestamp,
) -> Result<BTreeSet<GroupId>, ApiError> {
    let mut allowed = BTreeSet::new();
    let Some(mut route) = person(tx, network, player)?
        .online
        .filter(|s| s.epoch == epoch)
    else {
        return Ok(allowed);
    };
    // Whoever is confined to a server may stay there, but not wait elsewhere.
    route.server = proxy;
    let mut terms = Terms::read(tx, network, player)?;
    for group in groups {
        route.group = Some(group);
        if terms.allow(tx, network, player, Check::Login, Some(&route), now)? {
            allowed.insert(group);
        }
    }
    Ok(allowed)
}

/// Recheck a verified owner's epoch and destination sanctions inside the seat
/// transaction. The caller supplies the group and instance from the trusted
/// directory. Only the current session can supply the moving player's peer facts.
pub fn admission_allowed(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: PlayerRef,
    epoch: SessionEpoch,
    (group, server): (GroupId, InstanceId),
    check: Check,
    now: Timestamp,
) -> Result<bool, ApiError> {
    if !check.is_admission() {
        return Ok(false);
    }
    let Some(mut route) = person(tx, network, player)?
        .online
        .filter(|s| s.epoch == epoch)
    else {
        return Ok(false);
    };
    route.group = Some(group);
    route.server = server;
    moderation(tx, network, player, check, Some(&route), now)
}

fn facts(
    (sender, from): (PlayerRef, &Person),
    (recipient, to): (PlayerRef, &Person),
    sanctions_allow: bool,
) -> Audience {
    Audience {
        sender: from.preferences,
        recipient: to.preferences,
        sender_hidden: from.hidden,
        recipient_hidden: to.hidden,
        sender_blocks: from.blocked.contains(&recipient),
        recipient_blocks: to.blocked.contains(&sender),
        friends: from.friends.contains(&recipient) && to.friends.contains(&sender),
        same_party: false,
        group_muted: false,
        sanctions_allow,
    }
}

fn allows(
    tx: &impl ReadTransaction,
    network: NetworkId,
    (sender, from): (PlayerRef, &Person),
    (recipient, to): (PlayerRef, &Person),
    action: AudienceAction,
    now: Timestamp,
) -> Result<bool, ApiError> {
    let check = match action {
        AudienceAction::Lookup => Check::Command { channel: None },
        AudienceAction::FriendRequest | AudienceAction::DirectMessage => Check::Chat {
            channel: "direct".into(),
        },
        AudienceAction::Invite | AudienceAction::PartyMessage => Check::Chat {
            channel: "party".into(),
        },
        AudienceAction::Follow => Check::Follow,
    };
    let route = if action == AudienceAction::Follow {
        to
    } else {
        from
    };
    // A channel mute restricts dispatch, not receipt. For two-way contact,
    // also check the recipient's ban and confinement policy without a channel.
    let permitted = moderation(tx, network, sender, check, route.online.as_ref(), now)?
        && (action == AudienceAction::Lookup
            || moderation(
                tx,
                network,
                recipient,
                Check::Command { channel: None },
                to.online.as_ref(),
                now,
            )?);
    let mut pair = facts((sender, from), (recipient, to), permitted);
    if matches!(
        action,
        AudienceAction::PartyMessage | AudienceAction::Follow
    ) && let Some(id) = from.party
        && to.party == Some(id)
        && let Some(party) = current(tx, network, id, now)?
    {
        pair.same_party = party.members().contains(&sender) && party.members().contains(&recipient);
        pair.group_muted = party.muted(sender);
        if action == AudienceAction::Follow && party.leader() != recipient {
            return Ok(false);
        }
    }
    Ok(policy::allows(action, &pair))
}

/// Recheck one contact against the latest relationships, visibility, party
/// membership and effective moderation policy. Expose only a generic denial.
pub fn audience(
    tx: &impl ReadTransaction,
    network: NetworkId,
    sender: PlayerRef,
    recipient: PlayerRef,
    action: AudienceAction,
    now: Timestamp,
) -> Result<bool, ApiError> {
    let from = person(tx, network, sender)?;
    let to = person(tx, network, recipient)?;
    allows(tx, network, (sender, &from), (recipient, &to), action, now)
}

/// Whether staff concealed this person. Someone without a social record is not
/// concealed. Lists of people leave concealed ones out.
pub fn concealed(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: PlayerRef,
) -> Result<bool, ApiError> {
    Ok(person(tx, network, player)?.hidden)
}

/// Resolve a directory-verified reference. Only authorized staff may supply
/// `None` as viewer. Even staff never receive a concealed identity here.
pub fn lookup(
    tx: &impl ReadTransaction,
    network: NetworkId,
    viewer: Option<PlayerRef>,
    target: PlayerRef,
    now: Timestamp,
) -> Result<Option<Presence>, ApiError> {
    let Some(row) = tx.get(PEOPLE, &(network, target))? else {
        return Ok(None);
    };
    let subject = row.value;
    let visible = match viewer {
        None => !subject.hidden,
        Some(player) => {
            let from = person(tx, network, player)?;
            allows(
                tx,
                network,
                (player, &from),
                (target, &subject),
                AudienceAction::Lookup,
                now,
            )?
        }
    };
    Ok(visible.then(|| presence(&subject)))
}

fn filter(
    players: &BTreeSet<PlayerRef>,
    visible: impl Fn(PlayerRef) -> Result<bool, ApiError>,
) -> Result<Vec<PlayerRef>, ApiError> {
    let mut result = Vec::new();
    for &player in players {
        if visible(player)? {
            result.push(player);
        }
    }
    Ok(result)
}

/// Read only contacts and offers indexed by the authenticated player. Resolve
/// expired grace periods and filter hidden identities before returning a view.
pub fn overview(
    tx: &impl ReadTransaction,
    network: NetworkId,
    actor: PlayerRef,
    now: Timestamp,
) -> Result<SocialView, ApiError> {
    let (revision, owner) = tx
        .get(PEOPLE, &(network, actor))?
        .map(|row| (row.version, row.value))
        .unwrap_or_default();
    let can_lookup = moderation(
        tx,
        network,
        actor,
        Check::Command { channel: None },
        owner.online.as_ref(),
        now,
    )?;
    let visible = |id| {
        let target = person(tx, network, id)?;
        let pair = facts((actor, &owner), (id, &target), can_lookup);
        Ok(policy::allows(AudienceAction::Lookup, &pair))
    };
    let mut party = None;
    if let Some(id) = owner.party
        && let Some(group) = current(tx, network, id, now)?
        && group.members().contains(&actor)
    {
        let mut audience = BTreeSet::new();
        for &member in group.members() {
            if visible(member)? {
                audience.insert(member);
            }
        }
        if group.leader() == actor {
            for offer in group.invites() {
                if visible(offer.recipient)? {
                    audience.insert(offer.recipient);
                }
            }
        }
        party = Some(group.view(actor, |id| audience.contains(&id)));
    }
    let mut invites = Vec::new();
    for &id in &owner.invites {
        if let Some(group) = current(tx, network, id, now)?
            && let Some(offer) = group
                .invites()
                .iter()
                .find(|offer| offer.recipient == actor)
        {
            let from = person(tx, network, offer.inviter)?;
            if allows(
                tx,
                network,
                (offer.inviter, &from),
                (actor, &owner),
                AudienceAction::Invite,
                now,
            )? {
                invites.push(*offer);
            }
        }
    }
    Ok(SocialView {
        revision,
        preferences: owner.preferences,
        presence: presence(&owner),
        friends: filter(&owner.friends, visible)?,
        incoming: filter(&owner.incoming, |sender| {
            let from = person(tx, network, sender)?;
            allows(
                tx,
                network,
                (sender, &from),
                (actor, &owner),
                AudienceAction::FriendRequest,
                now,
            )
        })?,
        outgoing: filter(&owner.outgoing, visible)?,
        blocked: filter(&owner.blocked, |id| Ok(!person(tx, network, id)?.hidden))?,
        party,
        invites,
    })
}

/// Recheck a previously projected offer immediately before in-game delivery.
/// Only Pending may be displayed. A transfer, superseding offer, block or
/// policy change invalidates queued work even if its event was already read.
pub fn invite_delivery(
    tx: &impl ReadTransaction,
    network: NetworkId,
    recipient: PlayerRef,
    epoch: SessionEpoch,
    offer: &PartyInvite,
    now: Timestamp,
) -> Result<InviteOutcome, ApiError> {
    let owner = person(tx, network, recipient)?;
    if recipient != offer.recipient
        || owner.online.is_none_or(|active| active.epoch != epoch)
        || !audience(
            tx,
            network,
            offer.inviter,
            recipient,
            AudienceAction::Invite,
            now,
        )?
    {
        return Ok(InviteOutcome::Unavailable);
    }
    if now >= offer.expires_at {
        return Ok(InviteOutcome::Expired);
    }
    let pending = owner.invites.contains(&offer.party)
        && current(tx, network, offer.party, now)?.is_some_and(|p| p.invites().contains(offer));
    Ok(if pending {
        InviteOutcome::Pending
    } else {
        InviteOutcome::Unavailable
    })
}

/// Check automatic following at the edge. Verify visibility before reporting
/// staleness. Even an eligible move still needs a fresh routing reservation.
pub fn follow(
    tx: &impl ReadTransaction,
    network: NetworkId,
    follower: PlayerRef,
    request: FollowRequest,
    now: Timestamp,
) -> Result<FollowOutcome, ApiError> {
    let from = person(tx, network, follower)?;
    let to = person(tx, network, request.leader)?;
    if follower == request.leader
        || from.party != Some(request.party)
        || !allows(
            tx,
            network,
            (follower, &from),
            (request.leader, &to),
            AudienceAction::Follow,
            now,
        )?
    {
        return Ok(FollowOutcome::Unavailable);
    }
    let (Some(source), Some(destination)) = (from.online, to.online) else {
        return Ok(FollowOutcome::Unavailable);
    };
    let Some(party) = current(tx, network, request.party, now)? else {
        return Ok(FollowOutcome::Unavailable);
    };
    if source.epoch != request.follower_epoch
        || destination.epoch != request.leader_epoch
        || party.revision() != request.membership_revision
    {
        return Ok(FollowOutcome::Stale);
    }
    Ok(match (source.activity, destination.activity) {
        (Some(a), Some(b)) if policy::eligible(a, b) => FollowOutcome::Eligible(MoveRequest {
            player: follower,
            epoch: source.epoch,
            target: MoveTarget::PartyLeader(request),
        }),
        _ => FollowOutcome::Ineligible,
    })
}

/// Read the complete current roster for trusted routing, including offline
/// members in grace. Never return this projection to a player.
pub fn roster(
    tx: &impl ReadTransaction,
    network: NetworkId,
    id: PartyId,
    now: Timestamp,
) -> Result<Option<PartyRoster>, ApiError> {
    Ok(current(tx, network, id, now)?.map(|party| party.roster()))
}

/// Recheck the whole roster inside the reservation transaction. Reject a stale
/// revision, disconnected member or current restriction without splitting the
/// party. Routing must still check every session and the proposed destination
/// under its regular admission, maintenance, access, capacity and queue policy.
pub fn reservation_roster(
    tx: &impl ReadTransaction,
    network: NetworkId,
    id: PartyId,
    expected_revision: u64,
    now: Timestamp,
) -> Result<PartyRoster, ApiError> {
    let party = roster(tx, network, id, now)?.ok_or_else(conflict)?;
    if party.revision != expected_revision || !party.reconnecting.is_empty() {
        return Err(conflict());
    }
    for &member in &party.members {
        let owner = person(tx, network, member)?;
        if owner.party != Some(id) || owner.online.is_none() {
            return Err(conflict());
        }
        if !moderation(
            tx,
            network,
            member,
            Check::PartyMove,
            owner.online.as_ref(),
            now,
        )? {
            return Err(unavailable());
        }
    }
    Ok(party)
}
