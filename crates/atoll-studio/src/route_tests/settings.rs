use super::*;

mod backups;
mod invite;
mod parts;
mod passwords;
mod recipes;

#[tokio::test]
async fn console_index_does_not_run_or_select_an_operation() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server) = serve(&store, Limits::default()).await;
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path("/operations"));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(owner.clone());
    dom.rebuild_in_place();
    let html = settle(&mut dom, "the operation search", |html| {
        html.contains("Find an operation") && html.contains("system.info")
    })
    .await;
    assert!(!html.contains("Run query") && !html.contains("Review change"));
    interact(&mut dom, "filter-operations", Some("system.info"));
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("system.info") && !html.contains("role.create"));
    open(
        &owner,
        "/operations/system.info",
        &["Run query", "atoll ops call system.info", "MCP"],
    )
    .await;
    server.abort();
}

#[tokio::test]
async fn network_settings_show_the_destinations_and_load_installation_controls_in_place() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server) = serve(&store, Limits::default()).await;
    let id = sample_network(&owner, &store).await;
    open(
        &owner,
        &format!("/settings?network={id}"),
        &[
            "Just you",
            "What this network uses",
            "Connections",
            "Tern is off",
            "Discord is not connected",
            "This installation",
            "Developer console",
        ],
    )
    .await;
    open(
        &owner,
        &format!("/settings/retention?network={id}"),
        &[
            "retention-messages",
            "retention-review",
            "These limits apply to all networks",
        ],
    )
    .await;
    open(
        &owner,
        &format!("/settings/networks?network={id}"),
        &[
            "New network",
            "Version",
            "Running since",
            "Backups",
            "Updates",
            "Data folder",
            "Authorized operations",
        ],
    )
    .await;
    server.abort();
}

#[tokio::test]
async fn backup_setup_reviews_the_public_recipient_before_saving_and_can_request_a_copy() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path().join("control")).unwrap();
    let (owner, server) = serve(&store, Limits::default()).await;
    let id = sample_network(&owner, &store).await;
    let path = format!("/settings/networks?network={id}");
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&path));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(owner.clone());
    dom.rebuild_in_place();
    let html = settle(&mut dom, "the backup setup button", |html| {
        html.contains("backup-settings")
    })
    .await;
    assert!(html.contains("Set up backups") && !html.contains("Backups are not configured"));
    interact(&mut dom, "backup-settings", None);
    let path = tmp.path().canonicalize().unwrap().join("copies");
    interact(&mut dom, "backup-folder", Some(path.to_str().unwrap()));
    press(&mut dom, "Next");
    let html = settle(&mut dom, "the key step", |html| {
        html.contains("Your recovery key")
    })
    .await;
    assert!(!html.contains("atoll backup keygen"));
    interact(&mut dom, "recovery-own", None);
    assert!(dioxus::ssr::render(&dom).contains("atoll backup keygen"));
    let recipient = format!("atoll-recipient-v1-{}", "01".repeat(32));
    interact(&mut dom, "backup-recipient", Some(&recipient));
    press(&mut dom, "Next");
    settle(&mut dom, "the schedule", |html| {
        html.contains("Back up every")
    })
    .await;
    interact(&mut dom, "backup-daily", Some("10"));
    press(&mut dom, "Review settings");
    settle(&mut dom, "the reviewed schedule", |html| {
        html.contains("Start backups") && html.contains("Only the recovery key 01010101 opens")
    })
    .await;
    let status = || async {
        owner
            .read::<Value>("backup.status", &json!({}))
            .await
            .unwrap()
            .output
    };
    assert!(status().await["config"].is_null());
    press(&mut dom, "Start backups");
    settle(&mut dom, "saved backups", |html| {
        html.contains("Back up now") && html.contains("Kept backups")
    })
    .await;
    assert_eq!(status().await["config"]["recipient"], json!(recipient));
    assert_eq!(status().await["config"]["retention"]["daily"], 10);
    interact(&mut dom, "settings-backup", None);
    settle(&mut dom, "the backup request", |html| {
        html.contains("What will happen") && html.contains("next scheduled check")
    })
    .await;
    press(&mut dom, "Request backup");
    settle(&mut dom, "the queued backup", |html| {
        html.contains("Backup requested.")
    })
    .await;
    assert_eq!(status().await["pending"], true);
    // Let the real scheduler publish one copy, then come back in a fresh
    // session. The restore instructions must point at that exact generation.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    assert!(atoll_ops::backups::tick(&store, now).unwrap());
    let latest = status().await;
    assert_eq!(latest["pending"], false);
    let generation = latest["last_success"]["id"].as_str().unwrap();
    drop(dom);
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(format!(
        "/settings/networks?network={id}"
    )));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(owner.clone());
    dom.rebuild_in_place();
    settle(&mut dom, "the last completed backup", |html| {
        html.contains("Last backup") && html.contains("Kept backups")
    })
    .await;
    interact(&mut dom, "backup-list", None);
    settle(&mut dom, "the saved copy", |html| {
        html.contains("How to restore")
    })
    .await;
    press(&mut dom, "How to restore");
    let instructions = dioxus::ssr::render(&dom);
    assert!(instructions.contains(generation));
    for argument in [
        "atoll restore --repository",
        "--verify-only",
        "--target",
        "/media/offline/atoll-recovery-01010101.key",
        "atoll up --data-dir",
    ] {
        assert!(instructions.contains(argument), "missing {argument}");
    }

    // A second operator can save a new schedule before this draft is planned.
    // The automatically generated new plan must not authorize stale fields.
    interact(&mut dom, "backup-settings", None);
    press(&mut dom, "Next");
    let html = settle(&mut dom, "the kept key", |html| {
        html.contains("It stays the same")
    })
    .await;
    assert!(!html.contains("Save the recovery key"));
    press(&mut dom, "Next");
    interact(&mut dom, "backup-daily", Some("20"));
    let mut elsewhere = latest["config"].clone();
    elsewhere["interval_minutes"] = json!(60);
    change(&owner, "backup.configure", elsewhere.clone()).await;
    press(&mut dom, "Review settings");
    let html = settle(&mut dom, "the newer backup settings", |html| {
        html.contains("Backup settings changed")
    })
    .await;
    assert!(!html.contains("Save backup settings"));
    assert_eq!(status().await["config"], elsewhere);
    server.abort();
}

#[tokio::test]
async fn a_scoped_builder_changes_display_choices_without_installation_access() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, base, _) = serve_raw(&store, Limits::default()).await;
    let network = sample_network(&owner, &store).await;
    let builder = member(&owner, &store, &base, network, "builder").await;
    let path = format!("/settings/appearance?network={network}");
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&path));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(builder);
    dom.rebuild_in_place();
    let html = settle(&mut dom, "browser appearance controls", |html| {
        html.contains("settings-size-option-large")
            && html.contains("settings-motion-option-reduce")
    })
    .await;
    for path in [
        "/settings/team",
        "/settings/parts",
        "/settings/retention",
        "/settings/tern",
        "/settings/integrations",
        "/settings/networks",
    ] {
        assert!(!html.contains(path), "unexpected settings link {path}");
    }
    interact(&mut dom, "settings-motion-option-reduce", None);
    assert!(dioxus::ssr::render(&dom).contains("Saved in this browser."));
    server.abort();
}

#[tokio::test]
async fn the_team_page_protects_the_owner_who_is_signed_in() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server) = serve(&store, Limits::default()).await;
    let network = sample_network(&owner, &store).await;
    let path = format!("/settings/team?network={network}");
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&path));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(owner.clone());
    dom.rebuild_in_place();
    let html = settle(&mut dom, "the installation team", |html| {
        html.contains("team-invite")
            && html.contains("Tokens for programs")
            && html.contains("May do everything, in all networks.")
    })
    .await;
    assert!(html.contains("<h2>People who can sign in</h2>"));
    let account = owner
        .read::<Vec<Value>>("account.list", &json!({}))
        .await
        .unwrap()
        .output;
    let id = account[0]["id"].as_str().unwrap();
    interact(&mut dom, &format!("access-{id}-trigger"), None);
    let html = settle(&mut dom, "the owner's menu", |html| {
        html.contains("Manage access")
    })
    .await;
    assert!(!html.contains("Remove Owner") && !html.contains("Disable sign-in"));
    interact(&mut dom, &format!("access-{id}-trigger"), None);
    server.abort();
}

// Shared dialogs deliberately have no action-specific IDs. Click the mounted
// button carrying this label, the same way a person identifies the action.
pub(super) fn press(dom: &mut VirtualDom, label: &str) {
    use dioxus_html::{
        PlatformEventData, SerializedHtmlEventConverter, SerializedMouseData, set_event_converter,
    };
    fn find(
        dom: &VirtualDom,
        node: &VNode,
        label: &str,
        parent: Option<ElementId>,
    ) -> Option<ElementId> {
        use dioxus::dioxus_core::TemplateNode;
        // The text and the listener live in different templates. A title
        // span has no listener of its own in the native renderer.
        let button = match node.template.roots {
            [TemplateNode::Element { tag: "button", .. }] => node.mounted_root(0, dom),
            _ => parent,
        };
        if button.is_some()
            && node.dynamic_attrs.iter().any(|attrs| {
                attrs.iter().any(|a| {
                    a.name == "title" && matches!(&a.value, AttributeValue::Text(v) if v == label)
                })
            })
        {
            return button;
        }
        node.dynamic_nodes
            .iter()
            .enumerate()
            .find_map(|(i, child)| match child {
                DynamicNode::Component(c) => find(
                    dom,
                    c.mounted_scope(i, node, dom)?.try_root_node()?,
                    label,
                    button,
                ),
                DynamicNode::Fragment(children) => children
                    .iter()
                    .find_map(|row| find(dom, row, label, button)),
                _ => None,
            })
    }
    set_event_converter(Box::new(SerializedHtmlEventConverter));
    let target = find(dom, dom.base_scope().root_node(), label, None)
        .unwrap_or_else(|| panic!("missing button {label}"));
    let event = Event::new(
        Rc::new(PlatformEventData::new(Box::<SerializedMouseData>::default())) as Rc<dyn Any>,
        true,
    );
    dom.runtime().handle_event("click", event, target);
    dom.render_immediate(&mut NoOpMutations);
}

fn approve_tern(dom: &mut VirtualDom) {
    interact(dom, "tern-review", None);
    let html = dioxus::ssr::render(dom);
    assert!(html.contains("What will happen"));
    let label = if html.contains("title=\"Stage entry\"") {
        "Stage entry"
    } else if html.contains("title=\"Open draft\"") {
        "Open draft"
    } else {
        "Confirm change"
    };
    press(dom, label);
}
/// Load `path`, press the header's Tern button and return the page once
/// `drawer` shows.
async fn open_tern(client: &Client, path: &str, drawer: &str) -> String {
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(path));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(client.clone());
    dom.rebuild_in_place();
    settle(&mut dom, "the Tern button", |html| {
        html.contains("studio-assistant-open")
    })
    .await;
    interact(&mut dom, "studio-assistant-open", None);
    settle(&mut dom, drawer, |html| html.contains(drawer)).await
}

#[tokio::test]
async fn the_off_state_links_admins_to_the_provider_form_and_tells_builders_to_ask() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, base, _) = serve_raw(&store, Limits::default()).await;
    let id = sample_network(&owner, &store).await;
    let path = format!("/overview?network={id}");
    let admin = member(&owner, &store, &base, id, "admin").await;
    let html = open_tern(&admin, &path, "studio-tern-setup").await;
    assert!(html.contains(&format!("/settings/tern?network={id}")));
    assert!(html.contains("tern-mode-option-draft"));
    assert!(!html.contains("assistant.configure"));
    // The form itself, from the navigation entry the shell lists for admins.
    open(
        &admin,
        &format!("/settings/tern?network={id}"),
        &["Tern answers questions about your network", "Turn Tern on"],
    )
    .await;

    let builder = member(&owner, &store, &base, id, "builder").await;
    let html = open_tern(&builder, &path, "Ask an admin").await;
    // Builders use Tern but may not create content drafts.
    assert!(html.contains("tern-mode-option-ask"));
    assert!(!html.contains("tern-mode-option-draft"));
    assert!(!html.contains("studio-tern-setup"));
    assert!(!html.contains("/settings/tern"));
    assert!(!html.contains("assistant.configure"));
    open(
        &builder,
        &format!("/settings/tern?network={id}"),
        &["Ask an admin of this network to set up Tern"],
    )
    .await;
    server.abort();
}

#[tokio::test]
async fn integrations_show_destinations_and_take_the_discord_key_after_a_review() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, base, _) = serve_raw(&store, Limits::default()).await;
    let id = sample_network(&owner, &store).await;
    let admin = member(&owner, &store, &base, id, "admin").await;
    let scoped = owner.clone().with_scope(atoll_types::Scope::Network(id));
    let webhook = json!({
        "url":"https://discord.example.test/api/webhooks/1/STUDIO-TOKEN-MARKER",
        "description":"Moderation channel", "format":"discord", "events":["case.opened"],
    });
    let plan = scoped.plan("webhook.create", &webhook).await.unwrap();
    scoped
        .clone()
        .confirm(&plan.digest)
        .apply::<Value>("webhook.create", &webhook, plan.plan_id, None)
        .await
        .unwrap();

    let path = format!("/settings/integrations?network={id}");
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&path));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(admin.clone());
    dom.rebuild_in_place();
    let html = settle(&mut dom, "destinations and the linking summary", |html| {
        html.contains("Moderation channel") && html.contains("Discord account linking · Off")
    })
    .await;
    assert!(!html.contains("STUDIO-TOKEN-MARKER"));
    assert!(!html.contains("integrations-discord-key"));
    interact(&mut dom, "integrations-discord-setup", None);
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains(&format!("/v1/discord/interactions/{id}")));

    press(&mut dom, "Edit destination");
    interact(&mut dom, "hook-name", Some("Reports channel"));
    // The destinations can arrive before the first connection check finishes.
    settle(&mut dom, "an editable, connected destination", |html| {
        assert!(!html.contains("Check the name, enter a full HTTPS address"));
        html.contains("Reports channel")
            && html
                .split("<button")
                .skip(1)
                .filter_map(|s| s.split_once('>'))
                .any(|(tag, _)| tag.contains("id=\"hook-save\"") && !tag.contains("disabled"))
    })
    .await;
    interact(&mut dom, "hook-save", None);
    let review = settle(
        &mut dom,
        "changing a destination without replacing its address",
        |html| {
            assert!(!html.contains("STUDIO-TOKEN-MARKER"));
            html.contains("Update destination") && html.contains("What will happen")
        },
    )
    .await;
    assert!(!review.contains("STUDIO-TOKEN-MARKER"));
    press(&mut dom, "Update destination");
    let refreshed = settle(&mut dom, "the renamed destination", |html| {
        html.contains("Reports channel")
            && !html.contains("hook-save")
            && !html.contains("What will happen")
    })
    .await;
    assert!(!refreshed.contains("STUDIO-TOKEN-MARKER"));

    interact(&mut dom, "integrations-discord-save", None);
    settle(&mut dom, "what is wrong with the key", |html| {
        html.contains("The public key has 64 characters")
    })
    .await;
    let key = "0123456789abcdef".repeat(4);
    interact(&mut dom, "integrations-discord-key", Some(&key));
    interact(&mut dom, "integrations-discord-save", None);
    settle(&mut dom, "the review", |html| {
        html.contains("Save Discord application") && html.contains(&id.to_string())
    })
    .await;
    let current = scoped
        .read::<Value>("discord.get", &json!({}))
        .await
        .unwrap()
        .output;
    assert_eq!(current["public_key"], Value::Null, "nothing is applied yet");

    let input = json!({"public_key": key});
    let plan = scoped.plan("discord.configure", &input).await.unwrap();
    scoped
        .clone()
        .confirm(&plan.digest)
        .apply::<Value>("discord.configure", &input, plan.plan_id, None)
        .await
        .unwrap();
    open(
        &admin,
        &path,
        &["The key is saved", "integrations-discord-off"],
    )
    .await;

    let builder = member(&owner, &store, &base, id, "builder").await;
    open(
        &builder,
        &path,
        &["Ask an admin of this network about its integrations"],
    )
    .await;
    server.abort();
}

#[tokio::test]
async fn a_saved_key_never_reaches_the_page_or_an_operation_output() {
    const MARKER: &str = "sk-SYNTHETIC-STUDIO-MARKER-41c9";
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, _, _) = serve_raw(&store, Limits::default()).await;
    let id = sample_network(&owner, &store).await;
    let scoped = owner.clone().with_scope(atoll_types::Scope::Network(id));
    // Nothing listens on the discard port, so the test reports a wrong address.
    let input = json!({
        "provider":{"kind":"remote","endpoint":"http://127.0.0.1:9/v1","model":"fake-remote"},
        "api_key":MARKER,
        "limits":{"max_completion_tokens":64,"max_prompt_bytes":32768,"token_budget":1000,
            "cost_budget_micros":1000000,"max_rounds":2,"max_repairs":1}
    });
    let plan = scoped.plan("assistant.configure", &input).await.unwrap();
    assert!(!serde_json::to_string(&plan).unwrap().contains(MARKER));
    let saved = scoped
        .clone()
        .confirm(&plan.digest)
        .apply::<Value>("assistant.configure", &input, plan.plan_id, None)
        .await
        .unwrap()
        .output;
    assert_eq!(saved["key_configured"], true);
    let status = scoped
        .read::<Value>("assistant.status", &json!({}))
        .await
        .unwrap()
        .output;
    let test = scoped
        .read::<Value>("assistant.test", &json!({}))
        .await
        .unwrap()
        .output;
    // A private address never reveals what answered there.
    assert_eq!(test["outcome"], "not_usable", "{test}");
    assert!(
        test["message"]
            .as_str()
            .unwrap()
            .contains("Check the base address")
    );
    for output in [&saved, &status, &test] {
        assert!(!output.to_string().contains(MARKER), "{output}");
    }
    let page = format!("/settings/tern?network={id}");
    open(
        &owner,
        &page,
        &[
            "A key is saved",
            "tern-settings-key-replace",
            "tern-settings-key-remove",
            "tern-settings-test",
            "tern-settings-off",
        ],
    )
    .await;
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&page));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(owner.clone());
    dom.rebuild_in_place();
    timeout(Duration::from_secs(8), async {
        while !dioxus::ssr::render(&dom).contains("A key is saved") {
            dom.wait_for_work().await;
            dom.render_immediate(&mut dioxus::dioxus_core::NoOpMutations);
        }
    })
    .await
    .unwrap();
    let html = dioxus::ssr::render(&dom);
    assert!(!html.contains(MARKER));
    // The password field is not even rendered until the person replaces the key.
    assert!(!html.contains("tern-settings-key\""));
    // Another address never gets the saved key, so the page asks for one.
    interact(
        &mut dom,
        "tern-settings-endpoint",
        Some("https://other.example.test/v1"),
    );
    settle(&mut dom, "the key field for the new address", |html| {
        html.contains("tern-settings-key\"")
            && html.contains("belongs to the old address")
            && ready(html, "tern-settings-save")
    })
    .await;
    interact(&mut dom, "tern-settings-save", None);
    settle(&mut dom, "the request for a key", |html| {
        html.contains("Enter the key for the new address.") && html.contains("Not saved")
    })
    .await;
    server.abort();
}

#[tokio::test]
async fn the_owner_turns_tern_on_tests_it_and_turns_it_off_in_the_form() {
    use atoll_ai::fake::{FakeProvider, Reply};
    const MARKER: &str = "sk-SYNTHETIC-FORM-MARKER-77ab";
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, base, _) = serve_raw(&store, Limits::default()).await;
    let id = sample_network(&owner, &store).await;
    let admin = member(&owner, &store, &base, id, "admin").await;
    let fake = FakeProvider::start([Reply::Answer(r#"{"ok":true}"#.into()), Reply::Status(401)])
        .await
        .unwrap();
    let path = format!("/settings/tern?network={id}");
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&path));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(admin.clone());
    dom.rebuild_in_place();
    let start = settle(&mut dom, "Tern setup", |html| {
        ready(html, "tern-settings-start")
    })
    .await;
    assert!(!start.contains("tern-settings-model") && !start.contains("Provider and budget"));
    interact(&mut dom, "tern-settings-start", None);
    let form = dioxus::ssr::render(&dom);
    for field in ["kind", "endpoint", "model", "tokens", "save"] {
        assert!(form.contains(&format!("tern-settings-{field}")));
    }
    // An admin of the network cannot point the host at its own loopback.
    interact(&mut dom, "tern-settings-endpoint", Some(fake.endpoint()));
    interact(&mut dom, "tern-settings-model", Some("fake-local"));
    interact(&mut dom, "tern-settings-save", None);
    settle(&mut dom, "the refusal", |html| {
        html.contains("Not saved") && html.contains("Only an owner of the whole installation may")
    })
    .await;
    assert!(fake.requests().is_empty());

    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&path));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(owner.clone());
    dom.rebuild_in_place();
    settle(&mut dom, "Tern setup", |html| {
        ready(html, "tern-settings-start")
    })
    .await;
    interact(&mut dom, "tern-settings-start", None);

    interact(&mut dom, "tern-settings-kind", Some("remote"));
    let budget = dioxus::ssr::render(&dom);
    assert!(budget.contains("Provider charges can exceed this budget"));
    assert!(budget.contains("Zero blocks remote requests"));
    interact(&mut dom, "tern-settings-endpoint", Some(fake.endpoint()));
    interact(&mut dom, "tern-settings-model", Some("fake-remote"));
    interact(&mut dom, "tern-settings-key", Some(MARKER));
    interact(&mut dom, "tern-settings-cost", Some("5"));
    interact(&mut dom, "tern-settings-prompt-price", Some("2.5"));
    interact(&mut dom, "tern-settings-save", None);
    // The key is gone from the page before the answer arrives.
    assert!(!dioxus::ssr::render(&dom).contains(MARKER));
    let html = settle(&mut dom, "the effects before anything is saved", |html| {
        html.contains("What will happen")
    })
    .await;
    assert!(!html.contains(MARKER));
    for effect in [
        "will be sent to 127.0.0.1",
        "File names of the asset library are not sent",
        "AI moderation assist uses the same provider",
    ] {
        assert!(html.contains(effect), "{effect}");
    }
    let scoped = owner.clone().with_scope(atoll_types::Scope::Network(id));
    let status = scoped
        .read::<Value>("assistant.status", &json!({}))
        .await
        .unwrap()
        .output;
    assert_eq!(status["provider"], Value::Null, "nothing is applied yet");
    press(&mut dom, "Save Tern settings");
    let html = settle(&mut dom, "the saved provider", |html| {
        html.contains("A key is saved") && html.contains("tern-settings-off")
    })
    .await;
    assert!(html.contains("Saved."), "the notice survives the reload");
    assert!(!html.contains(MARKER));
    // The form starts over from what was saved, not from the old status.
    for value in ["fake-remote", fake.endpoint(), "2.5"] {
        assert!(html.contains(&format!("value=\"{value}\"")), "{value}");
    }

    interact(&mut dom, "tern-settings-test", None);
    settle(&mut dom, "a working connection", |html| {
        html.contains("Connection works")
    })
    .await;
    interact(&mut dom, "tern-settings-test", None);
    let html = settle(&mut dom, "an unusable provider", |html| {
        html.contains("No usable provider answered")
    })
    .await;
    assert!(!html.contains(MARKER));
    assert_eq!(
        fake.requests()[0].authorization.as_deref(),
        Some(format!("Bearer {MARKER}").as_str())
    );

    interact(&mut dom, "tern-settings-off", None);
    settle(&mut dom, "the effects of turning it off", |html| {
        html.contains("What will happen") && html.contains("it stops as well")
    })
    .await;
    // Cancel keeps the provider.
    press(&mut dom, "Cancel");
    assert!(!dioxus::ssr::render(&dom).contains("What will happen"));
    interact(&mut dom, "tern-settings-off", None);
    settle(&mut dom, "the effects again", |html| {
        html.contains("What will happen")
    })
    .await;
    press(&mut dom, "Turn off Tern");
    let html = settle(&mut dom, "the off state", |html| {
        html.contains("Turned off.") && html.contains("Turn Tern on")
    })
    .await;
    assert!(!html.contains("tern-settings-off") && !html.contains("fake-remote"));
    server.abort();
}

#[tokio::test]
async fn the_drawer_applies_an_operate_plan_and_finishes_an_item_draft() {
    use atoll_ai::fake::{FakeProvider, Reply};
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, _, _) = serve_raw(&store, Limits::default()).await;
    let network = change(
        &owner,
        "network.create",
        json!({"name":"tern","budget":{"cpu_millis":1000,"memory_mib":1024}}),
    )
    .await;
    let id: NetworkId = serde_json::from_value(network["id"].clone()).unwrap();
    let scoped = owner.clone().with_scope(atoll_types::Scope::Network(id));
    change(&scoped, "kraken.schema.install_packs", json!({})).await;
    let operate = json!({"operation":"kraken.draft.create",
        "input":{"environment":"dev","name":"Operate check","brief":{"source":null}},
        "summary":"Open an empty draft"});
    let fake = FakeProvider::start([
        Reply::Answer(operate.to_string()),
        Reply::Answer(draft_reply().to_string()),
    ])
    .await
    .unwrap();
    change(
        &scoped,
        "assistant.configure",
        json!({"provider":{"kind":"local","endpoint":fake.endpoint(),"model":"fake-local"}}),
    )
    .await;
    let path = format!("/overview?network={id}");
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&path));
    let mut dom = VirtualDom::new(DetailedApp)
        .with_root_context(history)
        .with_root_context(owner.clone());
    dom.rebuild_in_place();
    settle(&mut dom, "the Tern button", |html| {
        html.contains("studio-assistant-open")
    })
    .await;
    interact(&mut dom, "studio-assistant-open", None);
    settle(&mut dom, "the provider", |html| html.contains("fake-local")).await;

    // Choosing an idea only fills the editor. It never uses the provider.
    interact(&mut dom, "tern-start-0", None);
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("What should I check before inviting players?"));
    assert!(!html.contains("Tern is working"));
    // Operate: one plan, applied, done. It does not continue as a Draft turn.
    interact(&mut dom, "tern-mode-option-operate", None);
    interact(&mut dom, "tern-prompt", Some("Open an empty draft"));
    interact(&mut dom, "tern-prompt-send", None);
    let html = settle(&mut dom, "the operate plan", |html| {
        html.contains("Proposed change")
    })
    .await;
    let proposal = html.split_once("Proposed change").unwrap().1;
    let (review, raw) = proposal.split_once("Technical details").unwrap();
    assert!(review.contains("Operate check") && !review.contains("null"));
    assert!(raw.contains("null"), "the raw input stays complete");
    approve_tern(&mut dom);
    let html = settle(&mut dom, "the applied operate plan", |html| {
        html.contains("Applied.") || html.contains("could not finish")
    })
    .await;
    assert!(!html.contains("could not finish") && !html.contains("Proposed change"));

    // Draft: the plan opens a draft, a second one stages the item.
    interact(&mut dom, "tern-mode-option-draft", None);
    interact(&mut dom, "tern-prompt", Some("draft an item"));
    interact(&mut dom, "tern-prompt-send", None);
    settle(&mut dom, "the plan for the draft", |html| {
        html.contains("Proposed change · Open draft")
    })
    .await;
    approve_tern(&mut dom);
    settle(&mut dom, "the staging plan", |html| {
        html.contains("Proposed change · Stage entry") || html.contains("could not finish")
    })
    .await;
    interact(&mut dom, "studio-assistant-open", None);
    assert!(!dioxus::ssr::render(&dom).contains("tern-review"));
    interact(&mut dom, "studio-assistant-open", None);
    settle(&mut dom, "the same proposal after reopening", |html| {
        html.contains("Proposed change · Stage entry") && html.contains("tern-review")
    })
    .await;
    approve_tern(&mut dom);
    let html = settle(&mut dom, "the staged item", |html| {
        html.contains("Open the staged item in the item editor")
            || html.contains("could not finish")
    })
    .await;
    assert!(html.contains("Content stays in its draft until a reviewer releases it"));
    assert!(!html.contains("could not finish") && !html.contains("Proposed change"));
    server.abort();
}

#[tokio::test]
async fn the_drawer_says_what_a_menu_needs_and_then_finishes_it() {
    use atoll_ai::fake::{FakeProvider, Reply};
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, _, _) = serve_raw(&store, Limits::default()).await;
    let network = change(
        &owner,
        "network.create",
        json!({"name":"tern","budget":{"cpu_millis":1000,"memory_mib":1024}}),
    )
    .await;
    let id: NetworkId = serde_json::from_value(network["id"].clone()).unwrap();
    let scoped = owner.clone().with_scope(atoll_types::Scope::Network(id));
    change(&scoped, "kraken.schema.install_packs", json!({})).await;
    // A released item for the icon, made with the operations a person has.
    let opened = change(
        &scoped,
        "kraken.draft.create",
        json!({"environment":"dev","name":"Icon"}),
    )
    .await;
    let draft = &opened["draft_id"];
    let added = change(
        &scoped,
        "kraken.draft.add",
        json!({"draft_id":draft,"expected":opened["edit_version"],"key":"demo:icon",
            "schema":"atoll.item","version":1,"payload":draft_reply()["payload"]}),
    )
    .await;
    let current = scoped
        .read::<Value>("kraken.draft.get", &json!({"draft_id":draft}))
        .await
        .unwrap()
        .output;
    let request = change(
        &scoped,
        "kraken.review.request",
        json!({"draft_id":draft,"expected":current["edit_version"]}),
    )
    .await;
    let candidate = json!({"draft_id":draft,"candidate":request["candidate"]});
    change(&scoped, "kraken.review.approve", candidate.clone()).await;
    change(&scoped, "kraken.release.publish", candidate).await;

    let text = |words: &str| json!({"translations":{"en":words},"packaged":words});
    let menu = json!({"key":"demo:shop","name":"Shop","assumptions":[],"questions":[],
        "payload":{"locales":{"network_default":"en","required":["en"]},
            "pages":[{"title":text("Shop"),"rows":1,
                "slots":[{"index":4,"item":added["entry_id"],"label":text("Ember blade")}]}]}});
    let fake = FakeProvider::start([Reply::Answer(menu.to_string())])
        .await
        .unwrap();
    change(
        &scoped,
        "assistant.configure",
        json!({"provider":{"kind":"local","endpoint":fake.endpoint(),"model":"fake-local"}}),
    )
    .await;
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(format!(
        "/overview?network={id}"
    )));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(owner.clone());
    dom.rebuild_in_place();
    settle(&mut dom, "the Tern button", |html| {
        html.contains("studio-assistant-open")
    })
    .await;
    interact(&mut dom, "studio-assistant-open", None);
    settle(&mut dom, "the provider", |html| html.contains("fake-local")).await;
    interact(&mut dom, "tern-mode-option-draft", None);
    interact(&mut dom, "tern-kind", Some("menu"));

    // The refusal names the button that helps, and costs nothing.
    interact(&mut dom, "tern-prompt", Some("draft a shop"));
    interact(&mut dom, "tern-prompt-send", None);
    settle(&mut dom, "what is missing", |html| {
        html.contains("Install built-in types")
    })
    .await;
    assert!(fake.requests().is_empty());
    change(&scoped, "kraken.schema.install_interactions", json!({})).await;

    interact(&mut dom, "tern-prompt", Some("draft a shop"));
    interact(&mut dom, "tern-prompt-send", None);
    settle(&mut dom, "the plan for the draft", |html| {
        html.contains("Proposed change · Open draft")
    })
    .await;
    approve_tern(&mut dom);
    settle(&mut dom, "the staging plan", |html| {
        html.contains("Proposed change · Stage entry")
    })
    .await;
    approve_tern(&mut dom);
    let html = settle(&mut dom, "the staged menu", |html| {
        html.contains("Open the staged menu in the entry editor")
    })
    .await;
    assert!(!html.contains("Proposed change"));
    assert_eq!(fake.requests().len(), 1);
    // The link leads to an editor that can open a menu.
    let link = html
        .split("href=\"")
        .filter_map(|rest| rest.split_once('"'))
        .map(|(href, _)| href.replace("&#38;", "&").replace("&amp;", "&"))
        .find(|href| href.contains("screen=entry"))
        .unwrap();
    open(&owner, &link, &["demo:shop", "Shop", "Publish 1 change"]).await;
    server.abort();
}

#[tokio::test]
async fn the_drawer_drafts_a_mob_on_the_model_the_person_picks() {
    use atoll_ai::fake::{FakeProvider, Reply};
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, _, _) = serve_raw(&store, Limits::default()).await;
    let id = sample_network(&owner, &store).await;
    let scoped = owner.clone().with_scope(atoll_types::Scope::Network(id));
    change(&scoped, "kraken.schema.install_packs", json!({})).await;
    let mob = json!({"key":"demo:ash_wolf","name":"Ash wolf","assumptions":[],"questions":[],
        "payload":{"stats":{"max_health":30.0,"movement_speed":0.25,"attack_damage":3.0},
            "hitboxes":[{"min":[-0.4,0.0,-0.4],"max":[0.4,1.2,0.4]}]}});
    let fake = FakeProvider::start([Reply::Answer(mob.to_string())])
        .await
        .unwrap();
    change(
        &scoped,
        "assistant.configure",
        json!({"provider":{"kind":"local","endpoint":fake.endpoint(),"model":"fake-local"}}),
    )
    .await;
    let drawer = async |needs: &str| {
        let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(format!(
            "/overview?network={id}"
        )));
        let mut dom = VirtualDom::new(App)
            .with_root_context(history)
            .with_root_context(owner.clone());
        dom.rebuild_in_place();
        settle(&mut dom, "the Tern button", |html| {
            html.contains("studio-assistant-open")
        })
        .await;
        interact(&mut dom, "studio-assistant-open", None);
        settle(&mut dom, "the provider", |html| html.contains("fake-local")).await;
        interact(&mut dom, "tern-mode-option-draft", None);
        interact(&mut dom, "tern-kind", Some("mob"));
        settle(&mut dom, needs, |html| html.contains(needs)).await;
        interact(&mut dom, "tern-prompt", Some("draft an ash wolf"));
        dom
    };

    // Without a rigged model the form and the host both say what to do.
    let mut dom = drawer("A mob needs a rigged model").await;
    interact(&mut dom, "tern-prompt-send", None);
    settle(&mut dom, "what is missing", |html| {
        html.contains("Upload the .bbmodel file")
    })
    .await;
    assert!(fake.requests().is_empty());

    let cms = atoll_kraken::Kraken::new(store.clone(), id);
    let [_, wolf] = ["demo:bear_rig", "demo:wolf_rig"].map(|key| {
        let model = json!({"model":{"path":"demo:rig.bbmodel","hash":"a".repeat(64)}});
        cms.create(key.parse().unwrap(), "atoll.rig", 1, model)
            .unwrap()
            .id
            .to_string()
    });
    let mut dom = drawer("demo:wolf_rig").await;
    // Tern does not guess between two models.
    interact(&mut dom, "tern-prompt-send", None);
    settle(&mut dom, "the question for a model", |html| {
        html.contains("has several rigged models")
    })
    .await;
    assert!(fake.requests().is_empty());
    interact(&mut dom, "tern-model", Some(&wolf));
    interact(&mut dom, "tern-prompt", Some("draft an ash wolf"));
    interact(&mut dom, "tern-prompt-send", None);
    let html = settle(&mut dom, "the plan for the draft", |html| {
        html.contains("Proposed change · Open draft")
    })
    .await;
    assert!(html.contains(&wolf), "the preview names the chosen model");
    approve_tern(&mut dom);
    settle(&mut dom, "the staging plan", |html| {
        html.contains("Proposed change · Stage entry")
    })
    .await;
    approve_tern(&mut dom);
    let html = settle(&mut dom, "the staged mob", |html| {
        html.contains("Open the staged mob in the entry editor")
    })
    .await;
    let link = html
        .split("href=\"")
        .filter_map(|rest| rest.split_once('"'))
        .map(|(href, _)| href.replace("&#38;", "&").replace("&amp;", "&"))
        .find(|href| href.contains("screen=entry"))
        .unwrap();
    open(
        &owner,
        &link,
        &["demo:ash_wolf", "Ash wolf", "Publish 1 change"],
    )
    .await;
    server.abort();
}

#[tokio::test]
async fn a_turn_and_an_apply_never_overlap() {
    use atoll_ai::fake::{FakeProvider, Reply};
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, _, _) = serve_raw(&store, Limits::default()).await;
    let id = sample_network(&owner, &store).await;
    let scoped = owner.clone().with_scope(atoll_types::Scope::Network(id));
    change(&scoped, "kraken.schema.install_packs", json!({})).await;
    let operate = json!({"operation":"kraken.draft.create",
        "input":{"environment":"dev","name":"Overlap check","brief":{"source":null}},
        "summary":"Open an empty draft"});
    let fake = FakeProvider::start([
        Reply::Answer(operate.to_string()),
        Reply::Answer(json!({"answer":"First answer"}).to_string()),
        Reply::Answer(operate.to_string()),
    ])
    .await
    .unwrap();
    change(
        &scoped,
        "assistant.configure",
        json!({"provider":{"kind":"local","endpoint":fake.endpoint(),"model":"fake-local"}}),
    )
    .await;
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(format!(
        "/overview?network={id}"
    )));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(owner.clone());
    dom.rebuild_in_place();
    settle(&mut dom, "the Tern button", |html| {
        html.contains("studio-assistant-open")
    })
    .await;
    interact(&mut dom, "studio-assistant-open", None);
    settle(&mut dom, "the provider", |html| html.contains("fake-local")).await;
    interact(&mut dom, "tern-mode-option-operate", None);
    interact(&mut dom, "tern-prompt", Some("Open an empty draft"));
    interact(&mut dom, "tern-prompt-send", None);
    settle(&mut dom, "the first plan", |html| {
        html.contains("Nothing changes until you confirm")
    })
    .await;

    // Apply does nothing while a turn is pending.
    interact(&mut dom, "tern-mode-option-ask", None);
    interact(&mut dom, "tern-prompt", Some("A question"));
    interact(&mut dom, "tern-prompt-send", None);
    assert!(dioxus::ssr::render(&dom).contains("You can review after Tern has answered"));
    interact(&mut dom, "tern-review", None);
    assert!(!dioxus::ssr::render(&dom).contains("Applying"));
    let html = settle(&mut dom, "the answer", |html| html.contains("First answer")).await;
    assert!(!html.contains("Applied.") && !html.contains("could not finish"));

    // Send does nothing while a plan is applying.
    interact(&mut dom, "tern-mode-option-operate", None);
    interact(&mut dom, "tern-prompt", Some("Open an empty draft"));
    interact(&mut dom, "tern-prompt-send", None);
    settle(&mut dom, "the second plan", |html| {
        html.contains("Nothing changes until you confirm")
    })
    .await;
    interact(&mut dom, "tern-prompt", Some("Too early"));
    approve_tern(&mut dom);
    assert!(dioxus::ssr::render(&dom).contains("Wait until the plan is applied."));
    interact(&mut dom, "tern-prompt-send", None);
    let html = settle(&mut dom, "the applied plan", |html| {
        html.contains("Applied.")
    })
    .await;
    assert!(!html.contains("Tern is working") && !html.contains("could not finish"));
    assert_eq!(fake.requests().len(), 3, "the early prompt was not sent");
    server.abort();
}

/// A scripted model reply for the Draft flow.
fn draft_reply() -> Value {
    json!({
        "key":"demo:ember_blade","name":"Ember blade",
        "payload":{"material":"minecraft:iron_sword","display_name":[{"text":"Ember blade"}],
            "lore":[[{"text":"Warm to the touch"}]]},
        "assumptions":["Uses the iron sword look"],"questions":["Should it glow?"]
    })
}

#[tokio::test]
async fn tern_drafts_an_item_that_validates_and_publishes() {
    use crate::assistant::{Flow, Next, reply_view};
    use atoll_ai::fake::{FakeProvider, Reply};
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, _, _) = serve_raw(&store, Limits::default()).await;
    let network = change(
        &owner,
        "network.create",
        json!({"name":"tern","budget":{"cpu_millis":1000,"memory_mib":1024}}),
    )
    .await;
    let id: NetworkId = serde_json::from_value(network["id"].clone()).unwrap();
    let scoped = owner.clone().with_scope(atoll_types::Scope::Network(id));
    change(&scoped, "kraken.schema.install_packs", json!({})).await;
    let fake = FakeProvider::start([Reply::Answer(draft_reply().to_string())])
        .await
        .unwrap();
    change(
        &scoped,
        "assistant.configure",
        json!({"provider":{"kind":"local","endpoint":fake.endpoint(),"model":"fake-local"}}),
    )
    .await;
    // The drawer's own sequence: turn, apply, stage, apply.
    let turn = scoped
        .read::<Value>(
            "assistant.turn",
            &json!({"mode":"draft","kind":"item","environment":"dev","prompt":"draft an item"}),
        )
        .await
        .unwrap()
        .output;
    assert!(matches!(
        reply_view(&turn),
        atoll_ui::AssistantReply::Draft(_)
    ));
    let mut flow = Flow::default();
    flow.turn(&turn);
    let apply = |planned: Value| {
        let scoped = scoped.clone();
        async move {
            let plan_id: atoll_types::PlanId =
                serde_json::from_value(planned["plan"]["plan_id"].clone()).unwrap();
            scoped
                .approval_token(planned["plan"]["approval_token"].as_str().unwrap())
                .apply::<Value>(
                    planned["operation"].as_str().unwrap(),
                    &planned["input"],
                    plan_id,
                    None,
                )
                .await
                .unwrap()
                .output
        }
    };
    let opened = apply(flow.planned.clone().unwrap()).await;
    let Next::Stage(stage) = flow.applied(&opened) else {
        panic!("a draft turn stages next");
    };
    let staged = scoped
        .read::<Value>("assistant.stage", &stage)
        .await
        .unwrap()
        .output;
    flow.stage_planned(staged);
    let added = apply(flow.planned.clone().unwrap()).await;
    assert!(matches!(flow.applied(&added), Next::Done(Some(_))));
    let draft = opened["draft_id"].as_str().unwrap();
    let entry = added["entry_id"].as_str().unwrap();
    // The entry is in the draft without a model, and the editor says so.
    let editor =
        format!("/operations/kraken?network={id}&screen=entry&entry={entry}&draft={draft}");
    open(
        &owner,
        &editor,
        &["demo:ember_blade", "uses the look of the iron sword"],
    )
    .await;
    let check = scoped
        .read::<Value>("pack.check", &json!({"source":{"draft":draft}}))
        .await
        .unwrap()
        .output;
    assert!(
        check["diagnostics"].as_array().is_none_or(Vec::is_empty),
        "{check}"
    );
    let current = scoped
        .read::<Value>("kraken.draft.get", &json!({"draft_id":draft}))
        .await
        .unwrap()
        .output;
    let request = change(
        &scoped,
        "kraken.review.request",
        json!({"draft_id":draft,"expected":current["edit_version"]}),
    )
    .await;
    let candidate = json!({"draft_id":draft,"candidate":request["candidate"]});
    change(&scoped, "kraken.review.approve", candidate.clone()).await;
    let published = change(&scoped, "kraken.release.publish", candidate).await;
    assert!(published["release_id"].is_string(), "{published}");
    assert_eq!(fake.requests().len(), 1);
    server.abort();
}

#[tokio::test]
async fn the_drawer_checks_a_draft_and_leaves_it_alone() {
    use atoll_ai::fake::FakeProvider;
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, _, _) = serve_raw(&store, Limits::default()).await;
    let id = sample_network(&owner, &store).await;
    let scoped = owner.clone().with_scope(atoll_types::Scope::Network(id));
    change(&scoped, "kraken.schema.install_packs", json!({})).await;
    let fake = FakeProvider::start([]).await.unwrap();
    change(
        &scoped,
        "assistant.configure",
        json!({"provider":{"kind":"local","endpoint":fake.endpoint(),"model":"fake-local"}}),
    )
    .await;
    let opened = change(
        &scoped,
        "kraken.draft.create",
        json!({"environment":"dev","name":"Blades"}),
    )
    .await;
    // The file of this model was never uploaded.
    let mut payload = draft_reply()["payload"].clone();
    payload["model"] = json!({"path":"demo:blade.json","hash":"a".repeat(64)});
    change(
        &scoped,
        "kraken.draft.add",
        json!({"draft_id":opened["draft_id"],"expected":opened["edit_version"],
            "key":"demo:blade","schema":"atoll.item","version":1,"payload":payload}),
    )
    .await;
    let read = json!({"draft_id":opened["draft_id"]});
    let state = async || {
        let read = scoped.read::<Value>("kraken.draft.get", &read).await;
        read.unwrap().output
    };
    let before = state().await;
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(format!(
        "/overview?network={id}"
    )));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(owner.clone());
    dom.rebuild_in_place();
    settle(&mut dom, "the Tern button", |html| {
        html.contains("studio-assistant-open")
    })
    .await;
    interact(&mut dom, "studio-assistant-open", None);
    settle(&mut dom, "the provider", |html| html.contains("fake-local")).await;
    interact(&mut dom, "tern-mode-option-verify", None);
    settle(&mut dom, "the open drafts", |html| html.contains("Blades")).await;
    interact(&mut dom, "tern-draft", opened["draft_id"].as_str());
    interact(&mut dom, "tern-check", None);
    // Before the host was asked: the page says what it checks.
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("Verify · dev · Blades"), "{html}");
    let html = settle(&mut dom, "the findings", |html| {
        html.contains("problem in Blades") || html.contains("problems in Blades")
    })
    .await;
    assert!(html.contains("demo:blade, field /model"), "{html}");
    assert!(!html.contains("Proposed change"));
    assert!(fake.requests().is_empty());
    assert_eq!(state().await, before);
    server.abort();
}

#[tokio::test]
async fn a_running_turn_shows_its_step_and_can_be_cancelled() {
    use atoll_ai::fake::{FakeProvider, Reply};
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, _, _) = serve_raw(&store, Limits::default()).await;
    let id = sample_network(&owner, &store).await;
    let scoped = owner.clone().with_scope(atoll_types::Scope::Network(id));
    change(&scoped, "kraken.schema.install_packs", json!({})).await;
    let answered = Reply::Answer(draft_reply().to_string());
    let fake = FakeProvider::start([Reply::Stall, answered]).await.unwrap();
    change(
        &scoped,
        "assistant.configure",
        json!({"provider":{"kind":"local","endpoint":fake.endpoint(),"model":"fake-local"}}),
    )
    .await;
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(format!(
        "/overview?network={id}"
    )));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(owner.clone());
    dom.rebuild_in_place();
    settle(&mut dom, "the Tern button", |html| {
        html.contains("studio-assistant-open")
    })
    .await;
    interact(&mut dom, "studio-assistant-open", None);
    settle(&mut dom, "the provider", |html| html.contains("fake-local")).await;
    interact(&mut dom, "tern-mode-option-draft", None);
    interact(&mut dom, "tern-prompt", Some("draft a sword"));
    interact(&mut dom, "tern-prompt-send", None);
    let html = settle(&mut dom, "the running step", |html| {
        html.contains("Asking the provider")
    })
    .await;
    assert!(html.contains("tern-cancel") && html.contains("Draft · Item · dev"));
    // The form may change. The running request keeps its scope.
    interact(&mut dom, "tern-environment", Some("production"));
    let html = settle(&mut dom, "the edited form", |html| {
        html.contains("production")
    })
    .await;
    assert!(html.contains("Draft · Item · dev"));
    interact(&mut dom, "tern-cancel", None);
    let html = settle(&mut dom, "the end of the turn", |html| {
        html.contains("You cancelled this request")
    })
    .await;
    assert!(!html.contains("tern-cancel") && !html.contains("Proposed change"));
    let drafts = scoped
        .read::<Value>("kraken.draft.list", &json!({"environment":"dev"}))
        .await
        .unwrap();
    assert_eq!(drafts.output["items"], json!([]));
    let status = scoped
        .read::<Value>("assistant.status", &json!({}))
        .await
        .unwrap();
    assert_eq!(status.output["usage"]["tokens_reserved"], 0);

    // An answer that arrives after Cancel was pressed offers no plan either.
    interact(&mut dom, "tern-environment", Some("dev"));
    interact(&mut dom, "tern-prompt", Some("draft a sword"));
    interact(&mut dom, "tern-prompt-send", None);
    interact(&mut dom, "tern-cancel", None);
    let html = settle(&mut dom, "the end of the second turn", |html| {
        html.matches("You cancelled this request").count() == 2
    })
    .await;
    assert!(!html.contains("tern-cancel") && !html.contains("Proposed change"));
    server.abort();
}

#[tokio::test]
async fn installation_retention_reviews_changes_and_hold_dates_before_apply() {
    use atoll_auth::privacy::Retention;
    use atoll_ops::privacy::{Grounds, Policy};
    use atoll_types::Timestamp;

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (owner, server, _, _) = serve_raw(&store, Limits::default()).await;
    let now = Timestamp::now();
    let date = |days: u64| now.checked_add(Duration::from_secs(days * 86400)).unwrap();
    let id = store
        .write(|tx| {
            Ok(Retention::current(tx)?.protect(
                tx,
                "cases",
                &1,
                Grounds::ActiveCase,
                date(2),
                None,
            )?)
        })
        .unwrap();
    let path = "/settings/retention";
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(path));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(owner.clone());
    dom.rebuild_in_place();
    let view = settle(&mut dom, "the current policy and hold", |html| {
        html.contains("Active case") && html.contains("retention-review")
    })
    .await;
    for key in json!(Policy::default()).as_object().unwrap().keys() {
        assert!(
            view.contains(&format!("id=\"retention-{key}\"")),
            "missing {key}"
        );
    }
    assert!(view.contains(&date(2).to_string()));
    interact(&mut dom, "retention-export_hours", Some("169"));
    assert!(dioxus::ssr::render(&dom).contains("from 1 to 168"));
    interact(&mut dom, "retention-export_hours", Some("2"));
    interact(&mut dom, "retention-review", None);
    settle(&mut dom, "the archive deadline change", |html| {
        html.contains("24 → 2 hours") && !html.contains("Review paused")
    })
    .await;
    let policy = || async {
        owner
            .read::<Value>("privacy.retention.preview", &json!({}))
            .await
            .unwrap()
            .output
    };
    assert_eq!(policy().await["policy"]["export_hours"], 24);
    press(&mut dom, "Save retention periods");
    settle(&mut dom, "the new policy", |html| {
        html.contains("Retention settings saved.")
            && html.contains("retention-review")
            && !html.contains("What will happen")
    })
    .await;
    assert_eq!(policy().await["policy"]["export_hours"], 2);

    let next = date(10).to_string()[..10].to_string();
    interact(
        &mut dom,
        &format!("retention-{id}-kind"),
        Some("legal_obligation"),
    );
    interact(&mut dom, &format!("retention-{id}-date"), Some(&next));
    interact(&mut dom, &format!("retention-{id}-renew"), None);
    settle(&mut dom, "the new grounds and date", |html| {
        html.contains("Renew hold")
            && html.contains("Current grounds")
            && html.contains("Expires after renewal")
            && html.contains("When released")
            && html.contains(&format!("{next}T00:00:00Z"))
    })
    .await;
    press(&mut dom, "Renew hold");
    settle(&mut dom, "the reviewed hold", |html| {
        !html.contains("What will happen") && html.contains(&format!("{next}T00:00:00Z"))
    })
    .await;
    assert_eq!(policy().await["protected"][0]["reason"], "legal_obligation");
    interact(&mut dom, &format!("retention-{id}-release"), None);
    settle(&mut dom, "the release warning", |html| {
        html.contains("Release hold")
            && html.contains("permanently delete")
            && html.contains("Current grounds")
            && html.contains("Legal obligation")
            && html.contains(&format!("{next}T00:00:00Z"))
            && html.contains("When released")
    })
    .await;
    press(&mut dom, "Release hold");
    settle(&mut dom, "no remaining holds", |html| {
        html.contains("retention-review")
            && !html.contains("What will happen")
            && !html.contains(&format!("retention-{id}-release"))
    })
    .await;
    assert_eq!(policy().await["protected"], json!([]));
    let network = sample_network(&owner, &store).await;
    open(
        &owner,
        &format!("{path}?network={network}"),
        &["retention-review", "retention-export_hours"],
    )
    .await;
    server.abort();
}

#[tokio::test]
async fn a_network_is_closed_for_strangers_and_friends_are_invited_on_one_page() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server) = serve(&store, Limits::default()).await;
    let network = sample_network(&owner, &store).await;
    let path = format!("/settings/joining?network={network}");
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&path));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(owner.clone());
    dom.rebuild_in_place();
    settle(&mut dom, "the open network", |html| {
        html.contains("Everyone with the address") && ready(html, "joining-change")
    })
    .await;
    interact(&mut dom, "joining-change", None);
    interact(&mut dom, "joining-who-option-invited", Some("invited"));
    interact(
        &mut dom,
        "joining-names",
        Some("TestBot_1, two-words\nTestBot_2"),
    );
    interact(&mut dom, "joining-save", None);
    // The good names are added. The wrong one stays and is named.
    settle(&mut dom, "the wrong name", |html| {
        html.contains("These are no Minecraft names: two-words")
    })
    .await;
    interact(&mut dom, "joining-names", Some(""));
    interact(&mut dom, "joining-save", None);
    // The owner has no linked Minecraft account, and could be on the list.
    let html = settle(&mut dom, "the question", |html| {
        html.contains("If you play here, your own name has to be on the list.")
    })
    .await;
    assert!(!html.contains("You could not join"), "nobody knows that");
    assert!(!html.contains("Send them home now"), "nobody is online");
    interact(&mut dom, "joining-confirm", None);
    let html = settle(&mut dom, "the invited people", |html| {
        html.contains("Only the 2 people you invited") && html.contains("TestBot_1")
    })
    .await;
    assert!(html.contains("TestBot_2") && html.contains("Not here yet"));
    assert!(!html.contains("joining-find"));

    interact(&mut dom, "joining-remove-TestBot_2", None);
    let html = settle(&mut dom, "one person less", |html| {
        html.contains("Only the 1 person you invited") && !html.contains("TestBot_2")
    })
    .await;
    assert!(html.contains("TestBot_1"));
    interact(&mut dom, "joining-names", Some("TestBot_3"));
    interact(&mut dom, "joining-invite", None);
    settle(&mut dom, "one person more", |html| {
        html.contains("Only the 2 people you invited") && html.contains("TestBot_3")
    })
    .await;
    open(
        &owner,
        &format!("/settings?network={network}"),
        &["Joining", "Only the 2 people you invited"],
    )
    .await;
    server.abort();
}
