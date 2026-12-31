//! Unsigned command adapter and private, epoch-fenced delivery on one socket.

use atoll_auth::players::game::{Command, Follow, Inbox, Setting};
use atoll_types::{
    players::SessionEpoch,
    social::{FriendAction, InviteId, Visibility},
};
use std::{collections::BTreeSet, future::pending};
use tokio::sync::mpsc;

use super::Play;
use crate::{
    ProxyError,
    sanctions::social::{Notification, destination},
};

const FRIEND: &str =
    "Use /friend list or /friend <request|accept|refuse|remove|block|unblock|lookup> <name>";
const PARTY: &str = "Use /party <list|create|leave|disband>, /party <invite|kick|transfer|mute|unmute> <name>, or /party <accept|decline|revoke> <invitation>";
const PRIVACY: &str =
    "Use /privacy <presence|requests|invites|messages|follow> <everyone|friends|nobody>";
const LINK: &str = "Use /link bans <name> on both characters to share bans or /link separate to undo it. Use /link discord or /link discord remove for Discord. Staff use /link <code>, /link confirm or /link remove";
const DENIED: &str = "Social action unavailable";

fn parse(command: &str) -> Option<Result<Command, &'static str>> {
    let mut args = command.split_ascii_whitespace();
    let verb = args.next()?;
    let action = args.next();
    let target = args.next();
    let usage = match verb {
        "friend" => FRIEND,
        "party" if action != Some("chat") => PARTY,
        "privacy" => PRIVACY,
        "link" => LINK,
        _ => return None,
    };
    if args.next().is_some() || command.len() > 128 {
        return Some(Err(usage));
    }
    let invitation = |id: &str| id.parse::<InviteId>().map_err(|_| PARTY);
    Some(match (verb, action, target) {
        ("link", Some("bans"), Some(name)) => Ok(Command::ShareBans(name.into())),
        ("link", Some("bans"), None) => Err(LINK),
        ("link", Some("separate"), None) => Ok(Command::Separate),
        ("link", Some("confirm"), None) => Ok(Command::ConfirmLink),
        ("link", Some("discord"), None) => Ok(Command::LinkDiscord),
        ("link", Some("discord"), Some("remove")) => Ok(Command::RemoveDiscord),
        ("link", Some("remove"), None) => Ok(Command::RemoveLink),
        ("link", Some(code), None) => Ok(Command::Link(code.into())),
        ("friend", None | Some("list"), None) => Ok(Command::Friends),
        ("friend", Some("lookup"), Some(name)) => Ok(Command::Lookup(name.into())),
        ("friend", Some(action), Some(name)) => {
            let action = match action {
                "request" => FriendAction::Request,
                "accept" => FriendAction::Accept,
                "refuse" => FriendAction::Refuse,
                "remove" => FriendAction::Remove,
                "block" => FriendAction::Block,
                "unblock" => FriendAction::Unblock,
                _ => return Some(Err(FRIEND)),
            };
            Ok(Command::Friend(action, name.into()))
        }
        ("party", None | Some("list"), None) => Ok(Command::Party),
        ("party", Some("create"), None) => Ok(Command::Create),
        ("party", Some("disband"), None) => Ok(Command::Disband),
        ("party", Some("leave"), None) => Ok(Command::Leave),
        ("party", Some("invite"), Some(name)) => Ok(Command::Invite(name.into())),
        ("party", Some("kick"), Some(name)) => Ok(Command::Kick(name.into())),
        ("party", Some("transfer"), Some(name)) => Ok(Command::Transfer(name.into())),
        ("party", Some("mute" | "unmute"), Some(name)) => {
            Ok(Command::Mute(name.into(), action == Some("mute")))
        }
        ("party", Some("accept"), Some(id)) => invitation(id).map(Command::Accept),
        ("party", Some("decline"), Some(id)) => invitation(id).map(Command::Decline),
        ("party", Some("revoke"), Some(id)) => invitation(id).map(Command::Revoke),
        ("privacy", Some(setting), Some(value)) => {
            let setting = match setting {
                "presence" => Setting::Presence,
                "requests" => Setting::Requests,
                "invites" => Setting::Invites,
                "messages" => Setting::Messages,
                "follow" => Setting::Follow,
                _ => return Some(Err(PRIVACY)),
            };
            let value = match value {
                "everyone" => Visibility::Everyone,
                "friends" => Visibility::Friends,
                "nobody" => Visibility::Nobody,
                _ => return Some(Err(PRIVACY)),
            };
            Ok(Command::Privacy(setting, value))
        }
        _ => Err(usage),
    })
}

#[derive(Default)]
pub(super) struct Notices {
    receiver: Option<mpsc::Receiver<Notification>>,
    requests: BTreeSet<String>,
    offers: BTreeSet<InviteId>,
    leader: Option<SessionEpoch>,
}

impl Notices {
    pub(super) fn invitations(&self) -> Vec<String> {
        self.offers.iter().map(ToString::to_string).collect()
    }

    pub(super) fn new(receiver: Option<mpsc::Receiver<Notification>>) -> Self {
        Self {
            receiver,
            ..Self::default()
        }
    }
    pub(super) async fn recv(&mut self) -> Option<Notification> {
        match &mut self.receiver {
            Some(receiver) => receiver.recv().await,
            None => pending().await,
        }
    }

    fn messages(&mut self, inbox: &Inbox) -> String {
        let mut lines = Vec::new();
        for (id, name) in &inbox.offers {
            if !self.offers.contains(id) {
                lines.push(format!(
                    "{name} invited you to a party. Use /party accept {id} or /party decline {id}"
                ));
            }
        }
        for name in inbox.requests.difference(&self.requests) {
            lines.push(format!(
                "{name} sent a friend request. Use /friend accept {name} or /friend refuse {name}"
            ));
        }
        self.offers = inbox.offers.keys().copied().collect();
        self.requests.clone_from(&inbox.requests);
        lines.join("\n")
    }
}

impl Play<'_> {
    pub(super) async fn social_command(&self, command: &str) -> Option<String> {
        self.target.gate.epoch()?;
        Some(match parse(command)? {
            Ok(command) => self
                .target
                .gate
                .social(command)
                .await
                .unwrap_or_else(|| DENIED.into()),
            Err(usage) => usage.into(),
        })
    }

    pub(super) async fn allowed_follow(&self, follow: Follow, replica: Option<&str>) -> bool {
        let Some(source) = &self.target.server else {
            return false;
        };
        let snapshot = self.proxy.directory.snapshot();
        if destination(&snapshot, &source.assignment.seat.claim, follow).as_deref() != replica
            || replica.is_none()
        {
            return false;
        }
        self.target.gate.check_follow(follow).await
    }

    pub(super) async fn notify(&mut self, notice: Notification) -> Result<(), ProxyError> {
        if self.target.gate.epoch() != Some(notice.epoch) {
            return Ok(());
        }
        let mut inbox = notice.inbox;
        if inbox
            .offers
            .keys()
            .any(|id| !self.notices.offers.contains(id))
            || !inbox.requests.is_subset(&self.notices.requests)
        {
            let Some(current) = self.target.gate.current_inbox().await else {
                return Ok(());
            };
            inbox = current;
        }
        let offers_changed = self.notices.offers.iter().ne(inbox.offers.keys());
        let message = self.notices.messages(&inbox);
        if offers_changed {
            self.command_palette().await?;
        }
        if !message.is_empty() {
            self.client.link.status(&message).await?;
        }
        if let Some(follow) = inbox.follow
            && self.notices.leader != Some(follow.request.leader_epoch)
        {
            // Moving away voluntarily must not bounce the member back on
            // every refresh. Try once per confirmed leader destination.
            self.notices.leader = Some(follow.request.leader_epoch);
            if let Some(source) = &self.target.server
                && let Some(replica) = destination(
                    &self.proxy.directory.snapshot(),
                    &source.assignment.seat.claim,
                    follow,
                )
            {
                self.proxy.switches.follow_offer(self.id, &replica, follow);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_exact_local_unsigned_verbs_have_commands() {
        assert!(parse("party chat hello").is_none());
        assert!(parse("server hub").is_none());
        assert!(matches!(parse("party accept Alpha"), Some(Err(_))));
        assert!(matches!(
            parse("friend request Beta as Alpha"),
            Some(Err(_))
        ));
        assert!(matches!(parse("privacy hide everyone"), Some(Err(_))));
        assert!(matches!(parse("link"), Some(Err(_))));
        assert!(matches!(parse("link ABC"), Some(Ok(Command::Link(code))) if code == "ABC"));
        assert!(matches!(
            parse("link confirm"),
            Some(Ok(Command::ConfirmLink))
        ));
        assert!(matches!(
            parse("link remove"),
            Some(Ok(Command::RemoveLink))
        ));
        assert!(matches!(
            parse("link discord"),
            Some(Ok(Command::LinkDiscord))
        ));
        assert!(matches!(
            parse("link discord remove"),
            Some(Ok(Command::RemoveDiscord))
        ));
        assert!(matches!(parse("link discord ABC"), Some(Err(_))));
        assert!(matches!(
            parse("party transfer Beta"),
            Some(Ok(Command::Transfer(_)))
        ));
        let id = InviteId::generate();
        assert!(
            matches!(parse(&format!("party accept {id}")),Some(Ok(Command::Accept(offer))) if offer==id)
        );
    }

    #[test]
    fn a_replayed_offer_is_quiet_but_a_replacement_is_delivered() {
        let mut inbox = Inbox::default();
        let mut notices = Notices::default();
        inbox.offers.insert(InviteId::generate(), "Alpha".into());
        assert!(notices.messages(&inbox).contains("Alpha"));
        assert!(notices.messages(&inbox).is_empty());
        inbox.offers.clear();
        inbox.offers.insert(InviteId::generate(), "Alpha".into());
        assert!(notices.messages(&inbox).contains("Alpha"));
    }
}
