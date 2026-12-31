//! Exercise the real writer (node.live) and both listeners' move readers.
use super::*;
use atoll_auth::{Authenticator, Scope, players::menus::MenuMove};
use atoll_control::{self as control, Boundary, Change};
use atoll_kraken::{
    DraftEdit, Kraken,
    builtin::{BindingCatalog, INTERACTION_VERSION, ITEM, MENU, NETWORK_SETTINGS},
};
use atoll_ops::{Call, PrincipalKind};
use atoll_store::Storage;
use atoll_types::{AccountId, ContentId, ReleaseId, social::MoveOutcome};
use serde_json::{Value, json};

fn apply<C: Change>(store: &Store, input: Value) -> anyhow::Result<C::Output> {
    let command: C = serde_json::from_value(input)?;
    Ok(store.write(|tx| {
        let prepared = command.preview(tx, store, Boundary::Installation, Timestamp::now())?;
        Ok(prepared.commit(tx)?)
    })?)
}

fn publish(
    store: &Store,
    network: NetworkId,
    target: GroupId,
) -> anyhow::Result<(ReleaseId, ContentId)> {
    let cms = Kraken::new(store.clone(), network).with_binding_permissions(["cms.write"]);
    cms.register_builtins(&BindingCatalog::default())?;
    let settings = cms.create(
        "hub:network".parse()?,
        NETWORK_SETTINGS,
        1,
        json!({"routes":{"go":target}}),
    )?;
    let item = cms.create(
        "hub:gem".parse()?,
        ITEM,
        1,
        json!({"display_name":[{"text":"Gem"}],"material":"minecraft:emerald"}),
    )?;
    let text = json!({"translations":{},"packaged":"Go"});
    let menu = cms.create(
        "hub:menu".parse()?,
        MENU,
        INTERACTION_VERSION,
        json!({"locales":{"network_default":"en","required":[]},
            "pages":[{"title":text,"rows":1,"slots":[
                {"index":0,"item":item.id,"label":text,"action":{
                    "kind":"transfer","network":settings.id,"route":"go"}}]}]}),
    )?;
    let author = AccountId::generate();
    let draft = cms.create_draft("dev", "Menu", author)?;
    let pins = [&settings, &item, &menu].map(|row| DraftEdit::Pin(row.reference()));
    let draft = cms.save_draft(draft.id, draft.edit_version, &pins)?;
    let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
    let release = cms.publish(draft.id, candidate.digest, author)?;
    Ok((release.release, menu.id))
}

async fn moves(host: &Host, edge: InstanceId) -> Vec<MenuMove> {
    let response = host
        .respond(
            Principal::new("fixture", [READ]),
            edge,
            Request::Moves { wait: false },
            None,
        )
        .unwrap();
    let body = axum::body::to_bytes(response.into_body(), 65536)
        .await
        .unwrap();
    serde_json::from_slice(&body).unwrap()
}

#[tokio::test]
async fn only_the_owning_listener_receives_the_api_menu_click() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let auth = Authenticator::new(store.clone());
    let network = apply::<control::CreateNetwork>(
        &store,
        json!({
            "name":"loopback","budget":{"cpu_millis":2000,"memory_mib":2048}
        }),
    )?
    .id;
    apply::<control::CreateEnvironment>(&store, json!({"network_id":network,"name":"dev"}))?;
    let (credential, token) = auth.bind_local_node(network, &rand::random())?;
    let node = apply::<control::RegisterNode>(
        &store,
        json!({
            "network_id":network,"name":"local","credential_id":credential,
            "capacity":{"cpu_millis":1000,"memory_mib":1024},
            "ports":[{"first":24540,"last":24541}]
        }),
    )?
    .id;
    let target = control::CreateGroup::id_for(network, "other");
    let (release, menu) = publish(&store, network, target)?;
    let template = apply::<control::CreateTemplate>(
        &store,
        json!({
            "network_id":network,"name":"hub"
        }),
    )?
    .id;
    apply::<control::PublishTemplate>(
        &store,
        json!({
            "network_id":network,"template_id":template,"manifest":{
                "runtime_digest":store.blobs().put(b"runtime")?,
                "configuration":store.blobs().put(b"config")?,
                "protocol":control::JAVA_PROTOCOL,"distro":"lobby","content_release":release,
                "capacity":{"players":20},
                "resources":{"steady":{"cpu_millis":200,"memory_mib":256},
                             "startup":{"cpu_millis":300,"memory_mib":512}}
            }
        }),
    )?;
    for (name, replicas) in [("lobby", 1), ("other", 0)] {
        apply::<control::CreateGroup>(
            &store,
            json!({
                "network_id":network,"name":name,"kind":"lobby","environment":"dev",
                "template_id":template,"revision":1,"policy":{"fixed":{"replicas":replicas}}
            }),
        )?;
    }
    let scope = Boundary::Node(network, credential);
    let server = store.read(|tx| {
        Ok(control::live_instances(tx, scope, network, node)?
            .0
            .remove(0))
    })?;
    let backend = Backend {
        instance: Some(server.id),
        group: Some(server.group_id),
        ..Backend::ready(
            "test",
            server.generation,
            (Ipv4Addr::LOCALHOST, 24540).into(),
            2,
        )
    };
    let edges = [InstanceId::generate(), InstanceId::generate()];
    let bindings = edges
        .into_iter()
        .map(|edge| (TokenId::generate(), edge))
        .collect();
    let (_, cluster) = cluster_authority(
        auth.clone(),
        store,
        network,
        bindings,
        Authority::standalone(),
        Arc::new(StaticDirectory::new(vec![backend.clone()])?),
    )?;
    let host = &cluster.0;
    let player = PlayerId(Uuid::from_u128(42));
    let (_, original, current) = occupy(host, &backend, edges[0], player);
    let principal =
        auth.authenticate(&token, PrincipalKind::Node, Some(Scope::Network(network)))?;
    let now = Timestamp::now();
    let click = control::MenuClick {
        arrival: Some(original.epoch),
        instance_id: server.id,
        generation: server.generation,
        release: Some(release),
        sequence: 1,
        player,
        menu: Some(menu),
        list: None,
        page: 0,
        slot: 0,
        at: now,
    };
    let call = Call {
        input: json!({"network_id":network,"node_id":node,"sent_at":now,"clicks":[click]}),
        ..Call::default()
    };
    let registry = atoll_auth::registry()?;
    let ctx = auth.context(principal);
    registry.dispatch(&ctx.fresh(), "node.live", call).await?;
    assert!(moves(host, edges[1]).await.is_empty());
    let issued = moves(host, edges[0]).await;
    assert_eq!(issued.len(), 1);
    assert_eq!(issued[0].player, player);
    assert_eq!(issued[0].epoch, current.epoch);
    assert_eq!(issued[0].group, target);
    assert!(moves(host, edges[0]).await.is_empty());

    let report = |edge, outcome| {
        let response = host
            .respond(
                Principal::new("fixture", [READ]),
                edge,
                Request::Moved {
                    done: issued[0].clone(),
                    outcome,
                },
                None,
            )
            .unwrap();
        assert!(response.status().is_success());
    };
    let answers = async || -> anyhow::Result<Vec<control::ClickAnswer>> {
        let poll = Call {
            input: json!({"network_id":network,"node_id":node,"sent_at":Timestamp::now()}),
            ..Call::default()
        };
        let reply = registry.dispatch(&ctx.fresh(), "node.live", poll).await?;
        let mut values: Vec<control::LiveValues> = serde_json::from_value(reply)?;
        assert_eq!(values.len(), 1);
        Ok(values.remove(0).answers)
    };
    // Even the exact handoff cannot be completed by a different listener.
    report(edges[1], MoveOutcome::Unavailable);
    assert!(answers().await?.is_empty());
    assert!(moves(host, edges[1]).await.is_empty());
    report(edges[0], MoveOutcome::Arrived);
    assert_eq!(
        answers().await?,
        [control::ClickAnswer {
            sequence: 1,
            outcome: control::ClickOutcome::Done,
        }]
    );
    Ok(())
}
