use super::*;
use atoll_store::Store;
use atoll_types::{
    players::{Destination, Profile},
    social::Activity,
};

fn login(auth: &Authenticator, network: NetworkId, name: &str, id: u32) -> PlayerSession {
    let player = format!("00000000-0000-4000-8000-{id:012}").parse().unwrap();
    let session = auth
        .player_login(
            Subject { network, player },
            Profile {
                name: name.into(),
                skin: None,
            },
            Destination {
                proxy: InstanceId::generate(),
                backend: InstanceId::generate(),
                world: "test".into(),
            },
        )
        .unwrap();
    auth.player_activity(&session, 1, Activity::Lobby, None)
        .unwrap();
    session
}

fn offers(auth: &Authenticator, player: &PlayerSession) -> Inbox {
    auth.game_inbox(player, None).unwrap().1.unwrap()
}

fn invite(auth: &Authenticator, a: &PlayerSession, b: &PlayerSession) -> InviteId {
    auth.game_command(a, Command::Friend(FriendAction::Request, "beta".into()))
        .unwrap();
    assert!(offers(auth, b).requests.contains("Alpha"));
    auth.game_command(b, Command::Friend(FriendAction::Accept, "Alpha".into()))
        .unwrap();
    auth.game_command(a, Command::Create).unwrap();
    auth.game_command(a, Command::Invite("Beta".into()))
        .unwrap();
    *offers(auth, b).offers.keys().next().unwrap()
}

#[test]
fn commands_bind_the_network_actor_and_exact_epoch() {
    let dir = tempfile::tempdir().unwrap();
    let auth = Authenticator::new(Store::open(dir.path()).unwrap());
    let network = NetworkId::generate();
    let a = login(&auth, network, "Alpha", 1);
    let b = login(&auth, network, "Beta", 2);
    let foreign = login(&auth, NetworkId::generate(), "Beta", 2);
    let invite = invite(&auth, &a, &b);
    assert!(
        auth.game_command(&foreign, Command::Lookup("Alpha".into()))
            .is_err()
    );
    assert!(
        auth.game_command(&foreign, Command::Accept(invite))
            .is_err()
    );
    assert!(auth.game_command(&a, Command::Accept(invite)).is_err());
    let moved = auth
        .player_transfer(&b, b.session().destination.clone())
        .unwrap();
    assert!(auth.game_command(&b, Command::Accept(invite)).is_err());
    assert!(auth.game_inbox(&b, None).is_err());
    auth.game_command(&moved, Command::Accept(invite)).unwrap();
    assert!(
        auth.game_command(&a, Command::Party)
            .unwrap()
            .contains("Beta")
    );
    assert!(auth.game_command(&moved, Command::Disband).is_err());
    auth.game_command(&a, Command::Transfer("Beta".into()))
        .unwrap();
    auth.game_command(&moved, Command::Disband).unwrap();
}

#[test]
fn block_concealment_and_replacement_invalidate_delivery() {
    let dir = tempfile::tempdir().unwrap();
    let auth = Authenticator::new(Store::open(dir.path()).unwrap());
    let network = NetworkId::generate();
    let a = login(&auth, network, "Alpha", 1);
    let b = login(&auth, network, "Beta", 2);
    let id = invite(&auth, &a, &b);
    auth.game_command(&a, Command::Revoke(id)).unwrap();
    auth.game_command(&a, Command::Invite("Beta".into()))
        .unwrap();
    let current = *offers(&auth, &b).offers.keys().next().unwrap();
    assert_ne!(id, current);
    assert!(auth.game_command(&b, Command::Accept(id)).is_err());
    auth.game_command(&b, Command::Privacy(Setting::Presence, Visibility::Nobody))
        .unwrap();
    assert!(offers(&auth, &b).offers.is_empty());
    assert!(
        auth.game_command(&a, Command::Lookup("Beta".into()))
            .is_err()
    );
    auth.game_command(
        &b,
        Command::Privacy(Setting::Presence, Visibility::Everyone),
    )
    .unwrap();
    auth.game_command(&b, Command::Friend(FriendAction::Block, "Alpha".into()))
        .unwrap();
    assert!(offers(&auth, &b).offers.is_empty());
    assert!(auth.game_command(&b, Command::Accept(current)).is_err());
    assert!(
        auth.game_command(&a, Command::Invite("Beta".into()))
            .is_err()
    );
    assert!(
        !auth
            .game_command(&a, Command::Friends)
            .unwrap()
            .contains("Beta")
    );
}

#[test]
fn follow_is_rechecked_in_the_epoch_rotation_transaction() {
    let dir = tempfile::tempdir().unwrap();
    let auth = Authenticator::new(Store::open(dir.path()).unwrap());
    let network = NetworkId::generate();
    let a = login(&auth, network, "Alpha", 1);
    let b = login(&auth, network, "Beta", 2);
    let id = invite(&auth, &a, &b);
    auth.game_command(&b, Command::Accept(id)).unwrap();
    let offer = offers(&auth, &b).follow.unwrap();
    auth.game_follow(&b, offer).unwrap();
    assert!(
        auth.player_follow(&b, b.session().destination.clone(), offer.request)
            .is_err()
    );
    let destination = Destination {
        backend: offer.server,
        ..b.session().destination.clone()
    };
    for (sequence, activity) in [Activity::ActiveGame, Activity::Spectating, Activity::Queue]
        .into_iter()
        .enumerate()
    {
        auth.player_activity(&b, sequence as u64 + 2, activity, None)
            .unwrap();
        assert!(offers(&auth, &b).follow.is_none());
        assert!(
            auth.player_follow(&b, destination.clone(), offer.request)
                .is_err()
        );
    }
    auth.player_activity(&b, 5, Activity::WaitingGame, None)
        .unwrap();
    auth.game_follow(&b, offer).unwrap();
    let leader = auth
        .player_transfer(&a, a.session().destination.clone())
        .unwrap();
    auth.player_activity(&leader, 1, Activity::Lobby, None)
        .unwrap();
    assert!(
        auth.player_follow(&b, destination.clone(), offer.request)
            .is_err()
    );
    let current = offers(&auth, &b).follow.unwrap();
    let moved = auth
        .player_follow(&b, destination, current.request)
        .unwrap();
    assert_ne!(moved.session().epoch, b.session().epoch);
    assert!(auth.game_follow(&b, current).is_err());
}

#[test]
fn commands_follow_the_leaders_current_destination_and_disconnect() {
    let dir = tempfile::tempdir().unwrap();
    let auth = Authenticator::new(Store::open(dir.path()).unwrap());
    let network = NetworkId::generate();
    let a = login(&auth, network, "Alpha", 1);
    let b = login(&auth, network, "Beta", 2);
    let id = invite(&auth, &a, &b);
    auth.game_command(&b, Command::Accept(id)).unwrap();
    let lookup = || {
        auth.game_command(&b, Command::Lookup("Alpha".into()))
            .unwrap()
    };
    let former = offers(&auth, &b).follow.unwrap();
    let (cursor, _) = auth.game_inbox(&b, None).unwrap();
    assert!(auth.game_inbox(&b, Some(cursor)).unwrap().1.is_none());
    auth.player_activity(&a, 2, Activity::Queue, None).unwrap();
    assert_eq!(lookup(), "Alpha is in a queue.");
    let update = auth.game_inbox(&b, Some(cursor)).unwrap().1.unwrap();
    assert!(update.follow.is_none());
    assert!(auth.game_follow(&b, former).is_err());
    let moved = auth
        .player_transfer(
            &a,
            Destination {
                backend: InstanceId::generate(),
                ..a.session().destination.clone()
            },
        )
        .unwrap();
    auth.player_activity(&moved, 1, Activity::ActiveGame, None)
        .unwrap();
    assert_eq!(lookup(), "Alpha is in a game.");
    assert!(offers(&auth, &b).follow.is_none());
    auth.player_activity(&moved, 2, Activity::WaitingGame, None)
        .unwrap();
    let current = offers(&auth, &b).follow.unwrap();
    assert_ne!(former.server, current.server);
    assert!(auth.game_follow(&b, former).is_err());
    auth.game_follow(&b, current).unwrap();
    auth.player_disconnect(moved.subject(), moved.session().epoch)
        .unwrap();
    assert_eq!(lookup(), "Alpha is offline.");
    assert!(offers(&auth, &b).follow.is_none());
    assert!(auth.game_follow(&b, current).is_err());
    // Disconnect starts reconnect grace, preserving leadership and membership.
    assert!(
        auth.game_command(&b, Command::Party)
            .unwrap()
            .contains("Party leader: Alpha")
    );
    let reconnected = login(&auth, network, "Alpha", 1);
    let current = offers(&auth, &b).follow.unwrap();
    assert_eq!(current.request.leader_epoch, reconnected.session().epoch);
    auth.game_command(&b, Command::Friend(FriendAction::Block, "Alpha".into()))
        .unwrap();
    assert!(auth.game_follow(&b, current).is_err());
    assert!(offers(&auth, &b).follow.is_none());
}
