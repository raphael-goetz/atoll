use super::*;
#[test]
fn shared_links_pass_studio_routes_to_the_shell() {
    use atoll_ui::{Button, DataTable, ReadState, ShellNavigation, TableRow};
    let mut dom = VirtualDom::new(|| {
        let mut path = use_signal(String::new);
        use_context_provider(|| ShellNavigation(EventHandler::new(move |url| path.set(url))));
        rsx! {
            Button { id: "overview-link", label: "Overview", href: "/overview", shell_link: true }
            DataTable { id: "explorer", title: "Content", primary: "Key", columns: vec![], shell_links: true,
                rows: ReadState::Ready(vec![TableRow { id: "entry".into(), label: "Greeting".into(),
                    href: "/entry".into(), cells: vec![], actions: vec![], selected: false }]), on_intent: |_| {} }
            output { "{path}" }
        }
    });
    let mount = dom.rebuild_to_vec();
    click(&mut dom, &mount, "overview-link");
    assert!(dioxus::ssr::render(&dom).contains("<output>/overview</output>"));
    click(&mut dom, &mount, "explorer-link-entry");
    assert!(dioxus::ssr::render(&dom).contains("<output>/entry</output>"));
}

#[tokio::test]
async fn request_limit_preserves_the_link_and_explains_the_wait() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (client, server) = serve(
        &store,
        Limits {
            requests_per_minute: 0,
            ..Limits::default()
        },
    )
    .await;
    open(
        &client,
        "/operations/player.lookup",
        &["Waiting for a request slot", "retry automatically"],
    )
    .await;
    server.abort();
}

#[tokio::test]
async fn the_header_offers_tern_only_to_sessions_that_may_use_it() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, base, _) = serve_raw(&store, Limits::default()).await;
    let id = sample_network(&owner, &store).await;
    let path = format!("/overview?network={id}");
    // The bootstrap owner holds assistant.use through its built-in role.
    open(
        &owner,
        &path,
        &["Network overview", "studio-assistant-open"],
    )
    .await;

    let password = OperationId::generate().to_string();
    let account = change(
        &owner,
        "account.create",
        json!({"handle":"viewer","display_name":"Viewer","password":password}),
    )
    .await;
    change(
        &owner,
        "role.assign",
        json!({"account_id":account,"scope":{"network":id},"role":"viewer"}),
    )
    .await;
    let token = Authenticator::new(store.clone())
        .login("viewer", &password, "fixture")
        .unwrap()
        .token;
    let viewer = Client::new(&base).unwrap().cookie(token);
    open(
        &viewer,
        &path,
        &["Network overview", "studio-notifications-trigger"],
    )
    .await;
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&path));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(viewer);
    dom.rebuild_in_place();
    timeout(Duration::from_secs(8), async {
        while !dioxus::ssr::render(&dom).contains("studio-notifications-trigger") {
            dom.wait_for_work().await;
            dom.render_immediate(&mut dioxus::dioxus_core::NoOpMutations);
        }
    })
    .await
    .unwrap();
    assert!(!dioxus::ssr::render(&dom).contains("studio-assistant-open"));
    server.abort();
}
