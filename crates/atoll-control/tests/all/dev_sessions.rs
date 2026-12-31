//! Exercise the real scaling writer, node reports and queue with a controlled idle clock.
#![cfg(test)]

use std::time::Duration;

use atoll_control::{
    ARENA_CAPABILITY, ArenaReport, Assignments, Boundary, Change, CreateEnvironment, CreateGroup,
    CreateNetwork, CreateTemplate, Group, GroupRef, Heartbeat, Intent, JAVA_PROTOCOL, Policy, Poll,
    PublishTemplate, Query, RegisterNode, Report, RuntimePhase, RuntimeReport, ScaleGroup,
    admission::Authority,
    queues::{Attachment, GetQueueSettings, MatchPhase, SetQueueSettings},
    scaling,
};
use atoll_routing::{matchmaking::Deferred, seats::Member};
use atoll_store::{Storage, Store};
use atoll_types::{
    InstanceId, PlayerId, Timestamp, TokenId,
    players::{PlayerRef, SessionEpoch},
    social::SessionEvent,
};
use serde_json::{Value, json};
use tempfile::TempDir;

mod restarts;

fn change<C: Change>(store: &Store, scope: Boundary, now: Timestamp, input: Value) -> C::Output {
    let command: C = serde_json::from_value(input).unwrap();
    store
        .write(|tx| {
            let plan = command.preview(tx, store, scope, now)?;
            Ok(plan.commit(tx)?)
        })
        .unwrap()
}

struct Dev {
    store: Store,
    group: GroupRef,
    node: Poll,
    agent: Boundary,
    now: Timestamp,
}

impl Dev {
    fn new(dir: &TempDir, room: bool) -> Self {
        let store = Store::open(dir.path()).unwrap();
        let now = Timestamp::now();
        let admin = Boundary::Installation;
        let budget = json!({"cpu_millis":4000,"memory_mib":4096});
        let network_id =
            change::<CreateNetwork>(&store, admin, now, json!({"name":"test","budget":budget})).id;
        change::<CreateEnvironment>(
            &store,
            admin,
            now,
            json!({"network_id":network_id,"name":"dev"}),
        );
        let credential = TokenId::generate();
        let node_id = change::<RegisterNode>(
            &store,
            admin,
            now,
            json!({
                "network_id":network_id,"name":"host","credential_id":credential,
                "capacity":budget,"ports":[{"first":24540,"last":24545}]
            }),
        )
        .id;
        let template = change::<CreateTemplate>(
            &store,
            admin,
            now,
            json!({"network_id":network_id,"name":"game"}),
        );
        change::<PublishTemplate>(
            &store,
            admin,
            now,
            json!({
                "network_id":network_id,"template_id":template.id,"manifest":{
                    "runtime_digest":store.blobs().put(b"runtime").unwrap(),
                    "configuration":store.blobs().put(b"config").unwrap(),
                    "distro":"dev","protocol":JAVA_PROTOCOL,"capacity":{"players":4,"matches":1},
                    "resources":{"steady":{"cpu_millis":200,"memory_mib":256},
                                 "startup":{"cpu_millis":300,"memory_mib":512}}
                }
            }),
        );
        let group_id = change::<CreateGroup>(
            &store,
            admin,
            now,
            json!({
                "network_id":network_id,"name":"game","environment":"dev","kind":"dev",
                "template_id":template.id,"revision":1,"dev_idle_seconds":3
            }),
        )
        .id;
        if room {
            change::<SetQueueSettings>(
                &store,
                admin,
                now,
                json!({
                    "network_id":network_id,"expected_revision":0,"policy":{"rooms":[{
                        "group":group_id,"host":"game.example","minimum":1,"capacity":2,
                        "shorten_at":2,"countdown_seconds":0,"short_seconds":0,
                        "matchmaking":{"revision":1,"teams":1,"team_size":2,
                                       "prepare_seconds":10,"round_seconds":120}
                    }]}
                }),
            );
        }
        Self {
            store,
            group: GroupRef {
                network_id,
                group_id,
            },
            node: Poll {
                network_id,
                node_id,
                after: 0,
                world_recovery: true,
            },
            agent: Boundary::Node(network_id, credential),
            now,
        }
    }

    fn poll(&self) -> Assignments {
        self.store
            .read(|tx| Ok(self.node.query(tx, self.agent)?))
            .unwrap()
    }

    fn current(&self) -> Group {
        self.store
            .read(|tx| Ok(self.group.query(tx, Boundary::Installation)?))
            .unwrap()
    }

    fn report(&self, intent: Intent, phases: &[&str]) {
        let work = self.poll();
        assert_eq!(work.assignments.len(), 1);
        let a = &work.assignments[0].assignment;
        assert_eq!(a.intent, intent);
        for phase in phases {
            change::<Report>(
                &self.store,
                self.agent,
                self.now,
                json!({
                    "network_id":self.node.network_id,"node_id":self.node.node_id,
                    "instance_id":a.id,"generation":a.generation,"phase":phase,"reason":"node_acknowledged"
                }),
            );
        }
    }

    fn ready(&self) {
        self.report(Intent::Run, &["preparing", "starting", "ready"]);
        self.beat();
    }

    fn beat(&self) {
        let work = self.poll();
        let a = &work.assignments[0].assignment;
        let mut runtime = RuntimeReport {
            phase: RuntimePhase::Ready,
            capabilities: ["java".into(), "velocity".into(), ARENA_CAPABILITY.into()].into(),
            arena: Some(ArenaReport {
                capacity: 1,
                ..Default::default()
            }),
            connection_limit: 4,
            participant_limit: 4,
            connections: Some(0),
            participants: Some(0),
            ..Default::default()
        };
        runtime.metrics.tick_count = 2;
        change::<Heartbeat>(
            &self.store,
            self.agent,
            self.now,
            json!({
                "network_id":self.node.network_id,"node_id":self.node.node_id,
                "generation":work.generation,"architecture":"test","labels":[],
                "logical_cpus":4,"total_memory_bytes":4_294_967_296_u64,
                "available_memory_bytes":3_221_225_472_u64,"cpu_millis":200,"cached_digests":[],
                "instances":[{"instance_id":a.id,"generation":a.generation,"live":true,
                    "ready":true,"cpu_millis":100,"rss_bytes":512,"attempts":1,
                    "limits_enforced":false,"runtime":runtime}]
            }),
        );
    }

    fn tick(&mut self, seconds: u64) {
        self.now = self.now.checked_add(Duration::from_secs(seconds)).unwrap();
        let errors = scaling::run_once(&self.store, self.now).unwrap();
        assert!(errors.is_empty(), "{errors:?}");
    }

    fn stop(&self) {
        self.report(Intent::Drain, &["draining", "stopped"]);
        assert!(self.poll().assignments.is_empty());
    }

    fn room(&self, minimum: u32, seconds: u32) {
        let network_id = self.group.network_id;
        let mut settings = self
            .store
            .read(|tx| Ok(GetQueueSettings { network_id }.query(tx, Boundary::Installation)?))
            .unwrap();
        let room = &mut settings.policy.rooms[0];
        room.minimum = minimum;
        room.countdown_seconds = seconds;
        room.short_seconds = seconds;
        change::<SetQueueSettings>(
            &self.store,
            Boundary::Installation,
            self.now,
            json!({
                "network_id":network_id, "expected_revision":settings.revision, "policy":settings.policy
            }),
        );
    }

    fn queue(&self) -> (Authority, Attachment) {
        let network = self.group.network_id;
        let reference = PlayerRef::generate();
        let epoch = SessionEpoch::generate();
        self.store
            .write(|tx| {
                atoll_social::session(
                    tx,
                    network,
                    reference,
                    SessionEvent::Connected {
                        epoch,
                        server: InstanceId::generate(),
                    },
                    Timestamp::now(),
                )?;
                Ok(())
            })
            .unwrap();
        let seats = Authority::managed(self.store.clone(), network);
        let player = PlayerId(uuid::Uuid::from_u128(reference.into_ulid().into()));
        let key = seats
            .enqueue(
                Member {
                    player,
                    epoch,
                    reference: Some(reference),
                },
                "game.example",
                &[],
            )
            .unwrap();
        seats.queue_position(key, true).unwrap();
        (seats, key)
    }
}

#[test]
fn a_managed_dev_room_wakes_again_after_each_idle_exit() {
    let dir = TempDir::new().unwrap();
    let mut dev = Dev::new(&dir, true);
    let asleep = Policy::ReadyBuffer { ready: 0, max: 1 };
    dev.ready();
    dev.tick(3);
    assert_eq!(dev.current().policy, asleep);
    dev.stop();
    dev.tick(1);
    assert!(dev.poll().assignments.is_empty());
    drop(dev.store);
    dev.store = Store::open(dir.path()).unwrap();
    dev.tick(1);
    assert_eq!(dev.current().policy, asleep);
    assert!(dev.poll().assignments.is_empty());

    let (seats, key) = dev.queue();
    dev.tick(0);
    assert_eq!(dev.poll().assignments[0].assignment.generation, 2);
    dev.ready();
    // A slow roster must not lose the server it just woke.
    dev.tick(3);
    assert_eq!(dev.poll().assignments[0].assignment.intent, Intent::Run);
    seats.leave_queue(key, false).unwrap();
    dev.tick(1);
    dev.stop();
    dev.tick(1);
    assert_eq!(dev.current().policy, asleep);
    assert!(dev.poll().assignments.is_empty());
    let (_seats, _key) = dev.queue();
    dev.tick(0);
    assert_eq!(dev.poll().assignments[0].assignment.generation, 3);
}

#[test]
fn an_expired_dev_session_without_a_room_stays_at_fixed_zero() {
    let dir = TempDir::new().unwrap();
    let mut dev = Dev::new(&dir, false);
    dev.ready();
    dev.tick(3);
    dev.stop();
    dev.tick(1);
    assert_eq!(dev.current().policy, Policy::Fixed { replicas: 0 });
    assert!(dev.poll().assignments.is_empty());
}

#[test]
fn a_staff_zero_keeps_a_managed_dev_room_closed() {
    let dir = TempDir::new().unwrap();
    let mut dev = Dev::new(&dir, true);
    dev.ready();
    // The policy changes now. Its automatic drain must not turn it back on.
    change::<scaling::SetScalingPolicy>(
        &dev.store,
        Boundary::Installation,
        dev.now,
        json!({
            "network_id":dev.group.network_id,"group_id":dev.group.group_id,
            "policy":{"fixed":{"replicas":0}}
        }),
    );
    dev.tick(3);
    dev.stop();
    let (seats, key) = dev.queue();
    let assert_waiting = || {
        let status = seats.queue_position(key, true).unwrap();
        assert_eq!(status.deferred, Some(Deferred::Capacity));
        assert_eq!(status.remaining, None);
    };
    assert_waiting();
    dev.tick(4);
    seats.refresh().unwrap();
    assert_waiting();
    assert_eq!(dev.current().policy, Policy::Fixed { replicas: 0 });
    assert!(dev.poll().assignments.is_empty());
}

#[test]
fn a_managed_room_waits_for_players_below_its_minimum() {
    let dir = TempDir::new().unwrap();
    let dev = Dev::new(&dir, true);
    dev.room(2, 0);
    let (seats, key) = dev.queue();
    let waiting = || {
        let status = seats.queue_position(key, true).unwrap();
        assert_eq!((status.deferred, status.remaining), (None, None));
    };
    waiting();
    let (_, second) = dev.queue();
    seats.refresh().unwrap();
    for ticket in [key, second] {
        let status = seats.queue_position(ticket, true).unwrap();
        assert_eq!(
            (status.deferred, status.remaining),
            (Some(Deferred::Capacity), None)
        );
    }
    seats.leave_queue(second, false).unwrap();
    waiting();
}

#[test]
fn a_managed_countdown_shows_everyone_the_same_time() {
    let dir = TempDir::new().unwrap();
    let dev = Dev::new(&dir, true);
    dev.room(1, 60);
    dev.ready();
    let (seats, first) = dev.queue();
    let solo = seats.queue_position(first, true).unwrap();
    assert_eq!(solo.deferred, None);
    assert!(matches!(solo.remaining, Some(1..=60)));
    let (_, second) = dev.queue();
    let pulse = seats
        .queue_positions(&[(first, true), (second, true)])
        .unwrap();
    let a = pulse.positions[0].as_ref().unwrap();
    let b = pulse.positions[1].as_ref().unwrap();
    assert_eq!((a.deferred, b.deferred), (None, None));
    assert!(matches!(a.remaining, Some(1..=60)));
    assert_eq!(a.remaining, b.remaining);
}

#[test]
fn a_dev_match_lease_does_not_count_as_a_fifth_player() {
    let dir = TempDir::new().unwrap();
    let dev = Dev::new(&dir, true);
    dev.room(2, 0);
    dev.ready();
    let (seats, _) = dev.queue();
    for _ in 1..4 {
        dev.queue();
    }
    seats.refresh().unwrap();
    assert_eq!(
        seats.inspect_queues().unwrap().matches[0].phase,
        MatchPhase::Preparing
    );
    let plan = scaling::ScalingPlan {
        network_id: dev.group.network_id,
        group_id: dev.group.group_id,
    };
    change::<scaling::SetScalingPolicy>(
        &dev.store,
        Boundary::Installation,
        dev.now,
        json!({
            "network_id":plan.network_id,"group_id":plan.group_id,
            "policy":{"ready_buffer":{"ready":0,"max":2}}
        }),
    );
    let status = dev
        .store
        .read(|tx| Ok(plan.query(tx, Boundary::Installation)?))
        .unwrap();
    let f = status.forecast;
    assert_eq!(f.unit, "players");
    assert_eq!((f.busy, f.occupied, f.reserved, f.queued), (1, 0, 0, 4));
    assert_eq!(status.plan.target, 1);
}

#[test]
fn only_the_selected_roster_sees_match_preparation() {
    let dir = TempDir::new().unwrap();
    let dev = Dev::new(&dir, true);
    dev.room(2, 0);
    dev.ready();
    let (seats, first) = dev.queue();
    let (_, second) = dev.queue();
    let (_, next) = dev.queue();
    seats.refresh().unwrap();
    assert_eq!(
        seats.inspect_queues().unwrap().matches[0].phase,
        MatchPhase::Preparing
    );
    for ticket in [first, second] {
        let status = seats.queue_position(ticket, true).unwrap();
        assert_eq!((status.deferred, status.remaining), (None, Some(0)));
    }
    let waiting = seats.queue_position(next, true).unwrap();
    assert_eq!(
        (waiting.deferred, waiting.remaining),
        (Some(Deferred::Capacity), None)
    );
}

#[test]
fn the_manual_dev_target_stays_lowered_until_it_expires() {
    let dir = TempDir::new().unwrap();
    let mut dev = Dev::new(&dir, true);
    dev.ready();
    let expires = dev.now.checked_add(Duration::from_secs(8)).unwrap();
    change::<ScaleGroup>(
        &dev.store,
        Boundary::Installation,
        dev.now,
        json!({
            "network_id":dev.group.network_id,"group_id":dev.group.group_id,"replicas":1,"expires_at":expires
        }),
    );
    dev.tick(3);
    dev.stop();
    assert_eq!(dev.current().manual.unwrap().replicas, 0);
    let (_seats, _key) = dev.queue();
    dev.tick(4);
    assert!(dev.poll().assignments.is_empty());
    dev.tick(1);
    assert!(dev.current().manual.is_none());
    assert_eq!(dev.poll().assignments[0].assignment.generation, 2);
}
