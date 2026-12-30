use std::time::Duration;

use super::*;
use atoll_control::queues::{Attachment, Entrance, MatchPhase, run_once};
use atoll_routing::matchmaking::Deferred;
use atoll_social::{Change, commit, overview};
use atoll_types::social::{FriendAction, FriendChange, InviteRequest, PartyAction};

#[path = "matchmaking/finish.rs"]
mod finish;

#[path = "matchmaking/reconnect.rs"]
mod reconnect;

#[path = "matchmaking/skips.rs"]
mod skips;
#[path = "matchmaking/startup.rs"]
mod startup;

struct Room {
    host: Host,
    f: Fixture,
    seats: admission::Authority,
    players: [Member; 2],
    keys: [Attachment; 2],
}

impl Room {
    fn form_party(host: &Host, network: NetworkId, players: [Member; 2]) {
        let [leader, member] = players.map(|p| p.reference.unwrap());
        let now = Timestamp::now();
        host.store
            .write(|tx| {
                for (actor, target, action) in [
                    (leader, member, FriendAction::Request),
                    (member, leader, FriendAction::Accept),
                ] {
                    commit(
                        tx,
                        network,
                        actor,
                        &Change::Friend(FriendChange { target, action }),
                        now,
                    )?;
                }
                for action in [
                    PartyAction::Create,
                    PartyAction::Invite {
                        request: InviteRequest { recipient: member },
                    },
                ] {
                    commit(tx, network, leader, &Change::Party(action), now)?;
                }
                let invite = overview(tx, network, leader, now)?.party.unwrap().invites[0];
                commit(
                    tx,
                    network,
                    member,
                    &Change::Party(PartyAction::Accept {
                        party: invite.party,
                        invite: invite.id,
                    }),
                    now,
                )?;
                Ok(())
            })
            .unwrap();
    }

    async fn new(dir: &TempDir) -> Self {
        Self::with_kind(dir, "arena", None).await
    }

    /// `game` is a component the group's template pins.
    async fn with_kind(dir: &TempDir, kind: &str, game: Option<&[u8]>) -> Self {
        Self::with_seats(dir, kind, game, 2).await
    }

    /// Every match takes two players. `seats` is the limit of the whole server.
    async fn with_seats(dir: &TempDir, kind: &str, game: Option<&[u8]>, seats: u32) -> Self {
        Self::start(dir, kind, game, seats, false).await
    }

    async fn start(dir: &TempDir, kind: &str, game: Option<&[u8]>, seats: u32, menu: bool) -> Self {
        let host = Host::open(dir);
        let game = game.map(|bytes| host.store.blobs().put(bytes).unwrap());
        let unit = if kind == "arena" {
            "matches"
        } else {
            "exclusive_rounds"
        };
        let f = Fixture::with_game(
            &host,
            json!({"players":seats,(unit):if kind=="arena" {2} else {1}}),
            kind,
            0,
            game,
        )
        .await;
        let network = f.network;
        let op = host.operator();
        assert_eq!(f.node.poll(&host).await["assignments"], json!([]));
        let mut policy = f.group.clone();
        policy["policy"] = json!({"ready_buffer":{"ready":0,"max":2}});
        policy["counter"] = json!({"unit":unit,"idle_seconds":10});
        op.change("group.scaling.set", policy).await;
        op.change(
            "queue.settings.set",
            json!({
                "network_id":network,"expected_revision":0,
                "policy":{"rooms":[{
                    "host":"play.example","group":f.group["group_id"],"minimum":2,
                    "shorten_at":2,"capacity":2,"countdown_seconds":0,"short_seconds":0,
                    "matchmaking":{"revision":1,"teams":1,"team_size":2,"prepare_seconds":10,
                    "round_seconds":120,"capabilities":["java","velocity"]}
                }]}
            }),
        )
        .await;
        let players = ["Leader", "Member"].map(|name| host.login(network, name));
        Self::form_party(&host, network, players);
        let seats = admission::Authority::managed(host.store.clone(), network);
        let keys = if menu {
            let group = serde_json::from_value(f.group["group_id"].clone()).unwrap();
            let enter = |member| {
                seats.enqueue_at(member, &Entrance::Menu { group }, &[], Default::default())
            };
            let stale = Member {
                epoch: atoll_types::players::SessionEpoch::generate(),
                ..players[0]
            };
            assert!(matches!(enter(stale), Err(SeatError::Ineligible)));
            assert!(seats.inspect_queues().unwrap().tickets.is_empty());
            let (leader, position) = enter(players[0]).unwrap();
            assert_eq!(position.menu_host.as_deref(), Some("play.example"));
            let other = seats.enqueue(players[1], "play.example", &[]).unwrap();
            [leader, other]
        } else {
            players.map(|p| seats.enqueue(p, "play.example", &[]).unwrap())
        };
        seats.queue_positions(&keys.map(|key| (key, true))).unwrap();
        let forecast = op.read("group.scaling.plan", f.group.clone()).await;
        assert_eq!(forecast["forecast"]["queued"], 1);
        assert_eq!(forecast["plan"]["target"], 1);
        assert!(
            atoll_control::scaling::run_once(&host.store, Timestamp::now())
                .unwrap()
                .is_empty()
        );
        f.ready_replica(&host).await;
        let room = Self {
            host,
            f,
            seats,
            players,
            keys,
        };
        if kind == "arena" {
            room.report(None, None).await;
        }
        room
    }

    fn advance(&self) {
        self.seats.refresh().unwrap();
    }
    async fn report(&self, sequence: Option<u64>, state: Option<&str>) {
        self.report_map(sequence, state, "empty").await;
    }
    async fn report_map(&self, sequence: Option<u64>, state: Option<&str>, map: &str) {
        let ack = sequence.map(|s| json!({"sequence":s,"match_id":7}));
        self.report_ack(ack, state, map).await;
    }
    /// The arena acknowledged the command without a match: it refused it.
    async fn refuse(&self, sequence: u64, state: Option<&str>) {
        self.report_ack(Some(json!({"sequence":sequence})), state, "empty")
            .await;
    }
    async fn report_ack(&self, ack: Option<Value>, state: Option<&str>, map: &str) {
        let matches: Vec<_> = state
            .into_iter()
            .map(|state| {
                json!({
                    "id":7,"map":map,"revision":1,"state":state,"resets":0,"players":0
                })
            })
            .collect();
        self.report_matches(ack, json!(matches)).await;
    }
    async fn report_matches(&self, ack: Option<Value>, matches: Value) {
        let f = &self.f;
        let snapshot = f.node.poll(&self.host).await;
        let mut heartbeat = f.node.ready_heartbeat(&snapshot);
        let runtime = &mut heartbeat["instances"][0]["runtime"];
        runtime["capabilities"]
            .as_array_mut()
            .unwrap()
            .push(json!(atoll_control::ARENA_CAPABILITY));
        runtime["arena"] = json!({"capacity":2,"matches":matches,"last_command":ack});
        f.node
            .client(&self.host)
            .change(control::NODE_HEARTBEAT, heartbeat)
            .await;
    }

    async fn command(&self) -> Value {
        self.f.node.poll(&self.host).await["assignments"][0]["arena_command"].clone()
    }

    async fn prepare(&self) {
        self.advance();
        let create = self.command().await;
        assert_eq!(create["sequence"], 1);
        assert_eq!(create["action"]["create"]["revision"], 1);
        let restarted = admission::Authority::managed(self.host.store.clone(), self.f.network);
        for _ in 0..10 {
            restarted.refresh().unwrap();
        }
        assert_eq!(self.command().await, create);
        assert_eq!(self.seats.inspect().unwrap().held, 0);
        let plan = self
            .host
            .operator()
            .read("group.scaling.plan", self.f.group.clone())
            .await;
        assert_eq!(plan["forecast"]["queued"], 0);
        assert_eq!(plan["forecast"]["occupied"], 1);
        self.report(Some(1), Some("ready")).await;
        self.advance();
    }

    async fn collect(&self) -> Vec<atoll_routing::seats::Claim> {
        self.prepare().await;
        if self.command().await["action"]["game"].is_object() {
            self.report(Some(2), Some("ready")).await;
            self.advance();
        }
        self.claims().await
    }

    /// The seats of both players in a prepared match.
    async fn claims(&self) -> Vec<atoll_routing::seats::Claim> {
        assert_eq!(self.seats.inspect().unwrap().held, 2);
        let instances: Vec<Instance> = serde_json::from_value(
            self.host
                .operator()
                .read("instance.list", self.f.group.clone())
                .await,
        )
        .unwrap();
        let dest = instances[0].routing_replica(Timestamp::now());
        let mut claims = Vec::new();
        for (member, key) in self.players.into_iter().zip(self.keys) {
            let position = self.seats.queue_position(key, true).unwrap();
            let (request, target) = position.offer.unwrap();
            assert_eq!(target, dest.target());
            let route = RouteRequest {
                purpose: Purpose::PartyMove,
                host: "play.example".into(),
                group: Some(dest.group.clone()),
                instance: Some(dest.replica.clone()),
                ..Default::default()
            };
            // The proxy ranks again after all seats were charged. Exactly
            // this member's own hold must be subtracted from the overlay.
            let mut projected = dest.clone();
            self.seats
                .pressure(member.player)
                .unwrap()
                .apply(&mut projected, true);
            assert_eq!(projected.pending, 1);
            let seconds = Timestamp::now().into_jiff().as_second() as u64;
            let decision =
                atoll_routing::CompiledPolicy::default().evaluate(&route, &[projected], seconds);
            assert_eq!(decision.selected, Some(target));
            let claim = self
                .seats
                .reserve(request, member, &route, &dest, true)
                .unwrap();
            let placement = claim.placement.unwrap();
            assert_eq!((placement.slot, placement.team), (Some(7), 1));
            let reopened = admission::Authority::managed(self.host.store.clone(), self.f.network);
            for _ in 0..100 {
                assert_eq!(
                    reopened.reserve(request, member, &route, &dest, true),
                    Err(SeatError::Replay)
                );
            }
            claims.push(claim);
        }
        assert_eq!(claims[0].reservation, claims[1].reservation);
        claims
    }
}

#[tokio::test]
async fn a_free_slot_without_player_seats_needs_another_arena() {
    let dir = TempDir::new().unwrap();
    let room = Room::new(&dir).await;
    room.prepare().await;
    assert_eq!(room.seats.inspect().unwrap().held, 2);
    let next = ["NextA", "NextB"].map(|name| {
        let player = room.host.login(room.f.network, name);
        let key = room.seats.enqueue(player, "play.example", &[]).unwrap();
        (key, true)
    });
    room.seats.queue_positions(&next).unwrap();
    let view = room
        .host
        .operator()
        .read("group.scaling.plan", room.f.group.clone())
        .await;
    assert_eq!(view["forecast"]["occupied"], 1);
    assert_eq!(view["forecast"]["queued"], 1);
    assert_eq!(view["plan"]["target"], 2);
}

#[tokio::test]
async fn waiting_for_a_missing_lobby_does_not_stop_a_ready_arena() {
    let dir = tempfile::tempdir().unwrap();
    let room = Room::new(&dir).await;
    let waiting = room.host.login(room.f.network, "Returning");
    let lobby = room.seats.enqueue(waiting, "", &[]).unwrap();
    assert!(!room.seats.queue_position(lobby, true).unwrap().room);

    // The third player waits across both arena creation and seat allocation.
    // This network has only an arena, so no lobby seat can be taken.
    let claims = room.collect().await;
    assert_eq!(claims.len(), 2);
    assert!(
        room.seats
            .queue_position(lobby, true)
            .unwrap()
            .offer
            .is_none()
    );
    let view = room.seats.inspect_queues().unwrap();
    assert_eq!((view.queued, view.connecting), (1, 2));
    assert_eq!(view.matches[0].phase, MatchPhase::Transferring);
}

#[tokio::test]
async fn a_menu_and_an_address_scale_one_party_from_zero_and_cancellation_fences_both() {
    let dir = tempfile::tempdir().unwrap();
    let room = Room::start(&dir, "arena", None, 2, true).await;
    let claims = room.collect().await;
    // Both seats belong to one allocation. The lobby player changes their
    // mind while the party member who joined by address is already dialing.
    room.seats.redeem(&claims[1]).unwrap();
    room.seats.leave_queue(room.keys[0], false).unwrap();
    let (_, lobby) = room
        .seats
        .enqueue_with_position(room.players[0], "", &[])
        .unwrap();
    assert!(!lobby.room);
    assert_eq!(
        room.seats.confirm(&claims[1], claims[1].member.epoch),
        Err(SeatError::Stale)
    );
    room.advance();
    assert_eq!(room.seats.inspect().unwrap().held, 0);
    assert_eq!(room.command().await["action"]["close"]["match_id"], 7);
    assert!(room.seats.queue_position(room.keys[1], true).unwrap().room);
}

#[tokio::test]
async fn scale_a_party_from_zero_and_start_only_after_both_arrive() {
    let dir = tempfile::tempdir().unwrap();
    let room = Room::new(&dir).await;
    let claims = room.collect().await;
    for (index, claim) in claims.iter().enumerate() {
        room.seats.redeem(claim).unwrap();
        room.seats.confirm(claim, claim.member.epoch).unwrap();
        room.advance();
        assert_eq!(room.command().await["sequence"], index + 1);
    }
    assert_eq!(room.command().await["action"]["start"]["match_id"], 7);
    room.report(Some(2), Some("running")).await;
    room.advance();
    let view = room.seats.inspect_queues().unwrap();
    assert_eq!(view.matches[0].phase, MatchPhase::Running);
    assert!(view.tickets.is_empty());
    for c in &claims {
        room.seats.release(c).unwrap();
    }
    room.advance();
    let close = room.command().await;
    assert_eq!(close["action"]["close"]["match_id"], 7);
    room.report(Some(3), None).await;
    for _ in 0..10 {
        room.advance();
    }
    assert!(room.seats.inspect_queues().unwrap().matches.is_empty());
    assert_eq!(room.command().await, close);
}

#[tokio::test]
async fn a_failed_party_transfer_rolls_back_sibling_holds_and_closes_the_slot() {
    let dir = tempfile::tempdir().unwrap();
    let room = Room::new(&dir).await;
    let before = room.seats.inspect_queues().unwrap();
    let claims = room.collect().await;
    room.seats.release(&claims[0]).unwrap();
    assert_eq!(room.seats.redeem(&claims[1]), Err(SeatError::Stale));
    room.advance();
    assert_eq!(room.seats.inspect().unwrap().held, 0);
    assert_eq!(room.command().await["action"]["close"]["match_id"], 7);
    let after = room.seats.inspect_queues().unwrap();
    assert_eq!(after.queued, 2);
    for (a, b) in before.tickets.iter().zip(after.tickets.iter()) {
        assert_eq!(a.ticket, b.ticket);
        assert_eq!(a.sequence, b.sequence);
    }
}

#[tokio::test]
async fn timeout_rejects_late_readiness_and_closes_the_unclaimed_slot() {
    let dir = tempfile::tempdir().unwrap();
    let room = Room::new(&dir).await;
    room.advance();
    let future = Timestamp::now()
        .checked_add(Duration::from_secs(11))
        .unwrap();
    run_once(&room.host.store, room.f.network, future).unwrap();
    assert_eq!(
        room.seats.inspect_queues().unwrap().matches[0].phase,
        MatchPhase::Closing
    );
    room.report(Some(1), Some("ready")).await;
    run_once(&room.host.store, room.f.network, future).unwrap();
    assert_eq!(room.seats.inspect().unwrap().held, 0);
    assert_eq!(room.command().await["action"]["close"]["match_id"], 7);
    assert_eq!(room.seats.inspect_queues().unwrap().queued, 2);
}

#[tokio::test]
async fn party_change_during_preparation_keeps_tickets_without_charging_a_seat() {
    let dir = tempfile::tempdir().unwrap();
    let room = Room::new(&dir).await;
    room.advance();
    room.host
        .store
        .write(|tx| {
            commit(
                tx,
                room.f.network,
                room.players[1].reference.unwrap(),
                &Change::Party(PartyAction::Leave),
                Timestamp::now(),
            )?;
            Ok(())
        })
        .unwrap();
    room.report(Some(1), Some("ready")).await;
    room.advance();
    assert_eq!(room.seats.inspect().unwrap().held, 0);
    assert_eq!(room.seats.inspect_queues().unwrap().queued, 2);
    assert_eq!(room.command().await["action"]["close"]["match_id"], 7);
}

#[tokio::test]
async fn cancelled_party_member_fences_sibling_before_the_next_pulse() {
    let dir = tempfile::tempdir().unwrap();
    let room = Room::new(&dir).await;
    let claims = room.collect().await;
    room.seats.redeem(&claims[1]).unwrap();
    room.seats.leave_queue(room.keys[0], false).unwrap();
    assert_eq!(
        room.seats.confirm(&claims[1], claims[1].member.epoch),
        Err(SeatError::Stale)
    );
    room.advance();
    assert_eq!(room.seats.inspect().unwrap().held, 0);
    assert_eq!(room.command().await["action"]["close"]["match_id"], 7);
}

#[tokio::test]
async fn readiness_for_an_unpinned_map_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let room = Room::new(&dir).await;
    room.advance();
    room.report_map(Some(1), Some("ready"), "other").await;
    room.advance();
    assert_eq!(room.seats.inspect().unwrap().held, 0);
    assert_eq!(room.command().await["action"]["close"]["match_id"], 7);
}

#[tokio::test]
async fn dedicated_round_needs_an_explicit_waiting_phase_and_owns_one_instance() {
    let dir = tempfile::tempdir().unwrap();
    let room = Room::with_kind(&dir, "game", None).await;
    room.advance();
    assert!(room.seats.inspect_queues().unwrap().matches.is_empty());
    let f = &room.f;
    let snapshot = f.node.poll(&room.host).await;
    let mut heartbeat = f.node.ready_heartbeat(&snapshot);
    heartbeat["instances"][0]["runtime"]["game_phase"] = json!("waiting");
    f.node
        .client(&room.host)
        .change(control::NODE_HEARTBEAT, heartbeat)
        .await;
    room.advance();
    let leases = room.seats.inspect_queues().unwrap().matches;
    assert_eq!(leases.len(), 1);
    assert_eq!(leases[0].phase, MatchPhase::Preparing);
    assert_eq!(leases[0].slot, None);
    let plan = room
        .host
        .operator()
        .read("group.scaling.plan", f.group.clone())
        .await;
    assert_eq!(plan["forecast"]["occupied"], 1);
    assert_eq!(plan["forecast"]["queued"], 0);
    room.advance();
    assert_eq!(room.seats.inspect().unwrap().held, 2);
    assert!(room.command().await.is_null());
    for key in room.keys {
        let (_, target) = room.seats.queue_position(key, true).unwrap().offer.unwrap();
        assert_eq!(target.replica, leases[0].instance.to_string());
    }
}

#[tokio::test]
async fn a_refused_game_names_its_reason_until_the_arena_runs_it() {
    let dir = tempfile::tempdir().unwrap();
    let room = Room::with_kind(&dir, "arena", Some(b"component")).await;
    let group = serde_json::from_value(room.f.group["group_id"].clone()).unwrap();
    let deferred = || {
        let tickets = room.seats.inspect_queues().unwrap().tickets;
        assert_eq!(tickets.len(), 2);
        tickets.into_iter().map(|t| t.deferred).collect::<Vec<_>>()
    };
    let preparation = vec![Some(Deferred::Preparation); 2];
    room.advance();
    room.report(Some(1), Some("ready")).await;
    room.advance();
    let command = room.command().await;
    assert_eq!(command["action"]["game"]["match_id"], 7);
    assert_eq!(room.seats.inspect().unwrap().held, 0);

    room.refuse(2, Some("ready")).await;
    room.advance();
    assert_eq!(room.command().await["action"]["close"]["match_id"], 7);
    let view = room.seats.inspect_queues().unwrap();
    assert_eq!(view.matches[0].phase, MatchPhase::Closing);
    let reason = view.matches[0].reason.clone().unwrap();
    assert!(reason.contains("refused to run game build"), "{reason}");
    assert_eq!(view.failures[&group].reason, reason);
    assert_eq!(deferred(), preparation);

    // The match is gone. Its reason stays while the queue tries again.
    room.report(Some(3), None).await;
    room.seats
        .queue_positions(&room.keys.map(|key| (key, true)))
        .unwrap();
    for _ in 0..3 {
        room.advance();
    }
    assert_eq!(room.command().await["sequence"], 4);
    assert_eq!(
        room.seats.inspect_queues().unwrap().failures[&group].reason,
        reason
    );
    assert_eq!(deferred(), preparation);

    // An arena that runs the game seats players. The start of the round clears the reason.
    room.report(Some(4), Some("ready")).await;
    room.advance();
    assert_eq!(room.command().await["action"]["game"]["match_id"], 7);
    assert_eq!(room.seats.inspect().unwrap().held, 0);
    room.report(Some(5), Some("ready")).await;
    room.advance();
    assert_eq!(room.seats.inspect().unwrap().held, 2);
    assert_eq!(
        room.seats.inspect_queues().unwrap().failures[&group].reason,
        reason
    );
    for claim in room.claims().await {
        room.seats.redeem(&claim).unwrap();
        room.seats.confirm(&claim, claim.member.epoch).unwrap();
    }
    room.advance();
    let start = room.command().await;
    assert_eq!(start["sequence"], 6);
    assert_eq!(start["action"]["start"]["match_id"], 7);
    room.report(Some(6), Some("running")).await;
    room.advance();
    let view = room.seats.inspect_queues().unwrap();
    assert_eq!(view.matches[0].phase, MatchPhase::Running);
    assert!(view.failures.is_empty());
}

#[tokio::test]
async fn an_unanswered_game_assignment_ends_at_the_deadline_with_a_reason() {
    let dir = tempfile::tempdir().unwrap();
    let room = Room::with_kind(&dir, "arena", Some(b"component")).await;
    room.advance();
    room.report(Some(1), Some("ready")).await;
    room.advance();
    let future = Timestamp::now()
        .checked_add(Duration::from_secs(11))
        .unwrap();
    run_once(&room.host.store, room.f.network, future).unwrap();
    let view = room.seats.inspect_queues().unwrap();
    assert_eq!(view.matches[0].phase, MatchPhase::Closing);
    let reason = view.matches[0].reason.clone().unwrap();
    assert!(reason.contains("in time"), "{reason}");
    assert_eq!(room.seats.inspect().unwrap().held, 0);
}

#[tokio::test]
async fn a_game_pinned_outside_an_arena_group_is_reported_instead_of_waiting() {
    let dir = tempfile::tempdir().unwrap();
    let room = Room::with_kind(&dir, "game", Some(b"component")).await;
    room.advance();
    let view = room.seats.inspect_queues().unwrap();
    assert!(view.matches.is_empty());
    assert_eq!(view.failures.len(), 1);
    assert!(
        view.failures
            .values()
            .all(|f| f.reason.contains("needs an arena")),
        "{:?}",
        view.failures
    );
    assert!(
        view.tickets
            .iter()
            .all(|t| t.deferred == Some(Deferred::Preparation))
    );
}

#[tokio::test]
async fn a_running_round_fences_another_mode_and_preserves_a_reconnect_slot() {
    let dir = tempfile::tempdir().unwrap();
    let room = Room::new(&dir).await;
    let claims = room.collect().await;
    for claim in &claims {
        room.seats.redeem(claim).unwrap();
        room.seats.confirm(claim, claim.member.epoch).unwrap();
    }
    room.advance();
    room.report(Some(2), Some("running")).await;
    room.advance();
    let first = room.players[0];
    assert!(matches!(
        room.seats.enqueue(first, "play.example", &[]),
        Err(SeatError::Ineligible)
    ));
    room.seats.edge_lost(&claims[0]).unwrap();
    let auth = Authenticator::new(room.host.store.clone());
    let proxy = InstanceId::generate();
    let session = auth
        .player_login(
            Subject {
                network: room.f.network,
                player: first.player,
            },
            Profile {
                name: "Leader".into(),
                skin: None,
            },
            Destination {
                proxy,
                backend: proxy,
                world: "atoll:holding".into(),
            },
        )
        .unwrap();
    let returning = Member {
        epoch: session.session().epoch,
        ..first
    };
    let instances: Vec<Instance> = serde_json::from_value(
        room.host
            .operator()
            .read("instance.list", room.f.group.clone())
            .await,
    )
    .unwrap();
    let dest = instances[0].routing_replica(Timestamp::now());
    let route = RouteRequest {
        purpose: Purpose::Reconnect,
        instance: Some(dest.replica.clone()),
        ..Default::default()
    };
    let claim = room
        .seats
        .reserve_routed(
            atoll_routing::seats::RequestId::generate(),
            returning,
            &route,
            admission::Candidate {
                replica: &dest,
                includes_local: true,
                policy: Default::default(),
                reclaim: true,
            },
        )
        .unwrap();
    assert_eq!(claim.placement, claims[0].placement);
    room.seats.redeem(&claim).unwrap();
    room.seats.confirm(&claim, claim.member.epoch).unwrap();
    assert_eq!(room.seats.inspect().unwrap().occupied, 2);
}

#[tokio::test]
async fn stale_create_ack_cannot_take_or_close_an_existing_match() {
    let dir = tempfile::tempdir().unwrap();
    let room = Room::new(&dir).await;
    room.report(None, Some("ready")).await;
    room.advance();
    let initial = room.command().await;
    assert_eq!(initial["sequence"], 1);
    room.report(Some(1), Some("ready")).await;
    room.advance();
    assert_eq!(room.seats.inspect().unwrap().held, 0);
    assert_eq!(room.command().await, initial);
    assert_eq!(room.seats.inspect_queues().unwrap().queued, 2);
}

#[tokio::test]
async fn dense_allocation_fills_an_eligible_partial_arena_before_an_empty_peer() {
    let dir = tempfile::tempdir().unwrap();
    let room = Room::new(&dir).await;
    let f = &room.f;
    let first = f.node.poll(&room.host).await["assignments"][0]["id"].clone();
    let mut request = f.scale(2);
    request["expires_at"] = json!(
        Timestamp::now()
            .checked_add(Duration::from_secs(90))
            .unwrap()
    );
    room.host.operator().change("group.scale", request).await;
    let snapshot = f.node.poll(&room.host).await;
    let assignments = snapshot["assignments"].as_array().unwrap();
    assert_eq!(assignments.len(), 2);
    let next = assignments.iter().find(|a| a["id"] != first).unwrap();
    for phase in ["preparing", "starting", "ready"] {
        f.node.report(&room.host, next, phase).await;
    }
    let snapshot = f.node.poll(&room.host).await;
    let mut heartbeat = f.node.ready_heartbeat(&snapshot);
    let mut reports = Vec::new();
    for assignment in snapshot["assignments"].as_array().unwrap() {
        let mut sample = snapshot.clone();
        sample["assignments"] = json!([assignment]);
        let mut report = f.node.ready_heartbeat(&sample)["instances"][0].clone();
        let runtime = &mut report["runtime"];
        runtime["capabilities"]
            .as_array_mut()
            .unwrap()
            .push(json!(atoll_control::ARENA_CAPABILITY));
        runtime["arena"] = json!({"capacity":2,"matches":[]});
        if assignment["id"] != first {
            runtime["arena"]["matches"] = json!([{"id":2,"map":"empty","revision":1,"state":"running","resets":0,"players":0}]);
        }
        reports.push(report);
    }
    heartbeat["instances"] = json!(reports);
    f.node
        .client(&room.host)
        .change(control::NODE_HEARTBEAT, heartbeat)
        .await;
    room.advance();
    let leases = room.seats.inspect_queues().unwrap().matches;
    assert_eq!(leases.len(), 1);
    assert_eq!(json!(leases[0].instance), next["id"]);
}

#[tokio::test]
async fn a_finished_round_leads_to_the_original_address_only_without_a_lobby() {
    let dir = tempfile::tempdir().unwrap();
    let room = Room::new(&dir).await;
    let op = room.host.operator();
    let network = room.f.network;
    let game: atoll_types::GroupId =
        serde_json::from_value(room.f.group["group_id"].clone()).unwrap();
    // Each visitor finished a round, so no ticket is left.
    let line = |name: &str| {
        let (key, position) = room
            .seats
            .enqueue_at(
                room.host.login(network, name),
                &Entrance::Fallback {
                    host: "play.example".into(),
                },
                &[],
                Default::default(),
            )
            .unwrap();
        room.seats.leave_queue(key, false).unwrap();
        position.room.then_some(position.group).flatten()
    };
    assert_eq!(line("Without"), Some(game));

    let mut template = room.f.template.clone();
    template["template_id"] = op
        .change(
            "template.create",
            json!({"network_id":network,"name":"entry"}),
        )
        .await["id"]
        .clone();
    template["manifest"]["distro"] = json!("lobby");
    template["manifest"]["capacity"] = json!({"players":20});
    op.change("template.publish", template.clone()).await;
    let lobby = op
        .change(
            "group.create",
            json!({
                "network_id":network,"name":"entry","environment":"dev","kind":"lobby",
                "template_id":template["template_id"],"revision":1,
                "policy":{"fixed":{"replicas":0}}
            }),
        )
        .await;
    assert_eq!(line("Closed"), Some(game));

    let target = json!({"network_id":network,"group_id":lobby["id"]});
    let mut demand = target.clone();
    demand["policy"] = json!({"ready_buffer":{"ready":0,"max":1}});
    op.change("group.scaling.set", demand).await;
    assert_eq!(line("Sleeping"), None);
}
