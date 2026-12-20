//! Audience selection for one pair in one network. Recheck at delivery, including
//! when replaying an invitation. Only trusted, current facts belong here.

use atoll_types::social::{Activity, AudienceAction, Preferences, Visibility};

/// Facts from the social authority and the moderation check for this action.
/// The sender is the viewer for a lookup and the follower for a party move.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Audience {
    /// Settings of the player initiating the action.
    pub sender: Preferences,
    /// Settings of the intended recipient or lookup target.
    pub recipient: Preferences,
    /// The sender's real identity is concealed.
    pub sender_hidden: bool,
    /// The recipient's real identity is concealed.
    pub recipient_hidden: bool,
    /// The sender blocks the recipient.
    pub sender_blocks: bool,
    /// The recipient blocks the sender.
    pub recipient_blocks: bool,
    /// The two players have an accepted friendship.
    pub friends: bool,
    /// Both players currently belong to the same party.
    pub same_party: bool,
    /// The party leader muted this sender in the current party.
    pub group_muted: bool,
    /// All applicable network checks for the action passed.
    pub sanctions_allow: bool,
}

fn visible(setting: Visibility, friends: bool) -> bool {
    match setting {
        Visibility::Everyone => true,
        Visibility::Friends => friends,
        Visibility::Nobody => false,
    }
}

/// Decide a single audience edge. Return the same generic refusal for every
/// denial. A lookup reveals only the target. Contact can reveal both identities,
/// so both must be visible. Membership never overrides a friends-only setting.
pub fn allows(action: AudienceAction, facts: &Audience) -> bool {
    if !facts.sanctions_allow
        || facts.sender_blocks
        || facts.recipient_blocks
        || facts.recipient_hidden
        || !visible(facts.recipient.visibility, facts.friends)
    {
        return false;
    }
    if action != AudienceAction::Lookup
        && (facts.sender_hidden || !visible(facts.sender.visibility, facts.friends))
    {
        return false;
    }
    let recipient = facts.recipient;
    match action {
        AudienceAction::Lookup => true,
        AudienceAction::FriendRequest => visible(recipient.friend_requests, facts.friends),
        AudienceAction::Invite => visible(recipient.invites, facts.friends),
        AudienceAction::DirectMessage => visible(recipient.messages, facts.friends),
        AudienceAction::PartyMessage => {
            facts.same_party && !facts.group_muted && visible(recipient.messages, facts.friends)
        }
        AudienceAction::Follow => facts.same_party && visible(recipient.follow, facts.friends),
    }
}

/// Automatic following must neither interrupt an activity nor enter one in
/// progress. Missing or stale sessions must be rejected before this check.
pub fn eligible(source: Activity, destination: Activity) -> bool {
    [source, destination]
        .into_iter()
        .all(|activity| matches!(activity, Activity::Lobby | Activity::WaitingGame))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACTIONS: [AudienceAction; 6] = [
        AudienceAction::Lookup,
        AudienceAction::FriendRequest,
        AudienceAction::Invite,
        AudienceAction::DirectMessage,
        AudienceAction::PartyMessage,
        AudienceAction::Follow,
    ];

    fn friends() -> Audience {
        Audience {
            sender: Preferences::default(),
            recipient: Preferences::default(),
            sender_hidden: false,
            recipient_hidden: false,
            sender_blocks: false,
            recipient_blocks: false,
            friends: true,
            same_party: true,
            group_muted: false,
            sanctions_allow: true,
        }
    }

    fn check_privacy(action: AudienceAction, mut facts: Audience) {
        let allowed = allows(action, &facts);
        std::mem::swap(&mut facts.sender_blocks, &mut facts.recipient_blocks);
        assert_eq!(allowed, allows(action, &facts));
        if allowed {
            assert!(!facts.sender_blocks && !facts.recipient_blocks);
            assert!(facts.sanctions_allow && !facts.recipient_hidden);
            assert_ne!(facts.recipient.visibility, Visibility::Nobody);
            if action != AudienceAction::Lookup {
                assert!(!facts.sender_hidden);
                assert_ne!(facts.sender.visibility, Visibility::Nobody);
            }
        }
    }

    #[test]
    fn blocks_are_symmetric_and_concealment_never_reveals_a_player() {
        // Exhaust the finite inputs. Only one recipient preference besides
        // visibility can affect each action.
        use Visibility::{Everyone, Friends, Nobody};
        for bits in 0..=u8::MAX {
            let mut facts = Audience {
                sender_hidden: bits & 1 != 0,
                recipient_hidden: bits & 2 != 0,
                sender_blocks: bits & 4 != 0,
                recipient_blocks: bits & 8 != 0,
                friends: bits & 16 != 0,
                same_party: bits & 32 != 0,
                group_muted: bits & 64 != 0,
                sanctions_allow: bits & 128 != 0,
                ..friends()
            };
            for sender in [Everyone, Friends, Nobody] {
                facts.sender.visibility = sender;
                for recipient in [Everyone, Friends, Nobody] {
                    for contact in [Everyone, Friends, Nobody] {
                        facts.recipient = Preferences {
                            visibility: recipient,
                            friend_requests: contact,
                            invites: contact,
                            messages: contact,
                            follow: contact,
                        };
                        for action in ACTIONS {
                            check_privacy(action, facts);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn preferences_are_directional_and_specific_to_the_action() {
        let mut facts = friends();
        for action in ACTIONS {
            assert!(allows(action, &facts));
        }
        facts.friends = false;
        assert!(allows(AudienceAction::Lookup, &facts));
        assert!(allows(AudienceAction::FriendRequest, &facts));
        assert!(!allows(AudienceAction::Invite, &facts));
        assert!(!allows(AudienceAction::DirectMessage, &facts));
        assert!(!allows(AudienceAction::Follow, &facts));
        facts.recipient.invites = Visibility::Everyone;
        assert!(allows(AudienceAction::Invite, &facts));
        facts.sender.visibility = Visibility::Friends;
        assert!(allows(AudienceAction::Lookup, &facts));
        assert!(!allows(AudienceAction::Invite, &facts));
        facts.recipient.visibility = Visibility::Friends;
        assert!(!allows(AudienceAction::Lookup, &facts));
    }

    #[test]
    fn membership_and_group_mutes_apply_only_in_the_current_party() {
        let mut facts = friends();
        facts.same_party = false;
        assert!(!allows(AudienceAction::PartyMessage, &facts));
        assert!(!allows(AudienceAction::Follow, &facts));
        facts.same_party = true;
        facts.group_muted = true;
        assert!(!allows(AudienceAction::PartyMessage, &facts));
        assert!(allows(AudienceAction::DirectMessage, &facts));
        facts.group_muted = false;
        facts.sanctions_allow = false;
        assert!(!allows(AudienceAction::PartyMessage, &facts));
    }

    #[test]
    fn automatic_follow_checks_both_activities() {
        use Activity::{ActiveGame, Lobby, Queue, Spectating, WaitingGame};
        for source in [Lobby, WaitingGame] {
            for destination in [Lobby, WaitingGame] {
                assert!(eligible(source, destination));
            }
        }
        for protected in [ActiveGame, Queue, Spectating] {
            for other in [Lobby, WaitingGame, ActiveGame, Queue, Spectating] {
                assert!(!eligible(protected, other));
                assert!(!eligible(other, protected));
            }
        }
    }
}
