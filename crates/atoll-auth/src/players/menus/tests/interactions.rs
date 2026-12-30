use atoll_control::settlement::interaction::Interaction;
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
    fn handle(&self, interaction: &Interaction) -> Result<Vec<String>, ApiError> {
        self.store.write(|tx| Ok(interaction.recheck(tx)?))?;
        self.calls.lock().unwrap().push(interaction.clone());
        Ok(Vec::new())
    }
}

impl Host {
    async fn publish_clicks(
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

    fn send_clicks(&self, node: &Principal, clicks: Vec<MenuClick>) -> Vec<LiveValues> {
        self.auth
            .live(
                node,
                &LiveExchange {
                    network_id: self.network,
                    node_id: self.node,
                    sent_at: Timestamp::now(),
                    clicks,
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
        menu: source,
        page: 0,
        slot,
        at: Timestamp::now(),
    };
    let join = click(1, menu.id, 2);
    let leave = click(2, figure.id, DIRECT_CLICK);
    let mut unpinned = click(3, menu.id, 2);
    unpinned.release = None;
    host.send_clicks(&node, vec![join.clone(), join.clone(), leave, unpinned]);
    let receiver = Arc::new(Receiver {
        store: host.store.clone(),
        calls: Mutex::default(),
    });
    let mut changed = host.auth.clicks.changed.subscribe();
    let finished = async {
        while !matches!(host.state((server, generation, 2)), State::Ended(_)) {
            changed.changed().await.unwrap();
        }
    };
    tokio::select! {
        () = run_clicks_with_parts(&host.registry, host.auth.clone(), receiver.clone()) => unreachable!(),
        () = finished => {}
        () = tokio::time::sleep(Duration::from_secs(30)) => panic!("No interaction answer"),
    }
    let answers = host.send_clicks(&node, vec![join]);
    assert_eq!(
        answers[0]
            .answers
            .iter()
            .map(|a| a.outcome)
            .collect::<Vec<_>>(),
        [Done, Done, ClickOutcome::Failed]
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
