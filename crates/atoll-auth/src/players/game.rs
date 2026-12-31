//! Trusted game-session adapter. Neither the edge command nor a player name
//! selects the actor. A validated session never becomes a staff or linked
//! principal. The directory lookup, policy and mutation share one transaction.

use std::collections::{BTreeMap, BTreeSet};

use atoll_social::{Change, unavailable};
use atoll_store::{ReadTransaction, Storage};
use atoll_types::{
    ApiError, InstanceId, NetworkId, Timestamp,
    players::PlayerRef,
    social::{
        Category, FollowOutcome, FollowRequest, FriendAction, FriendChange, InviteId,
        InviteOutcome, InviteRequest, PartyAction, Visibility,
    },
};
use serde::{Deserialize, Serialize};

use super::{LIVE, NAMES, PROFILES, PlayerSession, Subject, record, resolve, sessions};
use crate::Authenticator;

mod paired;

/// The only player commands accepted on the authenticated game edge.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    /// List visible contacts and pending friendship requests.
    Friends,
    /// List the viewer-filtered party and visible invitations.
    Party,
    /// Show coarse presence for a visible name.
    Lookup(String),
    /// Change one friendship or block.
    Friend(FriendAction, String),
    /// Form a new party.
    Create,
    /// Offer a place to a visible recipient.
    Invite(String),
    /// Respond to the exact offer, never a later replacement.
    Accept(InviteId),
    /// Decline a specific offer.
    Decline(InviteId),
    /// Withdraw an offer as leader.
    Revoke(InviteId),
    /// Leave the current party.
    Leave,
    /// End the party as leader.
    Disband,
    /// Remove a member as leader.
    Kick(String),
    /// Hand leadership to a current member.
    Transfer(String),
    /// Change one member's party-local mute.
    Mute(String, bool),
    /// Change one of the actor's contact settings.
    Privacy(Setting, Visibility),
    /// Present a staff account's code. Shows the account, links nothing yet.
    Link(String),
    /// Agree to the link that was shown last.
    ConfirmLink,
    /// Remove this character's staff link.
    RemoveLink,
    /// Get a code that links a Discord account, or see the current link.
    LinkDiscord,
    /// Remove this character's Discord link and any open code.
    RemoveDiscord,
    /// Ask to share bans with this live character, or reciprocate its request.
    ShareBans(String),
    /// Cancel an offer or remove a link with no outstanding bans.
    Separate,
}

/// Player-controlled preferences. This deliberately excludes staff concealment.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Setting {
    /// Who can see this player's presence.
    Presence,
    /// Who can send friend requests.
    Requests,
    /// Who can issue invitations.
    Invites,
    /// Who can contact this player.
    Messages,
    /// Who can follow this leader.
    Follow,
}

/// Private delivery to an owning edge. Never display routing facts.
#[derive(Default, Serialize, Deserialize)]
pub struct Inbox {
    /// Pending offers keyed by exact generation, with visible inviter names.
    pub offers: BTreeMap<InviteId, String>,
    /// Current visible incoming requests.
    pub requests: BTreeSet<String>,
    /// Eligible party move to evaluate through ordinary admission.
    pub follow: Option<Follow>,
}

/// Proposed destination. This grants no seat or privilege.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Follow {
    /// Both epochs and the exact reviewed party.
    pub request: FollowRequest,
    /// Leader's confirmed backend, never the holding proxy.
    pub server: InstanceId,
}

fn profile(tx: &impl ReadTransaction, subject: Subject) -> Result<super::PlayerRecord, ApiError> {
    Ok(tx.get(PROFILES, &subject)?.ok_or_else(unavailable)?.value)
}

fn actor(tx: &impl ReadTransaction, session: &PlayerSession) -> Result<PlayerRef, ApiError> {
    let subject = session.subject();
    sessions::current(tx, subject, session.session().epoch)?;
    Ok(profile(tx, subject)?.reference)
}

fn by_name(
    tx: &impl ReadTransaction,
    network: NetworkId,
    name: &str,
) -> Result<PlayerRef, ApiError> {
    if name.chars().nth(16).is_some() || name.is_empty() {
        return Err(unavailable());
    }
    let player = tx
        .get(NAMES, &(network, name.to_ascii_lowercase()))?
        .ok_or_else(unavailable)?
        .value;
    Ok(profile(tx, Subject { network, player })?.reference)
}

fn display(
    tx: &impl ReadTransaction,
    network: NetworkId,
    id: PlayerRef,
) -> Result<String, ApiError> {
    let record = profile(tx, resolve(tx, network, id)?)?;
    Ok(if record.former_name {
        // Otherwise two people in one list would have the same name.
        format!("{} (former name)", record.profile.name)
    } else {
        record.profile.name
    })
}

fn list(
    tx: &impl ReadTransaction,
    network: NetworkId,
    actor: PlayerRef,
    friends: bool,
) -> Result<String, ApiError> {
    let view = atoll_social::overview(tx, network, actor, Timestamp::now())?;
    let name = |id| display(tx, network, id);
    let names = |ids: Vec<PlayerRef>| -> Result<String, ApiError> {
        if ids.is_empty() {
            return Ok("none".into());
        }
        Ok(ids
            .into_iter()
            .map(name)
            .collect::<Result<Vec<_>, _>>()?
            .join(", "))
    };
    if friends {
        return Ok(format!(
            "Friends: {}. Incoming: {}. Sent: {}. Blocked: {}.",
            names(view.friends)?,
            names(view.incoming)?,
            names(view.outgoing)?,
            names(view.blocked)?
        ));
    }
    let mut result = String::new();
    if let Some(party) = view.party {
        let leader = party
            .leader
            .map(name)
            .transpose()?
            .unwrap_or_else(|| "unavailable".into());
        result = format!(
            "Party leader: {leader}. Members: {}. Muted: {}.",
            names(party.members)?,
            names(party.muted)?
        );
        for offer in party.invites {
            result.push_str(&format!(
                " Sent to {} ({}).",
                name(offer.recipient)?,
                offer.id
            ));
        }
    } else {
        result.push_str("No party.");
    }
    for offer in view.invites {
        result.push_str(&format!(
            " Invitation from {} ({}).",
            name(offer.inviter)?,
            offer.id
        ));
    }
    Ok(result)
}

fn change(
    tx: &impl ReadTransaction,
    network: NetworkId,
    actor: PlayerRef,
    command: Command,
    now: Timestamp,
) -> Result<Change, ApiError> {
    let target = |name: &str| by_name(tx, network, name);
    Ok(Change::Party(match command {
        Command::Friend(action, name) => {
            return Ok(Change::Friend(FriendChange {
                action,
                target: target(&name)?,
            }));
        }
        Command::Create => PartyAction::Create,
        Command::Invite(name) => PartyAction::Invite {
            request: InviteRequest {
                recipient: target(&name)?,
            },
        },
        Command::Accept(invite) | Command::Decline(invite) => {
            let party = atoll_social::overview(tx, network, actor, now)?
                .invites
                .into_iter()
                .find(|offer| offer.id == invite)
                .ok_or_else(unavailable)?
                .party;
            if matches!(command, Command::Accept(_)) {
                PartyAction::Accept { party, invite }
            } else {
                PartyAction::Decline { party, invite }
            }
        }
        Command::Revoke(invite) => PartyAction::Revoke { invite },
        Command::Leave => PartyAction::Leave,
        Command::Disband => PartyAction::Disband,
        Command::Kick(name) => PartyAction::Kick {
            member: target(&name)?,
        },
        Command::Transfer(name) => PartyAction::Transfer {
            member: target(&name)?,
        },
        Command::Mute(name, muted) => PartyAction::Mute {
            member: target(&name)?,
            muted,
        },
        Command::Privacy(setting, value) => {
            let mut preferences = atoll_social::overview(tx, network, actor, now)?.preferences;
            match setting {
                Setting::Presence => preferences.visibility = value,
                Setting::Requests => preferences.friend_requests = value,
                Setting::Invites => preferences.invites = value,
                Setting::Messages => preferences.messages = value,
                Setting::Follow => preferences.follow = value,
            }
            return Ok(Change::Preferences(preferences));
        }
        Command::Friends
        | Command::Party
        | Command::Lookup(_)
        | Command::Link(_)
        | Command::ConfirmLink
        | Command::RemoveLink
        | Command::LinkDiscord
        | Command::ShareBans(_)
        | Command::Separate
        | Command::RemoveDiscord => {
            return Err(unavailable());
        }
    }))
}

impl Authenticator {
    /// Execute a narrow command for this exact verified connection.
    /// The caller must map failures to one generic, non-enumerating denial.
    pub fn game_command(
        &self,
        session: &PlayerSession,
        command: Command,
    ) -> Result<String, ApiError> {
        let subject = session.subject();
        let network = subject.network;
        match command {
            Command::Party | Command::Friends => self.store.read(|tx| {
                Ok(list(
                    tx,
                    network,
                    actor(tx, session)?,
                    matches!(command, Command::Friends),
                )?)
            }),
            Command::Lookup(name) => self.store.read(|tx| {
                let viewer = actor(tx, session)?;
                let target = by_name(tx, network, &name)?;
                let seen =
                    atoll_social::lookup(tx, network, Some(viewer), target, Timestamp::now())?
                        .ok_or_else(unavailable)?;
                let status = match seen.destination {
                    Some(Category::Lobby) => "in a lobby",
                    Some(Category::Game) => "in a game",
                    Some(Category::Queue) => "in a queue",
                    None if seen.online => "online",
                    None => "offline",
                };
                Ok(format!("{} is {status}.", display(tx, network, target)?))
            }),
            Command::ShareBans(name) => self.store.write(|tx| {
                let player = actor(tx, session)?;
                Ok(paired::share(tx, session, player, &name, Timestamp::now())?)
            }),
            Command::Separate => self.store.write(|tx| {
                let player = actor(tx, session)?;
                Ok(paired::separate(tx, subject, player, Timestamp::now())?)
            }),
            Command::Link(code) => self.store.write(|tx| {
                actor(tx, session)?;
                Ok(super::console::link(tx, subject, &code, Timestamp::now())?)
            }),
            Command::ConfirmLink => self.store.write(|tx| {
                actor(tx, session)?;
                Ok(super::console::confirm_link(tx, subject, Timestamp::now())?)
            }),
            Command::RemoveLink => self.store.write(|tx| {
                actor(tx, session)?;
                Ok(super::console::remove_link(tx, subject)?)
            }),
            Command::LinkDiscord => self.store.write(|tx| {
                actor(tx, session)?;
                Ok(super::discord::issue(tx, subject, Timestamp::now())?)
            }),
            Command::RemoveDiscord => self.store.write(|tx| {
                actor(tx, session)?;
                Ok(super::discord::remove(tx, subject)?)
            }),
            _ => self.store.write(|tx| {
                let player = actor(tx, session)?;
                let now = Timestamp::now();
                let change = change(tx, network, player, command, now)?;
                atoll_social::commit(tx, network, player, &change, now)?;
                record(tx, subject, "player.social")?;
                Ok("Social request completed.".into())
            }),
        }
        .map_err(Into::into)
    }

    /// Resolve authorized pending contacts at the current epoch. The host can
    /// skip unchanged reads by keeping the returned network revision per epoch.
    pub fn game_inbox(
        &self,
        session: &PlayerSession,
        after: Option<u64>,
    ) -> Result<(u64, Option<Inbox>), ApiError> {
        let network = session.subject().network;
        let epoch = session.session().epoch;
        self.store
            .read(|tx| {
                let player = actor(tx, session)?;
                let revision = atoll_social::revision(tx, network)?;
                if after == Some(revision) {
                    return Ok((revision, None));
                }
                let now = Timestamp::now();
                let view = atoll_social::overview(tx, network, player, now)?;
                let mut inbox = Inbox::default();
                for offer in view.invites {
                    if atoll_social::invite_delivery(tx, network, player, epoch, &offer, now)?
                        == InviteOutcome::Pending
                    {
                        inbox
                            .offers
                            .insert(offer.id, display(tx, network, offer.inviter)?);
                    }
                }
                for sender in view.incoming {
                    inbox.requests.insert(display(tx, network, sender)?);
                }
                if let Some(party) = view.party
                    && let Some(leader) = party.leader.filter(|id| *id != player)
                    && let Some(row) = tx.get(LIVE, &resolve(tx, network, leader)?)?
                {
                    let request = FollowRequest {
                        follower_epoch: epoch,
                        leader,
                        leader_epoch: row.value.session.epoch,
                        party: party.party,
                        membership_revision: party.revision,
                    };
                    let server = row.value.session.destination.backend;
                    if server != row.value.session.destination.proxy
                        && matches!(
                            atoll_social::follow(tx, network, player, request, now)?,
                            FollowOutcome::Eligible(_)
                        )
                    {
                        inbox.follow = Some(Follow { request, server });
                    }
                }
                Ok((revision, Some(inbox)))
            })
            .map_err(Into::into)
    }

    /// Check eligibility immediately before a directed follow.
    pub fn game_follow(&self, session: &PlayerSession, follow: Follow) -> Result<(), ApiError> {
        self.store
            .read(|tx| Ok(check_follow(tx, session, follow.request, follow.server)?))
            .map_err(Into::into)
    }
}

pub(super) fn check_follow(
    tx: &impl ReadTransaction,
    session: &PlayerSession,
    request: FollowRequest,
    server: InstanceId,
) -> Result<(), ApiError> {
    let network = session.subject().network;
    let follower = actor(tx, session)?;
    let now = Timestamp::now();
    if session.session().epoch != request.follower_epoch
        || session.session().destination.backend == server
        || !matches!(
            atoll_social::follow(tx, network, follower, request, now)?,
            FollowOutcome::Eligible(_)
        )
    {
        return Err(unavailable());
    }
    let leader = sessions::current(
        tx,
        resolve(tx, network, request.leader)?,
        request.leader_epoch,
    )?;
    if leader.destination.backend != server || leader.destination.proxy == server {
        return Err(unavailable());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
