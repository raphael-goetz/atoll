//! Full-router checks for servers. Shared fixtures live in the parent module.
use super::*;
use crate::{instances::GroupInfo, machines::tests::press};

fn mount(client: Client, path: &str) -> VirtualDom {
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(path));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(client);
    dom.rebuild_in_place();
    dom
}

async fn groups(client: &Client, network: NetworkId) -> Vec<GroupInfo> {
    control::list(client, "group.list", json!({"network_id":network}))
        .await
        .unwrap()
}

#[tokio::test]
async fn the_directory_and_server_tabs_keep_the_network_and_the_viewers_rights() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (owner, service, base, _) = serve_raw(&store, Limits::default()).await;
    let network = sample_network(&owner, &store).await;
    let viewer = member(&owner, &store, &base, network, "viewer").await;
    let group = groups(&owner, network).await[0].id;
    let path = format!("/groups/{group}?network={network}");
    let mut dom = mount(viewer, &format!("/groups?network={network}"));
    let html = settle(&mut dom, "the server list", |s| {
        s.contains("harbor") && s.contains(&path)
    })
    .await;
    assert!(!html.contains("Add servers"));
    drop(dom);
    let mut directory = mount(owner.clone(), &format!("/groups?network={network}"));
    let joined = settle(
        &mut directory,
        "machines, servers and the waiting list",
        |s| s.contains("machine=") && s.contains("Nobody is waiting.") && s.contains(&path),
    )
    .await;
    assert!(joined.contains("Rules for waiting"));
    assert!(!joined.contains("Technical details"));
    drop(directory);
    open(
        &owner,
        &path,
        &[
            "harbor",
            "Atoll keeps",
            "Overview",
            "Console",
            "Files",
            "What happened",
        ],
    )
    .await;
    let mut edit = mount(owner.clone(), &path);
    let overview = settle(&mut edit, "the current policy", |s| {
        s.contains("server-rules")
    })
    .await;
    assert!(!overview.contains("server-usual") && !overview.contains("tab=settings"));
    interact(&mut edit, "server-rules", None);
    let form = settle(&mut edit, "the scaling panel", |s| {
        s.contains("server-save")
    })
    .await;
    let disabled = |s: &str| {
        s.split('<').any(|tag| {
            tag.contains("id=\"server-save\"")
                && tag
                    .split('>')
                    .next()
                    .is_some_and(|attrs| attrs.contains("disabled"))
        })
    };
    assert!(disabled(&form));
    interact(&mut edit, "server-usual", Some("0"));
    settle(&mut edit, "a changed policy", |s| {
        s.contains("server-save") && !disabled(s)
    })
    .await;
    interact(&mut edit, "server-usual", Some("1"));
    assert!(disabled(&dioxus::ssr::render(&edit)));
    drop(edit);
    open(
        &owner,
        &format!("{path}&tab=settings"),
        &[
            "20 seats per copy",
            "How many run?",
            "Let Atoll decide",
            "Save",
        ],
    )
    .await;
    open(
        &owner,
        &format!("{path}&tab=history"),
        &[
            "What happened",
            "got a place on a machine.",
            "was requested.",
        ],
    )
    .await;
    let copies = control::list::<instances::Replica>(
        &owner,
        "instance.list",
        json!({"network_id":network,"group_id":group}),
    )
    .await
    .unwrap();
    let copy = copies[0].base.id;
    let scoped =
        Route::instance(Some(network), group, copy, Some("history"), None, None).to_string();
    open(
        &owner,
        &scoped,
        &[
            "harbor",
            "got a place on a machine.",
            "Console",
            "Files",
            "What happened",
        ],
    )
    .await;
    service.abort();
}

#[tokio::test]
async fn add_servers_requires_three_distinct_confirmations_and_opens_the_created_server() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (owner, service) = serve(&store, Limits::default()).await;
    let capacity = json!({"cpu_millis":1000,"memory_mib":1024});
    let created = change(
        &owner,
        "network.create",
        json!({"name":"lagoon","budget":capacity}),
    )
    .await;
    let network: NetworkId = serde_json::from_value(created["id"].clone()).unwrap();
    change(
        &owner,
        "environment.create",
        json!({"network_id":network,"name":"preview"}),
    )
    .await;
    change(
        &owner,
        "node.register",
        json!({"network_id":network,"name":"local","credential_id":TokenId::generate(),
        "capacity":capacity,"ports":[{"first":27000,"last":27001}]}),
    )
    .await;
    let starter = change(
        &owner,
        "template.create",
        json!({"network_id":network,"name":"lobby"}),
    )
    .await;
    let resources = json!({"cpu_millis":500,"memory_mib":512});
    change(&owner,"template.publish",json!({"network_id":network,"template_id":starter["id"],
        "manifest":{"runtime_digest":store.blobs().put(b"atoll:local-server:v1").unwrap(),
        "configuration":store.blobs().put(b"flat").unwrap(),"protocol":779,"distro":"lobby","capacity":{"players":20},
        "resources":{"steady":resources,"startup":resources}}})).await;
    let mut dom = mount(owner.clone(), &format!("/groups?network={network}"));
    settle(&mut dom, "the list", |s| {
        s.contains("Add a server to give players") && s.contains("add-servers")
    })
    .await;
    interact(&mut dom, "add-servers", None);
    press(&mut dom, "Name it");
    settle(&mut dom, "the name and available environments", |s| {
        s.contains("server-name")
            && !s.contains("Loading Server settings")
            && !s.contains("aria-busy=\"true\"")
    })
    .await;
    interact(&mut dom, "server-name", Some("Night road"));
    press(&mut dom, "Choose how many players");
    interact(&mut dom, "server-seats", Some("12"));
    press(&mut dom, "What will happen");
    for action in [
        "Reserve night-road",
        "Save settings for night-road",
        "Add night-road",
    ] {
        settle(&mut dom, action, |s| {
            s.contains(action) && !s.contains("Reconnect before confirming")
        })
        .await;
        assert!(groups(&owner, network).await.is_empty());
        press(&mut dom, action);
    }
    settle(&mut dom, "the newly created server", |s| {
        s.contains("night-road") && s.contains("Atoll keeps") && s.contains("server-rules")
    })
    .await;
    let saved = groups(&owner, network)
        .await
        .into_iter()
        .find(|g| g.name == "night-road")
        .unwrap();
    assert_eq!(saved.capacity.players, 12);
    assert_eq!(saved.kind.as_deref(), Some("lobby"));
    service.abort();
}
