use super::super::{READ, Request};
use super::*;
use crate::StaticDirectory;
use atoll_moderation::policy::address_tokens;
use atoll_ops::Principal;
use atoll_types::GroupId;
use std::net::Ipv4Addr;
use uuid::Uuid;

mod clicks;

fn login(host: &Host, edge: InstanceId, player: PlayerId) -> Result<(), StatusCode> {
    let request = Request::Login {
        edition: Default::default(),
        attempt: host.begin_login(edge, player)?,
        shared: true,
        player,
        name: format!("Fixture{}", player.0.as_u128()),
        addresses: address_tokens(&[7; 32], host.network, Ipv4Addr::LOCALHOST.into()),
    };
    host.respond(Principal::new("fixture", [READ]), edge, request, None)
        .map(|_| ())
}

fn member(host: &Host, player: PlayerId) -> Member {
    let sessions = host.sessions.lock().unwrap();
    let session = &sessions[&player];
    let ctx = host.auth.player_context(session).unwrap();
    Member {
        player,
        epoch: session.session().epoch,
        reference: Some(ctx.principal.id.parse().unwrap()),
    }
}

fn run(host: &Host, edge: InstanceId, op: Operation) -> Result<serde_json::Value, SeatError> {
    // Exercise both halves of the serde boundary as well as dispatch.
    let op = serde_json::from_slice(&serde_json::to_vec(&op).unwrap()).unwrap();
    let sessions = host.sessions.lock().unwrap();
    let cluster = host.cluster.as_ref().unwrap();
    let mut state = cluster.lock()?;
    cluster.execute(host, &sessions, &mut state, edge, op)
}

fn startup<const N: usize>(
    store: Store,
    network: NetworkId,
    edges: [InstanceId; N],
    authority: Authority,
    backend: Backend,
) -> ClusterHandle {
    let bindings = edges
        .into_iter()
        .map(|edge| (TokenId::generate(), edge))
        .collect();
    cluster_authority(
        atoll_auth::Authenticator::new(store.clone()),
        store,
        network,
        bindings,
        authority,
        Arc::new(StaticDirectory::new(vec![backend]).unwrap()),
    )
    .unwrap()
    .1
}

#[test]
fn a_lost_login_can_be_replayed_or_cancelled_only_by_its_listener() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let network = NetworkId::generate();
    let edges = [InstanceId::generate(), InstanceId::generate()];
    let [edge, other] = edges;
    let player = PlayerId(Uuid::from_u128(42));
    let start = || {
        startup(
            store.clone(),
            network,
            edges,
            Authority::standalone(),
            Backend::ready("test", 1, (Ipv4Addr::LOCALHOST, 25565).into(), 2),
        )
    };
    let open = |attempt| Request::Login {
        edition: Default::default(),
        attempt,
        shared: true,
        player,
        name: "Fixture42".into(),
        addresses: address_tokens(&[7; 32], network, Ipv4Addr::LOCALHOST.into()),
    };
    let cancel = |attempt| Request::CancelLogin { player, attempt };
    let submit = |host: &Host, edge, request| {
        host.respond(Principal::new("fixture", [READ]), edge, request, None)
    };
    let handle = start();
    let host = &handle.0;
    // A login queued on a blocking worker can arrive after cancellation.
    let early = host.begin_login(edge, player).unwrap();
    assert!(matches!(
        submit(host, other, cancel(early)),
        Err(StatusCode::CONFLICT)
    ));
    submit(host, edge, cancel(early)).unwrap();
    assert!(matches!(
        submit(host, edge, open(early)),
        Err(StatusCode::CONFLICT)
    ));
    assert_eq!(handle.counts().unwrap().total(), 0);

    let id = host.begin_login(edge, player).unwrap();
    assert!(matches!(
        submit(host, other, open(id)),
        Err(StatusCode::CONFLICT)
    ));
    submit(host, edge, open(id)).unwrap();
    let original = member(host, player);
    assert_eq!(original.epoch, id);
    drop(handle);
    // No answer was received and the original authority is gone.
    let handle = start();
    let host = &handle.0;
    assert_eq!(handle.counts().unwrap().fenced, 1);
    for request in [cancel(id), open(id)] {
        assert!(matches!(
            submit(host, other, request),
            Err(StatusCode::CONFLICT)
        ));
    }
    let mut renamed = open(id);
    if let Request::Login { name, .. } = &mut renamed {
        *name = "SomeoneElse".into();
    }
    assert!(matches!(
        submit(host, edge, renamed),
        Err(StatusCode::CONFLICT)
    ));
    assert_eq!(handle.counts().unwrap().fenced, 1);
    submit(host, edge, open(id)).unwrap();
    assert_eq!(member(host, player), original);
    run(host, other, Operation::Available).unwrap();
    drop(handle);
    // If the retry's answer is lost as well, close by attempt alone.
    let handle = start();
    let host = &handle.0;
    submit(host, edge, cancel(id)).unwrap();
    assert_eq!(handle.counts().unwrap().total(), 0);
    login(host, edge, player).unwrap();
    login(host, other, PlayerId(Uuid::from_u128(43))).unwrap();
    assert!(matches!(
        submit(host, edge, cancel(id)),
        Err(StatusCode::CONFLICT)
    ));
    assert!(matches!(
        submit(host, edge, open(id)),
        Err(StatusCode::CONFLICT)
    ));
    assert_eq!(handle.counts().unwrap().total(), 2);
}

#[test]
fn erasing_a_player_in_limbo_does_not_leave_a_lease_on_either_listener() {
    use atoll_auth::players::{Subject, privacy::PrivacyRegistry};
    use atoll_store::Storage;

    for retire in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let edges = [InstanceId::generate(), InstanceId::generate()];
        let player = PlayerId(Uuid::from_u128(42));
        let handle = startup(
            store.clone(),
            network,
            edges,
            Authority::standalone(),
            Backend::ready("test", 1, (Ipv4Addr::LOCALHOST, 25565).into(), 2),
        );
        let host = &handle.0;
        login(host, edges[0], player).unwrap();
        let epoch = member(host, player).epoch;
        run(
            host,
            edges[0],
            Operation::Renew {
                records: vec![Inventory {
                    player,
                    epoch,
                    occupied: None,
                    moving: false,
                }],
            },
        )
        .unwrap();
        assert_eq!(handle.counts().unwrap().queued, 1);
        let privacy = PrivacyRegistry::default();
        let subject = Subject { network, player };
        store.write(|tx| Ok(privacy.erase(tx, subject)?)).unwrap();
        assert!(recover_edge_sessions(&store, network).unwrap().is_empty());
        if retire {
            handle.retire_listener(edges[0]).unwrap();
        } else {
            host.respond(
                Principal::new("fixture", [READ]),
                edges[0],
                Request::Disconnect { player, epoch },
                None,
            )
            .unwrap();
        }
        assert_eq!(handle.counts().unwrap().total(), 0);
        assert!(host.sessions.lock().unwrap().is_empty());
        assert!(host.relay.lock().unwrap().identity(player).is_none());
        assert!(
            store
                .read(|tx| Ok(privacy.discover(tx, subject)?))
                .unwrap()
                .is_empty()
        );
        login(host, edges[1], PlayerId(Uuid::from_u128(43))).unwrap();
    }
}

#[test]
fn simultaneous_login_has_one_winner_and_rejects_late_reports() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let edges = [InstanceId::generate(), InstanceId::generate()];
    let network = NetworkId::generate();
    let backend = Backend::ready("test", 1, (Ipv4Addr::LOCALHOST, 25565).into(), 2);
    let handle = startup(store, network, edges, Authority::standalone(), backend);
    let host = &handle.0;
    let player = PlayerId(Uuid::from_u128(42));
    let results = std::thread::scope(|scope| {
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let jobs = edges.map(|edge| {
            let barrier = barrier.clone();
            scope.spawn(move || {
                barrier.wait();
                login(host, edge, player)
            })
        });
        jobs.map(|job| job.join().unwrap())
    });
    let (active, other) = match results {
        [Ok(()), Err(StatusCode::CONFLICT)] => (edges[0], edges[1]),
        [Err(StatusCode::CONFLICT), Ok(())] => (edges[1], edges[0]),
        _ => panic!("more or fewer than one login"),
    };
    assert_eq!(handle.counts().unwrap().connecting, 1);
    let old = member(host, player);
    let disconnect = || Request::Disconnect {
        player,
        epoch: old.epoch,
    };
    let report =
        |edge, request| host.respond(Principal::new("fixture", [READ]), edge, request, None);
    assert!(matches!(
        report(other, disconnect()),
        Err(StatusCode::CONFLICT)
    ));
    assert_eq!(
        run(host, other, Operation::Pressure(old)),
        Err(SeatError::Stale)
    );
    report(active, disconnect()).unwrap();
    login(host, other, player).unwrap();
    let new = member(host, player);
    assert_ne!(old.epoch, new.epoch);
    assert!(matches!(
        report(active, disconnect()),
        Err(StatusCode::CONFLICT)
    ));
    assert!(matches!(
        report(
            active,
            Request::Command {
                player,
                epoch: old.epoch,
                command: atoll_auth::players::game::Command::Create
            }
        ),
        Err(StatusCode::CONFLICT)
    ));
    let late = run(
        host,
        active,
        Operation::Renew {
            records: vec![Inventory {
                player,
                epoch: old.epoch,
                occupied: None,
                moving: false,
            }],
        },
    )
    .unwrap();
    assert_eq!(late, serde_json::json!([[player, old.epoch]]));
    assert_eq!(handle.counts().unwrap().total(), 1);
    assert_eq!(member(host, player), new);
}

fn occupy(
    host: &Host,
    backend: &Backend,
    edge: InstanceId,
    player: PlayerId,
) -> (Claim, Member, Member) {
    let server = backend.instance.unwrap();
    let network = host.network;
    login(host, edge, player).unwrap();
    let original = member(host, player);
    let id = RequestId::generate();
    let reserve = || Operation::Reserve {
        order: Some(1),
        id,
        member: original,
        route: Box::default(),
        target: backend.candidate().target(),
        reclaim: false,
        budget: Duration::ZERO,
    };
    let claim: Claim = serde_json::from_value(run(host, edge, reserve()).unwrap()).unwrap();
    assert_eq!(run(host, edge, reserve()), Err(SeatError::Replay));
    let transfer = |server| {
        host.respond(
            Principal::new("fixture", [READ]),
            edge,
            Request::Transfer {
                player,
                epoch: original.epoch,
                server,
                follow: None,
                addresses: address_tokens(&[7; 32], network, Ipv4Addr::LOCALHOST.into()),
            },
            None,
        )
    };
    assert!(matches!(transfer(server), Err(StatusCode::CONFLICT)));
    run(host, edge, Operation::Redeem(claim.clone())).unwrap();
    assert!(matches!(
        transfer(InstanceId::generate()),
        Err(StatusCode::CONFLICT)
    ));
    assert_eq!(member(host, player), original);
    transfer(server).unwrap();
    let current = member(host, player);
    run(
        host,
        edge,
        Operation::Confirm {
            claim: claim.clone(),
            epoch: current.epoch,
        },
    )
    .unwrap();
    (claim, original, current)
}

#[test]
fn a_lost_reservation_reply_frees_only_its_hold_and_fences_a_late_request() {
    let dir = tempfile::tempdir().unwrap();
    let edge = InstanceId::generate();
    let seats = Authority::standalone();
    let backend = Backend::ready("test", 1, (Ipv4Addr::LOCALHOST, 25565).into(), 1);
    let handle = startup(
        Store::open(dir.path()).unwrap(),
        NetworkId::generate(),
        [edge],
        seats.clone(),
        backend.clone(),
    );
    let host = &handle.0;
    let player = PlayerId(Uuid::from_u128(42));
    login(host, edge, player).unwrap();
    let member = member(host, player);
    let reserve = |order| {
        run(
            host,
            edge,
            Operation::Reserve {
                order: Some(order),
                id: RequestId::generate(),
                member,
                route: Box::default(),
                target: backend.candidate().target(),
                reclaim: false,
                budget: Duration::ZERO,
            },
        )
    };
    let lost = |order| {
        run(
            host,
            edge,
            Operation::AbandonHold {
                player,
                epoch: member.epoch,
                order,
            },
        )
        .unwrap()
    };

    // The coordinator committed before the connection broke. The proxy
    // has no claim to retire, only its own attempt number.
    reserve(1).unwrap();
    assert_eq!(seats.inspect().unwrap().held, 1);
    lost(1);
    assert_eq!(seats.inspect().unwrap().held, 0);
    // The cancellation for the next request reaches control first.
    lost(2);
    assert_eq!(reserve(2), Err(SeatError::Stale));
    let fallback: Claim = serde_json::from_value(reserve(3).unwrap()).unwrap();
    lost(1);
    assert_eq!(seats.status(&fallback).unwrap(), Status::Held);
    run(host, edge, Operation::Redeem(fallback.clone())).unwrap();
    lost(3);
    assert_eq!(seats.status(&fallback).unwrap(), Status::Redeemed);
}

#[test]
fn a_late_retry_frees_a_hold_even_after_the_session_moved_on() {
    use atoll_routing::{Purpose, RouteRequest};

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let network = NetworkId::generate();
    let edge = InstanceId::generate();
    let seats = Authority::standalone();
    let [backend, game] = [("lobby", 25565), ("game", 25566)].map(|(name, port)| Backend {
        group: Some(GroupId::generate()),
        instance: Some(InstanceId::generate()),
        ..Backend::ready(name, 1, (Ipv4Addr::LOCALHOST, port).into(), 2)
    });
    let handle = cluster_authority(
        atoll_auth::Authenticator::new(store.clone()),
        store,
        network,
        [(TokenId::generate(), edge)].into(),
        seats.clone(),
        Arc::new(StaticDirectory::new(vec![backend.clone(), game.clone()]).unwrap()),
    )
    .unwrap()
    .1;
    let host = &handle.0;
    let player = PlayerId(Uuid::from_u128(42));
    let (claim, _, lobby) = occupy(host, &backend, edge, player);
    let reserve = |member, order| {
        let op = Operation::Reserve {
            order: Some(order),
            id: RequestId::generate(),
            member,
            route: Box::new(RouteRequest {
                purpose: Purpose::StaffMove,
                ..Default::default()
            }),
            target: game.candidate().target(),
            reclaim: false,
            budget: Duration::ZERO,
        };
        run(host, edge, op)
    };
    let abandon = |edge, order| {
        let op = Operation::AbandonHold {
            player,
            epoch: lobby.epoch,
            order,
        };
        run(host, edge, op).unwrap()
    };
    // The answer was lost, and the player is back in limbo before the retry.
    reserve(lobby, 2).unwrap();
    let limbo = menu_move(network, lobby, edge);
    host.respond(Principal::new("fixture", [READ]), edge, limbo, None)
        .unwrap();
    let limbo = member(host, player);
    assert_ne!(limbo.epoch, lobby.epoch);
    let left = Retirement {
        claim,
        end: End::Release,
        at: Timestamp::now(),
    };
    run(host, edge, Operation::Retire(left)).unwrap();
    assert_eq!(reserve(limbo, 3), Err(SeatError::Conflict));

    abandon(InstanceId::generate(), 2);
    assert_eq!(seats.inspect().unwrap().held, 1);
    abandon(edge, 2);
    assert_eq!(seats.inspect().unwrap().held, 0);
    reserve(limbo, 4).unwrap();
    // The same retry once more leaves the newer hold alone.
    abandon(edge, 2);
    assert_eq!(seats.inspect().unwrap().held, 1);
}

#[test]
fn a_waiting_player_can_leave_while_the_seat_authority_is_closed() {
    use atoll_store::{ReadTransaction, Table, WriteTransaction};
    use serde_json::Value;

    const SEATS: Table<NetworkId, Value> = Table::new("control.seats", 1);
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let network = NetworkId::generate();
    let edge = InstanceId::generate();
    let seats = Authority::managed(store.clone(), network);
    let handle = startup(
        store.clone(),
        network,
        [edge],
        seats.clone(),
        Backend::ready("test", 1, (Ipv4Addr::LOCALHOST, 25565).into(), 2),
    );
    let host = &handle.0;
    let player = PlayerId(Uuid::from_u128(42));
    login(host, edge, player).unwrap();
    let who = member(host, player);
    let op = Operation::Enqueue {
        receipt: false,
        member: who,
        entrance: Entrance::Address(String::new()),
        permissions: Vec::new(),
        facts: Facts::default(),
    };
    run(host, edge, op).unwrap();
    assert_eq!(handle.counts().unwrap().queued, 1);

    // One unreadable row closes the authority until the listeners report.
    let before = store
        .read(|tx| Ok(tx.get(SEATS, &network)?.map(|row| row.value)))
        .unwrap();
    store
        .write(|tx| tx.put(SEATS, &network, &Value::Null, None))
        .unwrap();
    assert_eq!(seats.available(), Err(SeatError::Unavailable));
    store
        .write(|tx| match &before {
            Some(row) => tx.put(SEATS, &network, row, None).map(|_| ()),
            None => tx.delete(SEATS, &network, None).map(|_| ()),
        })
        .unwrap();
    assert!(seats.needs_reconciliation());

    let close = Request::Disconnect {
        player,
        epoch: who.epoch,
    };
    host.respond(Principal::new("fixture", [READ]), edge, close, None)
        .unwrap();
    // An owner left behind would soon count as fenced and block this.
    assert_eq!(handle.counts().unwrap(), Counts::default());
    run(host, edge, Operation::Renew { records: vec![] }).unwrap();
    assert!(!seats.needs_reconciliation());
    seats.available().unwrap();
}

#[test]
fn a_restarted_coordinator_requires_the_exact_surviving_claim_and_epoch() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let seats = Authority::standalone();
    let edges = [InstanceId::generate(), InstanceId::generate()];
    let network = NetworkId::generate();
    let server = InstanceId::generate();
    let backend = Backend {
        group: Some(GroupId::generate()),
        instance: Some(server),
        ..Backend::ready("test", 1, (Ipv4Addr::LOCALHOST, 25565).into(), 2)
    };
    let handle = startup(
        store.clone(),
        network,
        edges,
        seats.clone(),
        backend.clone(),
    );
    let host = &handle.0;
    let player = PlayerId(Uuid::from_u128(42));
    let edge = edges[0];
    let (claim, original, current) = occupy(host, &backend, edge, player);
    assert_eq!(handle.counts().unwrap().playing, 1);
    drop(handle);
    let restored = startup(store, network, edges, seats, backend);
    assert_eq!(restored.counts().unwrap().fenced, 1);
    let host = &restored.0;
    let renew = |epoch, occupied| Operation::Renew {
        records: vec![Inventory {
            player,
            epoch,
            occupied,
            moving: false,
        }],
    };
    let check = || run(host, edges[1], Operation::Available);
    let reservation = Some(claim.reservation);
    for (proxy, report) in [
        (edge, renew(current.epoch, None)),
        (edges[1], renew(current.epoch, reservation)),
        (edge, renew(original.epoch, reservation)),
    ] {
        run(host, proxy, report).unwrap();
        assert_eq!(check(), Err(SeatError::Unavailable));
    }
    run(host, edge, renew(current.epoch, reservation)).unwrap();
    check().unwrap();
    assert_eq!(
        restored.counts().unwrap(),
        Counts {
            playing: 1,
            ..Default::default()
        }
    );
    restored.retire_listener(edge).unwrap();
    assert_eq!(restored.counts().unwrap().total(), 0);
    assert!(login(host, edge, player).is_err());
    login(host, edges[1], player).unwrap();
    assert!(
        run(host, edges[1], Operation::Grant(member(host, player)))
            .unwrap()
            .is_object()
    );
}

/// A player who has lost the server and waits for the authority has no
/// confirmed seat. The expired lease must not close the network to others.
#[test]
fn a_player_between_two_worlds_keeps_the_lease() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let seats = Authority::standalone();
    let edges = [InstanceId::generate(), InstanceId::generate()];
    let network = NetworkId::generate();
    let backend = Backend {
        group: Some(GroupId::generate()),
        instance: Some(InstanceId::generate()),
        ..Backend::ready("test", 1, (Ipv4Addr::LOCALHOST, 25565).into(), 2)
    };
    let handle = startup(store, network, edges, seats, backend.clone());
    let host = &handle.0;
    let player = PlayerId(Uuid::from_u128(42));
    let (_, original, current) = occupy(host, &backend, edges[0], player);
    let until = |set: Option<Timestamp>| {
        let mut state = host.cluster.as_ref().unwrap().lock().unwrap();
        let lease = state.owners.get_mut(&player).unwrap();
        if let Some(set) = set {
            lease.until = set;
        }
        lease.until
    };
    let renew = |edge, epoch| {
        let records = vec![Inventory {
            player,
            epoch,
            occupied: None,
            moving: true,
        }];
        run(host, edge, Operation::Renew { records }).unwrap()
    };
    let check = || run(host, edges[1], Operation::Available);
    until(Some(Timestamp::now()));
    assert_eq!(check(), Err(SeatError::Unavailable));
    // The epoch may have changed a moment ago. That ends nobody, renews nothing.
    assert_eq!(renew(edges[0], original.epoch), serde_json::json!([]));
    assert_eq!(renew(edges[1], current.epoch), serde_json::json!([]));
    assert_eq!(check(), Err(SeatError::Unavailable));
    renew(edges[0], current.epoch);
    check().unwrap();
    // A lease for the preparation of a destination does not get shorter.
    let preparing = Timestamp::now().checked_add(PREPARING).unwrap();
    until(Some(preparing));
    renew(edges[0], current.epoch);
    assert_eq!(until(None), preparing);
}

fn menu_move(network: NetworkId, lobby: Member, server: InstanceId) -> Request {
    Request::Transfer {
        player: lobby.player,
        epoch: lobby.epoch,
        server,
        follow: None,
        addresses: address_tokens(&[7; 32], network, Ipv4Addr::LOCALHOST.into()),
    }
}

fn interrupted_move(store: Store, edges: [InstanceId; 2]) -> (ClusterHandle, Member, Member) {
    let network = NetworkId::generate();
    let seats = Authority::standalone();
    let backend = Backend {
        group: Some(GroupId::generate()),
        instance: Some(InstanceId::generate()),
        ..Backend::ready("test", 1, (Ipv4Addr::LOCALHOST, 25565).into(), 2)
    };
    let handle = startup(
        store.clone(),
        network,
        edges,
        seats.clone(),
        backend.clone(),
    );
    let host = &handle.0;
    let player = PlayerId(Uuid::from_u128(42));
    let (_, _, lobby) = occupy(host, &backend, edges[0], player);
    // The durable move wins, but the reply never reaches the listener.
    host.respond(
        Principal::new("fixture", [READ]),
        edges[0],
        menu_move(network, lobby, edges[0]),
        None,
    )
    .unwrap();
    let limbo = member(host, player);
    drop(handle);
    let restored = startup(store, network, edges, seats, backend);
    assert_eq!(restored.counts().unwrap().fenced, 1);
    (restored, lobby, limbo)
}

#[test]
fn a_restarted_menu_move_does_not_block_either_listener() {
    let dir = tempfile::tempdir().unwrap();
    let edges = [InstanceId::generate(), InstanceId::generate()];
    let (handle, lobby, limbo) = interrupted_move(Store::open(dir.path()).unwrap(), edges);
    let host = &handle.0;
    let [edge, other] = edges;
    let report =
        |edge, request| host.respond(Principal::new("fixture", [READ]), edge, request, None);
    let transfer = |server| menu_move(host.network, lobby, server);
    // A losing candidate must not make settlement stop at a transient error.
    for (listener, server) in [(edge, other), (other, edge)] {
        assert!(matches!(
            report(listener, transfer(server)),
            Err(StatusCode::CONFLICT)
        ));
    }
    let mut wrong_peer = transfer(edge);
    if let Request::Transfer { addresses, .. } = &mut wrong_peer {
        *addresses = address_tokens(&[7; 32], host.network, Ipv4Addr::new(192, 0, 2, 1).into());
    }
    assert!(matches!(
        report(edge, wrong_peer),
        Err(StatusCode::CONFLICT)
    ));
    let renew = |listener, epoch, moving| {
        run(
            host,
            listener,
            Operation::Renew {
                records: vec![Inventory {
                    player: lobby.player,
                    epoch,
                    occupied: None,
                    moving,
                }],
            },
        )
        .unwrap()
    };
    renew(other, lobby.epoch, true);
    renew(edge, SessionEpoch::generate(), true);
    renew(edge, lobby.epoch, false);
    assert_eq!(handle.counts().unwrap().fenced, 1);
    // Even before the reply is recovered, the moving socket proves liveness.
    renew(edge, lobby.epoch, true);
    login(host, edge, PlayerId(Uuid::from_u128(43))).unwrap();
    login(host, other, PlayerId(Uuid::from_u128(44))).unwrap();
    assert_eq!(
        run(host, edge, Operation::Pressure(lobby)),
        Err(SeatError::Stale)
    );
    report(edge, transfer(edge)).unwrap();
    assert_eq!(member(host, lobby.player), limbo);
    run(host, edge, Operation::Pressure(limbo)).unwrap();
}

#[test]
fn a_restarted_menu_move_can_settle_or_close_without_an_inventory() {
    for settle in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let edges = [InstanceId::generate(), InstanceId::generate()];
        let (handle, lobby, limbo) = interrupted_move(Store::open(dir.path()).unwrap(), edges);
        let host = &handle.0;
        let [edge, other] = edges;
        let report =
            |edge, request| host.respond(Principal::new("fixture", [READ]), edge, request, None);
        let close = || Request::Disconnect {
            player: lobby.player,
            epoch: lobby.epoch,
        };
        assert!(matches!(report(other, close()), Err(StatusCode::CONFLICT)));
        if settle {
            report(edge, menu_move(host.network, lobby, edge)).unwrap();
            assert_eq!(member(host, lobby.player), limbo);
            run(host, other, Operation::Available).unwrap();
        }
        report(edge, close()).unwrap();
        assert_eq!(handle.counts().unwrap().total(), 0);
        login(host, edge, lobby.player).unwrap();
        assert!(matches!(report(edge, close()), Err(StatusCode::CONFLICT)));
        assert!(matches!(
            report(edge, menu_move(host.network, lobby, edge)),
            Err(StatusCode::CONFLICT)
        ));
        assert_ne!(member(host, lobby.player), limbo);
    }
}

#[test]
fn a_restarted_menu_move_can_retry_a_failed_disconnect_after_seat_retirement() {
    let dir = tempfile::tempdir().unwrap();
    let edges = [InstanceId::generate(), InstanceId::generate()];
    let (handle, lobby, limbo) = interrupted_move(Store::open(dir.path()).unwrap(), edges);
    let host = &handle.0;
    let cluster = host.cluster.as_ref().unwrap();
    // The seat write succeeded, then closing the live session failed.
    assert_eq!(
        cluster.disconnect(lobby.player, edges[0], limbo.epoch, || Err(UNAVAILABLE)),
        Err(UNAVAILABLE)
    );
    assert_eq!(handle.counts().unwrap().total(), 1);
    // The listener has only the old epoch and retries that same report.
    host.respond(
        Principal::new("fixture", [READ]),
        edges[0],
        Request::Disconnect {
            player: lobby.player,
            epoch: lobby.epoch,
        },
        None,
    )
    .unwrap();
    assert!(
        recover_edge_sessions(&host.store, host.network)
            .unwrap()
            .is_empty()
    );
    assert_eq!(handle.counts().unwrap().total(), 0);
    login(host, edges[1], lobby.player).unwrap();
}

#[test]
fn a_menu_enrolls_only_the_new_limbo_epoch_even_if_the_lobby_retires_late() {
    use atoll_control::queues::{Position, QueuePolicy, RoomPolicy};

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let network = NetworkId::generate();
    let edge = InstanceId::generate();
    let game = GroupId::generate();
    let backend = Backend {
        group: Some(GroupId::generate()),
        instance: Some(InstanceId::generate()),
        ..Backend::ready("test", 1, (Ipv4Addr::LOCALHOST, 25565).into(), 2)
    };
    let seats = Authority::standalone();
    seats
        .configure_queues(QueuePolicy {
            lobby: backend.group,
            rooms: vec![RoomPolicy {
                host: "game.example".into(),
                group: game,
                minimum: 1,
                shorten_at: 1,
                capacity: 1,
                countdown_seconds: 10,
                short_seconds: 10,
                matchmaking: None,
            }],
            ..Default::default()
        })
        .unwrap();
    let handle = startup(store, network, [edge], seats, backend.clone());
    let host = &handle.0;
    let player = PlayerId(Uuid::from_u128(42));
    let (claim, _, lobby) = occupy(host, &backend, edge, player);
    let enqueue = |member| Operation::Enqueue {
        receipt: false,
        member,
        entrance: Entrance::Menu { group: game },
        permissions: Vec::new(),
        facts: Facts::default(),
    };
    assert_eq!(run(host, edge, enqueue(lobby)), Err(SeatError::Stale));
    host.respond(
        Principal::new("fixture", [READ]),
        edge,
        menu_move(network, lobby, edge),
        None,
    )
    .unwrap();
    assert_eq!(run(host, edge, enqueue(lobby)), Err(SeatError::Stale));
    let (key, position): (Attachment, Position) =
        serde_json::from_value(run(host, edge, enqueue(member(host, player))).unwrap()).unwrap();
    assert_eq!(position.menu_host.as_deref(), Some("game.example"));
    run(
        host,
        edge,
        Operation::Retire(Retirement {
            claim,
            end: End::Release,
            at: Timestamp::now(),
        }),
    )
    .unwrap();
    let counts = handle.counts().unwrap();
    assert_eq!((counts.playing, counts.queued), (0, 1));
    run(host, edge, Operation::Leave { key, retain: false }).unwrap();
}

#[test]
fn disconnect_reclaims_an_unanswered_enqueue_but_preserves_a_delivered_place() {
    let dir = tempfile::tempdir().unwrap();
    let edge = InstanceId::generate();
    let seats = Authority::standalone();
    let handle = startup(
        Store::open(dir.path()).unwrap(),
        NetworkId::generate(),
        [edge],
        seats.clone(),
        Backend::ready("test", 1, (Ipv4Addr::LOCALHOST, 25565).into(), 2),
    );
    let host = &handle.0;
    let player = PlayerId(Uuid::from_u128(42));
    let enqueue = |who| {
        let op = Operation::Enqueue {
            receipt: true,
            member: who,
            entrance: Entrance::Address("local".into()),
            permissions: Vec::new(),
            facts: Facts::default(),
        };
        let (key, _): (Attachment, atoll_control::queues::Position) =
            serde_json::from_value(run(host, edge, op).unwrap()).unwrap();
        key
    };
    let close = |who: Member| {
        host.respond(
            Principal::new("fixture", [READ]),
            edge,
            Request::Disconnect {
                player,
                epoch: who.epoch,
            },
            None,
        )
    };
    login(host, edge, player).unwrap();
    let first = member(host, player);
    let lost = enqueue(first);
    assert_eq!(seats.inspect_queues().unwrap().queued, 1);
    // The listener has neither the reply nor an attachment to send in Leave.
    close(first).unwrap();
    assert!(seats.inspect_queues().unwrap().tickets.is_empty());

    login(host, edge, player).unwrap();
    let second = member(host, player);
    let key = enqueue(second);
    let accept = |member, key| run(host, edge, Operation::AcceptQueue { member, key });
    assert_eq!(accept(first, lost), Err(SeatError::Stale));
    assert_eq!(accept(second, lost), Err(SeatError::Stale));
    assert!(matches!(close(first), Err(StatusCode::CONFLICT)));
    accept(second, key).unwrap();
    let original = seats.inspect_queues().unwrap().tickets[0].ticket;
    // Disconnect can beat the asynchronous leave of a delivered ticket.
    close(second).unwrap();
    run(host, edge, Operation::Leave { key, retain: true }).unwrap();
    let view = seats.inspect_queues().unwrap();
    assert_eq!((view.queued, view.retained), (0, 1));
    assert_eq!(view.tickets[0].ticket, original);
}

#[test]
fn one_departure_does_not_suspend_other_tickets() {
    use atoll_control::queues::{Position, QueuePulse};
    let dir = tempfile::tempdir().unwrap();
    let edge = InstanceId::generate();
    let handle = startup(
        Store::open(dir.path()).unwrap(),
        NetworkId::generate(),
        [edge],
        Authority::standalone(),
        Backend::ready("test", 1, (Ipv4Addr::LOCALHOST, 25565).into(), 2),
    );
    let host = &handle.0;
    let enroll = |id| {
        let player = PlayerId(Uuid::from_u128(id));
        login(host, edge, player).unwrap();
        let member = member(host, player);
        let op = Operation::Enqueue {
            receipt: false,
            member,
            entrance: Entrance::Address("local".into()),
            permissions: Vec::new(),
            facts: Facts::default(),
        };
        let (key, _): (Attachment, Position) =
            serde_json::from_value(run(host, edge, op).unwrap()).unwrap();
        (member, key)
    };
    let (gone, first) = enroll(1);
    let (_, second) = enroll(2);
    let close = Request::Disconnect {
        player: gone.player,
        epoch: gone.epoch,
    };
    host.respond(Principal::new("fixture", [READ]), edge, close, None)
        .unwrap();
    let op = Operation::Positions(vec![(first, true), (second, true)]);
    let pulse: QueuePulse = serde_json::from_value(run(host, edge, op).unwrap()).unwrap();
    assert!(matches!(
        pulse.positions.as_slice(),
        [Err(SeatError::Stale), Ok(_)]
    ));
}

#[test]
fn a_queue_lease_cannot_be_cancelled_or_renewed_by_another_listener() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let network = NetworkId::generate();
    let edges = [InstanceId::generate(), InstanceId::generate()];
    let handle = startup(
        store,
        network,
        edges,
        Authority::standalone(),
        Backend::ready("test", 1, (Ipv4Addr::LOCALHOST, 25565).into(), 2),
    );
    let host = &handle.0;
    let player = PlayerId(Uuid::from_u128(42));
    login(host, edges[0], player).unwrap();
    let enqueue = || Operation::Enqueue {
        receipt: false,
        member: member(host, player),
        entrance: Entrance::Address("local".into()),
        permissions: Vec::new(),
        facts: Facts::default(),
    };
    assert_eq!(run(host, edges[1], enqueue()), Err(SeatError::Stale));
    let (key, _): (Attachment, atoll_control::queues::Position) =
        serde_json::from_value(run(host, edges[0], enqueue()).unwrap()).unwrap();
    assert_eq!(
        handle.counts().unwrap(),
        Counts {
            queued: 1,
            ..Default::default()
        }
    );
    let poll = || Operation::Positions(vec![(key, true)]);
    assert_eq!(run(host, edges[1], poll()), Err(SeatError::Stale));
    assert_eq!(
        run(host, edges[1], Operation::Leave { key, retain: false }),
        Err(SeatError::Stale)
    );
    let pulse: atoll_control::queues::QueuePulse =
        serde_json::from_value(run(host, edges[0], poll()).unwrap()).unwrap();
    assert_eq!(pulse.queued, 1);
    assert!(matches!(pulse.positions.as_slice(), [Ok(_)]));
    run(host, edges[0], Operation::Leave { key, retain: false }).unwrap();
    let pulse: atoll_control::queues::QueuePulse =
        serde_json::from_value(run(host, edges[0], poll()).unwrap()).unwrap();
    assert_eq!(pulse.queued, 0);
}

#[test]
fn three_edges_contend_for_the_last_two_destination_or_one_global_seat() {
    use atoll_routing::seats::Limits;
    for (connections, expected) in [(60, 2), (59, 1)] {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let edges = [
            InstanceId::generate(),
            InstanceId::generate(),
            InstanceId::generate(),
        ];
        let backend = Backend {
            connections: Some(58),
            participants: Some(58),
            group: Some(GroupId::generate()),
            instance: Some(InstanceId::generate()),
            ..Backend::ready("test", 1, (Ipv4Addr::LOCALHOST, 25565).into(), 60)
        };
        let seats = Authority::local(
            Limits {
                connections,
                ..Default::default()
            },
            Timestamp::now,
        );
        seats
            .publish_directory(vec![backend.candidate()], false)
            .unwrap();
        let handle = startup(store, network, edges, seats.clone(), backend.clone());
        let target = backend.candidate().target();
        let host = &handle.0;
        let mut batches: [Vec<Member>; 3] = Default::default();
        for index in 0..40 {
            let player = PlayerId(Uuid::from_u128(index as u128 + 1));
            login(host, edges[index % 3], player).unwrap();
            batches[index % 3].push(member(host, player));
        }
        let accepted = std::thread::scope(|scope| {
            let barrier = Arc::new(std::sync::Barrier::new(3));
            let jobs: Vec<_> = edges
                .into_iter()
                .zip(batches)
                .map(|(edge, batch)| {
                    let target = target.clone();
                    let barrier = barrier.clone();
                    scope.spawn(move || {
                        barrier.wait();
                        let mut count = 0;
                        for member in batch {
                            let outcome = run(
                                host,
                                edge,
                                Operation::Reserve {
                                    order: Some(1),
                                    id: RequestId::generate(),
                                    member,
                                    route: Box::default(),
                                    target: target.clone(),
                                    reclaim: false,
                                    budget: Duration::ZERO,
                                },
                            );
                            match outcome {
                                Ok(_) => count += 1,
                                Err(SeatError::Full | SeatError::GlobalFull) => {}
                                Err(other) => panic!("unexpected refusal: {other:?}"),
                            }
                        }
                        count
                    })
                })
                .collect();
            jobs.into_iter()
                .map(|job| job.join().unwrap())
                .sum::<usize>()
        });
        assert_eq!(accepted, expected);
        assert_eq!(seats.active_claims().unwrap().len(), expected);
        assert_eq!(handle.counts().unwrap().total(), 40);
    }
}

#[tokio::test]
async fn migration_preserves_one_queue_ticket_and_fences_old_or_mismatched_cookies() {
    let dir = tempfile::tempdir().unwrap();
    let network = NetworkId::generate();
    let source = InstanceId::generate();
    let target = InstanceId::generate();
    let seats = Authority::standalone();
    let handle = startup(
        Store::open(dir.path()).unwrap(),
        network,
        [source, target],
        seats.clone(),
        Backend::ready("test", 1, (Ipv4Addr::LOCALHOST, 25565).into(), 2),
    );
    let host = &handle.0;
    let player = PlayerId(Uuid::from_u128(42));
    let virtual_host = "island.example.invalid";
    login(host, source, player).unwrap();
    let session = member(host, player);
    let enqueue = || Operation::Enqueue {
        receipt: false,
        member: member(host, player),
        entrance: Entrance::Address(virtual_host.into()),
        permissions: Vec::new(),
        facts: Facts::default(),
    };
    let (key, _): (Attachment, atoll_control::queues::Position) =
        serde_json::from_value(run(host, source, enqueue()).unwrap()).unwrap();
    let ticket = seats.inspect_queues().unwrap().tickets[0].ticket;
    let issue = || Operation::Issue {
        member: session,
        destination: target,
        host: virtual_host.into(),
        waiting: Some(key),
    };
    let endpoint = |port| Endpoint {
        host: "replacement.example.invalid".into(),
        port,
    };
    assert_eq!(run(host, source, issue()), Err(SeatError::Ineligible));
    assert!(
        handle
            .set_destinations([(InstanceId::generate(), endpoint(25565))].into())
            .is_err()
    );
    assert!(
        handle
            .set_destinations([(target, endpoint(0))].into())
            .is_err()
    );
    handle
        .set_destinations([(target, endpoint(25565))].into())
        .unwrap();
    assert_eq!(run(host, target, issue()), Err(SeatError::Stale));
    let get = || {
        let offer: Offer = serde_json::from_value(run(host, source, issue()).unwrap()).unwrap();
        assert_eq!(offer.endpoint.host, "replacement.example.invalid");
        offer.cookie
    };
    let submit =
        |proxy, request| host.respond(Principal::new("fixture", [READ]), proxy, request, None);
    let redeem = |proxy, player, cookie| {
        submit(
            proxy,
            Request::Migrate {
                attempt: host.begin_login(proxy, player).unwrap(),
                player,
                name: "Fixture42".into(),
                cookie,
                addresses: address_tokens(&[7; 32], network, Ipv4Addr::LOCALHOST.into()),
            },
        )
    };
    let expired = get();
    host.cluster
        .as_ref()
        .unwrap()
        .lock()
        .unwrap()
        .handoffs
        .expire(player);
    assert!(matches!(
        redeem(target, player, expired),
        Err(StatusCode::CONFLICT)
    ));
    let revoked = get();
    handle
        .set_destinations([(target, endpoint(25566))].into())
        .unwrap();
    assert!(matches!(
        redeem(target, player, revoked),
        Err(StatusCode::CONFLICT)
    ));
    let replaced = get();
    let cookie = get();
    assert!(matches!(
        redeem(target, player, replaced),
        Err(StatusCode::CONFLICT)
    ));
    assert!(matches!(
        redeem(target, player, cookie),
        Err(StatusCode::TOO_EARLY)
    ));
    run(host, source, Operation::Leave { key, retain: true }).unwrap();
    submit(
        source,
        Request::Disconnect {
            player,
            epoch: session.epoch,
        },
    )
    .unwrap();
    assert_eq!(seats.inspect_queues().unwrap().retained, 1);
    let mut invalid = cookie;
    invalid[0] ^= 1;
    assert!(matches!(
        redeem(target, player, invalid),
        Err(StatusCode::CONFLICT)
    ));
    assert!(matches!(
        redeem(source, player, cookie),
        Err(StatusCode::CONFLICT)
    ));
    assert!(matches!(
        redeem(target, PlayerId(Uuid::from_u128(43)), cookie),
        Err(StatusCode::CONFLICT)
    ));
    let response = redeem(target, player, cookie).unwrap();
    let bytes = axum::body::to_bytes(response.into_body(), 1024)
        .await
        .unwrap();
    let (_, original): (serde_json::Value, String) = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(original, virtual_host);
    let new = member(host, player);
    assert_ne!(session.epoch, new.epoch);
    run(host, target, enqueue()).unwrap();
    assert_eq!(seats.inspect_queues().unwrap().tickets[0].ticket, ticket);
    assert_eq!(
        seats.transferable_ticket(key, session),
        Err(SeatError::Stale)
    );
    assert!(matches!(
        submit(
            source,
            Request::Disconnect {
                player,
                epoch: session.epoch
            }
        ),
        Err(StatusCode::CONFLICT)
    ));
    submit(
        target,
        Request::Disconnect {
            player,
            epoch: new.epoch,
        },
    )
    .unwrap();
    assert!(matches!(
        redeem(target, player, cookie),
        Err(StatusCode::CONFLICT)
    ));
    assert_eq!(handle.counts().unwrap().total(), 0);
}

#[test]
fn migration_revalidates_the_confirmed_grant_phase_and_release_at_reservation() {
    exercise_migration_grant(false);
    exercise_migration_grant(true);
}

fn exercise_migration_grant(replace_grant: bool) {
    use crate::{DirectoryPublisher, Snapshot};
    use atoll_types::ReleaseId;
    let dir = tempfile::tempdir().unwrap();
    let network = NetworkId::generate();
    let source = InstanceId::generate();
    let target = InstanceId::generate();
    let player = PlayerId(Uuid::from_u128(42));
    let backend = Backend {
        group: Some(GroupId::generate()),
        instance: Some(InstanceId::generate()),
        release: Some(ReleaseId::generate().to_string()),
        ..Backend::ready("test", 1, (Ipv4Addr::LOCALHOST, 25565).into(), 2)
    };
    let (mut publisher, reader) =
        DirectoryPublisher::new(Snapshot::new(1, vec![backend.clone()]).unwrap());
    let seats = Authority::standalone();
    let store = Store::open(dir.path()).unwrap();
    let (_, handle) = cluster_authority(
        atoll_auth::Authenticator::new(store.clone()),
        store,
        network,
        [(TokenId::generate(), source), (TokenId::generate(), target)].into(),
        seats.clone(),
        Arc::new(reader),
    )
    .unwrap();
    let host = &handle.0;
    let (claim, original, current) = occupy(host, &backend, source, player);
    handle
        .set_destinations(
            [(
                target,
                Endpoint {
                    host: "next.example.invalid".into(),
                    port: 25565,
                },
            )]
            .into(),
        )
        .unwrap();
    let issue = |member| Operation::Issue {
        member,
        destination: target,
        host: "original".into(),
        waiting: None,
    };
    assert_eq!(run(host, source, issue(original)), Err(SeatError::Stale));
    let offer: Offer = serde_json::from_value(run(host, source, issue(current)).unwrap()).unwrap();
    host.respond(
        Principal::new("fixture", [READ]),
        source,
        Request::Disconnect {
            player,
            epoch: current.epoch,
        },
        None,
    )
    .unwrap();
    assert_eq!(seats.status(&claim).unwrap(), Status::Grant);
    host.respond(
        Principal::new("fixture", [READ]),
        target,
        Request::Migrate {
            attempt: host.begin_login(target, player).unwrap(),
            player,
            name: "Fixture42".into(),
            addresses: address_tokens(&[7; 32], network, Ipv4Addr::LOCALHOST.into()),
            cookie: offer.cookie,
        },
        None,
    )
    .unwrap();
    let session = member(host, player);
    let reserve = || Operation::Reserve {
        order: Some(1),
        member: session,
        id: RequestId::generate(),
        route: Box::new(RouteRequest {
            purpose: atoll_routing::Purpose::Reconnect,
            ..Default::default()
        }),
        target: claim.target.clone(),
        reclaim: true,
        budget: Duration::ZERO,
    };
    let next = Backend {
        release: Some(ReleaseId::generate().to_string()),
        ..backend.clone()
    };
    let later = Backend {
        phase: Some("ended".into()),
        ..backend.clone()
    };
    for (revision, changed) in [(2, next), (3, later)] {
        publisher
            .replace(Snapshot::new(revision, vec![changed]).unwrap())
            .unwrap();
        assert_eq!(run(host, target, reserve()), Err(SeatError::Stale));
        assert_eq!(seats.status(&claim).unwrap(), Status::Grant);
    }
    publisher
        .replace(Snapshot::new(4, vec![backend.clone()]).unwrap())
        .unwrap();

    // Late source cleanup and inventories cannot invalidate a new owner.
    run(
        host,
        source,
        Operation::Retire(Retirement {
            claim: claim.clone(),
            end: End::Release,
            at: Timestamp::now(),
        }),
    )
    .unwrap();
    let late = run(
        host,
        source,
        Operation::Renew {
            records: vec![Inventory {
                player,
                epoch: current.epoch,
                occupied: Some(claim.reservation),
                moving: false,
            }],
        },
    )
    .unwrap();
    assert_eq!(late, serde_json::json!([[player, current.epoch]]));
    assert_eq!(member(host, player), session);
    assert_eq!(seats.status(&claim).unwrap(), Status::Grant);
    let hint = run(host, target, Operation::Grant(session)).unwrap();
    assert_eq!(hint, serde_json::to_value(&claim.target).unwrap());
    if replace_grant {
        // Simulate an independent writer releasing and reissuing the same
        // player's seat on this exact generation between ranking and reserve.
        seats.release(&claim).unwrap();
        let replacement = seats
            .reserve(
                RequestId::generate(),
                current,
                &RouteRequest::default(),
                &backend.candidate(),
                false,
            )
            .unwrap();
        seats.redeem(&replacement).unwrap();
        seats.confirm(&replacement, current.epoch).unwrap();
        seats.edge_lost(&replacement).unwrap();
        assert_ne!(replacement.reservation, claim.reservation);
        assert_eq!(replacement.target, claim.target);
        assert_eq!(run(host, target, reserve()), Err(SeatError::Stale));
        let fallback = || Operation::Reserve {
            order: Some(1),
            member: session,
            id: RequestId::generate(),
            route: Box::new(RouteRequest {
                purpose: atoll_routing::Purpose::Fallback,
                ..Default::default()
            }),
            target: claim.target.clone(),
            reclaim: false,
            budget: Duration::ZERO,
        };
        assert_eq!(run(host, target, fallback()), Err(SeatError::Stale));
        assert_eq!(seats.status(&replacement).unwrap(), Status::Grant);
        seats.release(&replacement).unwrap();
        assert_eq!(run(host, target, reserve()), Err(SeatError::Stale));
        run(host, target, fallback()).unwrap();
        return;
    }
    let fresh: Claim = serde_json::from_value(run(host, target, reserve()).unwrap()).unwrap();
    assert_ne!(fresh.reservation, claim.reservation);
    assert_eq!(fresh.target, claim.target);
    assert_eq!(fresh.member, session);
    assert_eq!(seats.status(&claim).unwrap(), Status::Released);
}
