use atoll_control::{
    ListView,
    settlement::interaction::{Interaction, Reading},
};
use atoll_kraken::{
    DraftEdit, Schema,
    builtin::{BindingCatalog, HOLOGRAM_VERSION, INTERACTION_VERSION, ITEM},
};

use super::*;

struct Receiver {
    store: Store,
    calls: Mutex<Vec<Interaction>>,
}

impl Interactions for Receiver {
    fn read(&self, _: &Reading) -> Result<ListView, ApiError> {
        panic!("nobody opened a list")
    }

    fn handle(&self, interaction: &Interaction) -> Result<Vec<String>, ApiError> {
        self.store.write(|tx| Ok(interaction.recheck(tx)?))?;
        let mut calls = self.calls.lock().unwrap();
        if calls.len() == 2 {
            return Err(ApiError::new(ErrorCode::RateLimited, "Too many players"));
        }
        calls.push(interaction.clone());
        Ok(Vec::new())
    }
}

impl Host {
    pub(super) async fn publish_clicks(
        &mut self,
        cms: &Kraken,
        entries: &[&atoll_kraken::ContentRevision],
    ) -> (InstanceId, u64, Principal) {
        let author = self.owner.principal.id.parse().unwrap();
        let draft = cms.create_draft("dev", "Actions", author).unwrap();
        let pins: Vec<_> = entries
            .iter()
            .map(|row| DraftEdit::Pin(row.reference()))
            .collect();
        let draft = cms.save_draft(draft.id, draft.edit_version, &pins).unwrap();
        let candidate = cms.submit_draft(draft.id, draft.edit_version).unwrap();
        let release = cms.publish(draft.id, candidate.digest, author).unwrap();
        self.release = Some(release.release);

        let group = self.group_of("live", "hub", "lobby").await;
        self.change(
            "group.scale",
            json!({
                "network_id":self.network,"group_id":group,"replicas":1
            }),
        )
        .await
        .unwrap();
        let principal = self
            .auth
            .authenticate(
                &self.token,
                PrincipalKind::Node,
                Some(Scope::Network(self.network)),
            )
            .unwrap();
        let scope = Boundary::Node(self.network, principal.credential().unwrap());
        let (servers, _) = self
            .store
            .read(|tx| {
                Ok(atoll_control::live_instances(
                    tx,
                    scope,
                    self.network,
                    self.node,
                )?)
            })
            .unwrap();
        (servers[0].id, servers[0].generation, principal)
    }

    pub(super) fn send_clicks(&self, node: &Principal, clicks: Vec<MenuClick>) -> Vec<LiveValues> {
        self.auth
            .live(
                node,
                &LiveExchange {
                    network_id: self.network,
                    node_id: self.node,
                    sent_at: Timestamp::now(),
                    clicks,
                    commands: true,
                },
            )
            .unwrap()
    }
}

#[tokio::test]
async fn a_slot_and_a_figure_use_their_release_and_recheck_the_original_visit() {
    let mut host = Host::new().await;
    let cms = Kraken::new(host.store.clone(), host.network).with_binding_permissions(["cms.write"]);
    cms.register_builtins(&BindingCatalog::default()).unwrap();
    cms.register_schema(Schema::new("events.session", 1, json!({"type":"object"})))
        .unwrap();
    let entry = cms
        .create(
            "hub:session".parse().unwrap(),
            "events.session",
            1,
            json!({}),
        )
        .unwrap();
    let item = cms
        .create(
            "hub:ticket".parse().unwrap(),
            ITEM,
            1,
            json!({
                "display_name":[{"text":"Ticket"}],"material":"minecraft:paper"
            }),
        )
        .unwrap();
    let text = json!({"translations":{},"packaged":"Join"});
    let locales = json!({"network_default":"en","required":[]});
    let binding = |action| json!({"kind":"interact", "family":"events.session","entry":entry.id,"action":action});
    let menu = cms
        .create(
            "hub:menu".parse().unwrap(),
            MENU,
            INTERACTION_VERSION,
            json!({
                "locales":locales,"pages":[{"title":text,"rows":1,"slots":[
                    {"index":2,"item":item.id,"label":text,"action":binding("join")}
                ]}]
            }),
        )
        .unwrap();
    let figure = cms
        .create(
            "hub:figure".parse().unwrap(),
            HOLOGRAM,
            HOLOGRAM_VERSION,
            json!({
                "locales":locales,"lines":[text],"on_click":binding("leave"),
                "placements":[{"place":{"kind":"map","map":"hub"},"position":[0,64,0]}]
            }),
        )
        .unwrap();
    let (server, generation, node) = host
        .publish_clicks(&cms, &[&menu, &figure, &entry, &item])
        .await;
    // A newer save does not alter the click target.
    cms.update(entry.id, 1, 1, json!({"changed":true})).unwrap();
    let (player, session) = host.login(1, server);
    let click = |sequence, source, slot| MenuClick {
        arrival: session.transferred_from(),
        release: host.release,
        instance_id: server,
        generation,
        sequence,
        player,
        menu: Some(source),
        list: None,
        page: 0,
        slot,
        at: Timestamp::now(),
    };
    let join = click(1, menu.id, 2);
    let leave = click(2, figure.id, DIRECT_CLICK);
    let mut unpinned = click(3, menu.id, 2);
    unpinned.release = None;
    let crowded = click(4, menu.id, 2);
    host.send_clicks(
        &node,
        vec![join.clone(), join.clone(), leave, unpinned, crowded],
    );
    let receiver = Arc::new(Receiver {
        store: host.store.clone(),
        calls: Mutex::default(),
    });
    let mut changed = host.auth.clicks.changed.subscribe();
    let finished = async {
        while !matches!(host.state((server, generation, 4)), State::Ended(_)) {
            changed.changed().await.unwrap();
        }
    };
    tokio::select! {
        () = run_clicks_with_parts(&host.registry, host.auth.clone(), receiver.clone()) => unreachable!(),
        () = finished => {}
        () = tokio::time::sleep(Duration::from_secs(30)) => panic!("No interaction answer"),
    }
    let answers = host.send_clicks(&node, vec![join]);
    assert!(
        host.auth
            .clicks
            .lock()
            .values()
            .all(|row| row.task.is_none())
    );
    assert_eq!(
        answers[0]
            .answers
            .iter()
            .map(|a| a.outcome)
            .collect::<Vec<_>>(),
        [Done, Done, ClickOutcome::Failed, ClickOutcome::Busy]
    );
    let calls = receiver.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(
        calls[0].event.body,
        json!({"action":"join","entry":entry.id})
    );
    assert_eq!(
        calls[1].event.body,
        json!({"action":"leave","entry":entry.id})
    );
    assert_eq!(calls[0].pins.root, entry.reference());
    assert_eq!(calls[0].recipient, player);
    assert_eq!(calls[0].player, calls[1].player);
    assert_ne!(calls[0].event.id, calls[1].event.id);
    // Even another visit to the same process invalidates the first proof.
    host.login(1, server);
    assert!(host.store.write(|tx| Ok(calls[0].recheck(tx)?)).is_err());
}

/// A part that answers only when the click on another one was answered.
#[derive(Default)]
struct Slow {
    other: Mutex<bool>,
    changed: std::sync::Condvar,
}

impl Interactions for Slow {
    fn read(&self, _: &Reading) -> Result<ListView, ApiError> {
        panic!("nobody opened a list")
    }

    fn handle(&self, interaction: &Interaction) -> Result<Vec<String>, ApiError> {
        let mut other = self.other.lock().unwrap();
        if interaction.pins.family == "garden.plot" {
            *other = true;
            self.changed.notify_all();
            return Ok(Vec::new());
        }
        let patience = Duration::from_secs(10);
        let wait = self
            .changed
            .wait_timeout_while(other, patience, |other| !*other);
        if wait.unwrap().1.timed_out() {
            return Err(ApiError::new(ErrorCode::Unavailable, "No place was left"));
        }
        Ok(Vec::new())
    }
}

#[tokio::test]
async fn a_crowd_at_a_slow_part_leaves_places_to_the_clicks_on_another_one() {
    let mut host = Host::new().await;
    let cms = Kraken::new(host.store.clone(), host.network).with_binding_permissions(["cms.write"]);
    cms.register_builtins(&BindingCatalog::default()).unwrap();
    let mut entries = Vec::new();
    for family in ["events.session", "garden.plot"] {
        cms.register_schema(Schema::new(family, 1, json!({"type":"object"})))
            .unwrap();
        let key = format!("hub:{}", family.replace('.', "_"));
        entries.push(
            cms.create(key.parse().unwrap(), family, 1, json!({}))
                .unwrap(),
        );
    }
    let icon = json!({"display_name":[{"text":"Ticket"}],"material":"minecraft:paper"});
    let icon = cms
        .create("hub:ticket".parse().unwrap(), ITEM, 1, icon)
        .unwrap();
    let text = json!({"translations":{},"packaged":"Join"});
    let slots: Vec<_> = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            json!({"index":index,"item":icon.id,"label":text,"action":{
                "kind":"interact","family":entry.schema,"entry":entry.id,"action":"join"
            }})
        })
        .collect();
    let menu = json!({
        "locales":{"network_default":"en","required":[]},
        "pages":[{"title":text,"rows":1,"slots":slots}]
    });
    let menu = cms
        .create("hub:menu".parse().unwrap(), MENU, INTERACTION_VERSION, menu)
        .unwrap();
    let (server, generation, node) = host
        .publish_clicks(&cms, &[&menu, &entries[0], &entries[1], &icon])
        .await;
    // Ten players want something from the slow part before anybody else.
    let clicks: Vec<_> = (1..=11_u64)
        .map(|sequence| {
            let (player, session) = host.login(sequence.into(), server);
            MenuClick {
                arrival: session.transferred_from(),
                release: host.release,
                instance_id: server,
                generation,
                sequence,
                player,
                menu: Some(menu.id),
                list: None,
                page: 0,
                slot: u8::from(sequence == 11),
                at: Timestamp::now(),
            }
        })
        .collect();
    host.send_clicks(&node, clicks);
    let state = |sequence| host.state((server, generation, sequence));
    let mut changed = host.auth.clicks.changed.subscribe();
    let finished = async {
        while !(1..=11).all(|sequence| matches!(state(sequence), State::Ended(_))) {
            changed.changed().await.unwrap();
        }
    };
    let part = Arc::new(Slow::default());
    tokio::select! {
        () = run_clicks_with_parts(&host.registry, host.auth.clone(), part) => unreachable!(),
        () = finished => {}
        () = tokio::time::sleep(Duration::from_secs(40)) => panic!("No interaction answer"),
    }
    for sequence in 1..=11 {
        assert_eq!(state(sequence), State::Ended(Done), "{sequence}");
    }
}

#[test]
fn every_part_and_every_kind_of_work_has_its_own_share_of_the_places() {
    let network = NetworkId::generate();
    let mut places = Places::default();
    let mut fill = |lane: fn(NetworkId, String) -> Lane, parts: &[&str]| -> Vec<usize> {
        let taken = parts.iter().map(|part| {
            let lane = lane(network, (*part).to_owned());
            let mut taken = 0;
            while places.free(&lane) {
                places.take(lane.clone());
                taken += 1;
            }
            taken
        });
        taken.collect()
    };
    let parts = ["demo.slow", "demo.other", "demo.last", "demo.late"];
    assert_eq!(fill(Lane::Click, &parts), [3, 3, 2, 0]);
    assert_eq!(fill(Lane::Read, &parts), [2, 2, 0, 0]);
    let own = Lane::Own(network);
    assert!(places.free(&own));
    places.take(own.clone());
    assert!(!places.free(&own));
    assert!(places.free(&Lane::Own(NetworkId::generate())));
    places.leave(&Lane::Click(network, "demo.slow".into()));
    assert!(places.free(&Lane::Click(network, "demo.late".into())));
}

#[tokio::test]
async fn a_menu_reward_uses_the_released_amount_once_and_needs_live_approval() {
    use crate::accounts::ACCOUNTS;
    use atoll_control::settlement::{
        ledger::{Account, Owner, balance},
        receipts,
    };
    use atoll_kraken::builtin::REWARD;

    let mut host = Host::new().await;
    let cms = Kraken::new(host.store.clone(), host.network)
        .with_binding_permissions(["cms.write", "rewards.settle"]);
    cms.register_builtins(&BindingCatalog::default()).unwrap();
    let currency = |amount| json!({"kind":"currency","currency":"hub:tokens","amount":amount});
    let reward = cms
        .create(
            "hub:welcome".parse().unwrap(),
            REWARD,
            1,
            json!({"grants":[currency(10)]}),
        )
        .unwrap();
    let mixed = cms
        .create(
            "hub:mixed".parse().unwrap(),
            REWARD,
            1,
            json!({"grants":[currency(20), {"kind":"cosmetic","cosmetic":"hub:hat"}]}),
        )
        .unwrap();
    let icon = cms
        .create(
            "hub:coin".parse().unwrap(),
            ITEM,
            1,
            json!({"display_name":[{"text":"Coin"}],"material":"minecraft:gold_nugget"}),
        )
        .unwrap();
    let text = json!({"translations":{},"packaged":"Claim"});
    let button = |index, reward| {
        json!({
            "index":index,"item":icon.id,"label":text,
            "action":{"kind":"give_reward","reward":reward}
        })
    };
    let menu = cms
        .create(
            "hub:menu".parse().unwrap(),
            MENU,
            INTERACTION_VERSION,
            json!({
                "locales":{"network_default":"en","required":[]},
                "pages":[{"title":text,"rows":1,"slots":[
                    button(0,reward.id),button(1,reward.id),button(2,mixed.id)
                ]}]
            }),
        )
        .unwrap();
    let (server, generation, node) = host
        .publish_clicks(&cms, &[&menu, &icon, &reward, &mixed])
        .await;
    cms.update(reward.id, 1, 1, json!({"grants":[currency(100)]}))
        .unwrap();
    let click = |sequence, slot, session: &PlayerSession| MenuClick {
        arrival: session.transferred_from(),
        release: host.release,
        instance_id: server,
        generation,
        sequence,
        player: session.subject().player,
        menu: Some(menu.id),
        list: None,
        page: 0,
        slot,
        at: Timestamp::now(),
    };
    let wallet = |session: &PlayerSession| {
        let subject = session.subject();
        host.store
            .read(|tx| {
                let reference = tx.get(PROFILES, &subject)?.unwrap().value.reference;
                let account = Account {
                    owner: Owner::Player(reference.to_string()),
                    currency: "hub:tokens".into(),
                };
                let amount = balance(tx, host.network, &account)?.amount;
                Ok((amount, receipts::discover(tx, host.network, reference)?))
            })
            .unwrap()
    };
    let key = |sequence| (server, generation, sequence);
    let (_, first) = host.login(1, server);
    let claim = click(1, 0, &first);
    host.send_clicks(&node, vec![claim.clone()]);
    assert_eq!(host.run(key(1)).await, Done);
    assert_eq!(wallet(&first), (10, true));

    // Lose the answer in memory. The durable answer is still returned and
    // neither the audit event nor the balance is written a second time.
    let tail = || host.store.read(|tx| tx.outbox_tail()).unwrap();
    let before = tail();
    host.auth.clicks.lock().remove(&key(1));
    host.send_clicks(&node, vec![claim]);
    assert_eq!(host.run(key(1)).await, Done);
    assert_eq!(tail(), before);
    host.send_clicks(&node, vec![click(2, 1, &first), click(3, 2, &first)]);
    assert_eq!(host.run(key(3)).await, NotApproved);
    assert!(matches!(
        host.state(key(2)),
        State::Ended(ClickOutcome::Failed)
    ));
    assert_eq!(wallet(&first), (10, true));

    // A different player can claim the same reward. Removing the publisher's
    // role after the click arrived must still stop the pending settlement.
    let (_, second) = host.login(2, server);
    host.send_clicks(&node, vec![click(4, 0, &second)]);
    let publisher = host.owner.principal.id.parse().unwrap();
    let assignments = host
        .store
        .write(|tx| {
            let mut row = tx.get(ACCOUNTS, &publisher)?.unwrap();
            let assignments = std::mem::take(&mut row.value.assignments);
            tx.put(ACCOUNTS, &publisher, &row.value, Some(row.version))?;
            Ok(assignments)
        })
        .unwrap();
    assert_eq!(host.run(key(4)).await, NotApproved);
    assert_eq!(wallet(&second), (0, false));
    host.store
        .write(|tx| {
            let mut row = tx.get(ACCOUNTS, &publisher)?.unwrap();
            row.value.assignments = assignments;
            tx.put(ACCOUNTS, &publisher, &row.value, Some(row.version))?;
            Ok(())
        })
        .unwrap();
    host.send_clicks(&node, vec![click(5, 0, &second)]);
    assert_eq!(host.run(key(5)).await, Done);
    assert_eq!(wallet(&second), (10, true));
}
