use super::*;
mod panel;
mod stopping;
pub(crate) use stopping::Host;

/// The real identity service, the real job worker and the panel together.
#[tokio::test]
async fn a_case_shows_its_queued_assessment_and_then_the_result() {
    use atoll_ai::fake::{FakeProvider, Reply};
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, _, _) = serve_raw(&store, Limits::default()).await;
    let id = sample_network(&owner, &store).await;
    let scoped = owner.clone().with_scope(atoll_types::Scope::Network(id));
    let auth = Authenticator::new(store.clone());
    let subject = atoll_auth::players::Subject {
        network: id,
        player: "00000000-0000-4000-8000-000000000007".parse().unwrap(),
    };
    let profile = atoll_types::players::Profile {
        name: "Grimbert".into(),
        skin: None,
    };
    let destination = atoll_types::players::Destination {
        proxy: atoll_types::InstanceId::generate(),
        backend: atoll_types::InstanceId::generate(),
        world: "lobby".into(),
    };
    auth.player_login(subject, profile, destination).unwrap();
    let player = scoped
        .read::<Value>("player.lookup", &json!({"name":"Grimbert"}))
        .await
        .unwrap()
        .output;
    let filed = change(
        &scoped,
        "moderation.case.open",
        json!({"subject":player,"reason":"GRIMBERT insults everybody","evidence":[]}),
    )
    .await;
    let page = format!(
        "/support?network={id}&case={}",
        filed["case_id"].as_str().unwrap()
    );
    open(
        &owner,
        &page,
        &[
            "GRIMBERT insults everybody",
            "Reported by",
            ">Close report<",
        ],
    )
    .await;

    let page = page.replace("/support?", "/reports?");
    let fake = FakeProvider::start([Reply::Answer(
        json!({"score":64,"labels":["harassment"],"summary":"Player A insults others.",
            "uncertainty":"medium","sources":[0]})
        .to_string(),
    )])
    .await
    .unwrap();
    change(
        &scoped,
        "assistant.configure",
        json!({"provider":{"kind":"local","endpoint":fake.endpoint(),"model":"fake-local"}}),
    )
    .await;
    change(
        &scoped,
        "moderation.assist.configure",
        json!({"enabled":true}),
    )
    .await;
    let case = json!({"id":filed["case_id"]});
    change(&scoped, "moderation.assist.triage", case.clone()).await;
    open(
        &owner,
        &page,
        &["Assessment queued", "GRIMBERT insults everybody"],
    )
    .await;

    let registry = std::sync::Arc::new(atoll_auth::registry().unwrap());
    let jobs = tokio::spawn(registry.run_jobs(store.clone(), move |who| auth.job_context(who)));
    timeout(Duration::from_secs(60), async {
        loop {
            let seen = scoped
                .read::<Value>("moderation.assist.get", &case)
                .await
                .unwrap()
                .output;
            if seen["request"]["state"] == "committed" {
                break;
            }
            assert_ne!(seen["request"]["state"], "failed", "{seen}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    open(
        &owner,
        &page,
        &[
            "Score 64 of 100",
            "Player A insults others.",
            ">Accept advice<",
        ],
    )
    .await;
    let requests = fake.requests();
    assert_eq!(requests.len(), 1);
    let body = requests[0].body.to_string();
    assert!(body.contains("Player A insults everybody"), "{body}");
    assert!(!body.to_lowercase().contains("grimbert"), "{body}");
    jobs.abort();
    server.abort();
}

/// Send takes the unclaimed conversation, queues one answer and keeps staff
/// notes private. Closing still requires a separate review.
#[tokio::test]
async fn sending_a_support_reply_claims_it_and_keeps_notes_private() {
    use atoll_moderation::support;
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, _, _) = serve_raw(&store, Limits::default()).await;
    let network = sample_network(&owner, &store).await;
    let player = atoll_types::players::PlayerRef::generate();
    let ticket = store
        .write(|tx| {
            let (key, now) = (OperationId::generate(), atoll_types::Timestamp::now());
            let sent = support::send(
                tx,
                network,
                player,
                key,
                "I lost my items",
                support::Via::Game,
                now,
            )?;
            Ok(sent.ticket)
        })
        .unwrap();
    let path = format!("/support?network={network}");
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&path));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(owner.clone());
    dom.rebuild_in_place();
    let entry = format!("open-{ticket}");
    settle(&mut dom, "the conversation in the list", |html| {
        html.contains(&entry) && html.contains("I lost my items")
    })
    .await;
    interact(&mut dom, &entry, None);
    let before = settle(&mut dom, "the unclaimed thread ready for a reply", |html| {
        html.contains("I lost my items") && html.contains("Add a note for the team")
    })
    .await;
    for distraction in [
        "No owner",
        "Nobody has taken this yet",
        "support-claim",
        "I’ll take it",
        "has this",
        // What the player wrote has obviously arrived.
        ">Delivered<",
        "Claim the conversation",
        "Jump to latest",
        "Pause following",
        "support-reply-count",
        "No notes yet.",
        "class=\"ui-stack studio-support-notes\"",
    ] {
        assert!(!before.contains(distraction), "{distraction}");
    }
    interact(&mut dom, "support-reply", Some("Which\nworld?"));
    interact(&mut dom, "support-reply-send", None);
    let after = settle(&mut dom, "the queued answer and the next step", |html| {
        html.contains("Which world?")
            && html.contains("Waiting for the player")
            && html.contains("Solved")
    })
    .await;
    assert!(after.contains(">Queued<") || after.contains(">Delivered<"));
    assert!(!after.contains("Reply queued."));
    interact(&mut dom, "support-note", Some("Known problem"));
    interact(&mut dom, "support-note-add", None);
    settle(&mut dom, "the note", |html| {
        html.contains("Known problem") && html.contains("Staff only")
    })
    .await;
    interact(&mut dom, "support-actions-trigger", None);
    let menu = settle(
        &mut dom,
        "handover and close in the conversation menu",
        |html| html.contains("aria-label=\"Hand over\"") && html.contains("aria-label=\"Close\""),
    )
    .await;
    let close = menu
        .split("<button ")
        .filter_map(|button| button.split_once('>'))
        .map(|(attrs, _)| attrs)
        .find(|attrs| attrs.contains("role=\"menuitem\"") && attrs.contains("aria-label=\"Close\""))
        .and_then(|attrs| {
            attrs
                .split_once("id=\"")?
                .1
                .split_once('"')
                .map(|(id, _)| id)
        })
        .unwrap();
    interact(&mut dom, close, None);
    settle(&mut dom, "the question before closing", |html| {
        html.contains("Close the conversation")
    })
    .await;
    let seen = store
        .read(|tx| {
            Ok(support::mine(
                tx,
                network,
                player,
                10,
                atoll_types::Timestamp::now(),
            )?)
        })
        .unwrap()
        .unwrap();
    assert_eq!(seen.state, support::PlayerState::WaitingForYou);
    let bodies: Vec<_> = seen.messages.iter().map(|m| m.body.as_str()).collect();
    assert_eq!(bodies, ["I lost my items", "Which world?"]);
    server.abort();
}

/// Enter in the shared player search, with the browser's bubbling submit event.
fn find_player(dom: &mut VirtualDom, name: &str) {
    use dioxus_html::{PlatformEventData, SerializedFormData};
    interact(dom, "player-name", Some(name));
    let target = control(dom, dom.base_scope().root_node(), "find-player").unwrap();
    let form = SerializedFormData::new(String::new(), vec![]);
    let data = PlatformEventData::new(Box::new(form));
    dom.runtime().handle_event(
        "submit",
        Event::new(Rc::new(data) as Rc<dyn Any>, true),
        target,
    );
    dom.render_immediate(&mut NoOpMutations);
}

#[tokio::test]
async fn offline_search_keeps_the_tab_and_reopens_without_a_name_in_the_address() {
    use atoll_auth::players::Subject;
    use atoll_types::{
        InstanceId,
        players::{Destination, Profile},
    };
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, _, _) = serve_raw(&store, Limits::default()).await;
    let network = sample_network(&owner, &store).await;
    let auth = Authenticator::new(store.clone());
    let subject = Subject {
        network,
        player: "00000000-0000-4000-8000-000000000033".parse().unwrap(),
    };
    let logged_in = auth
        .player_login(
            subject,
            Profile {
                name: "Windward".into(),
                skin: None,
            },
            Destination {
                proxy: InstanceId::generate(),
                backend: InstanceId::generate(),
                world: "beach".into(),
            },
        )
        .unwrap();
    auth.player_disconnect(subject, logged_in.session().epoch)
        .unwrap();
    // The Inbox begins with what waits. Players has the search.
    open(
        &owner,
        &format!("/support?network={network}"),
        &["The inbox is empty. Players write to you with /support in the game."],
    )
    .await;
    let path = format!("/players?network={network}");
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&path));
    let mut dom = VirtualDom::new(DetailedApp)
        .with_root_context(history.clone())
        .with_root_context(owner.clone());
    dom.rebuild_in_place();
    let html = settle(&mut dom, "the Players tab and search", |html| {
        html.contains("find-player") && html.contains("Windward")
    })
    .await;
    for label in ["Players", "Chat", "Inbox"] {
        assert!(html.contains(label), "{label}");
    }
    assert!(!html.contains("ui-wait-count"));
    find_player(&mut dom, "Windward");
    // The list is read again for this name, so it can come after the panel.
    let html = settle(&mut dom, "the offline player beside the list", |html| {
        html.contains("Last here")
            && html.contains("profile-sanction")
            && html.contains("player-directory")
    })
    .await;
    // Nobody can watch an offline player or answer one who never wrote.
    for absent in ["profile-watch", "profile-message", "players-active"] {
        assert!(!html.contains(absent), "{absent}");
    }
    interact(&mut dom, "profile-sanction", None);
    let form = settle(&mut dom, "the choice beside the offline player", |html| {
        html.contains("Mute for 10 minutes") && html.contains("profile-kind")
    })
    .await;
    assert!(!form.contains(">Kick<"));
    for length in ["10 minutes", "1 hour", "1 day", "7 days", "For ever"] {
        assert!(form.contains(length), "{length}");
    }
    interact(&mut dom, "profile-kind", Some("ban"));
    interact(&mut dom, "profile-reason", Some("Spamming chat"));
    interact(&mut dom, "profile-review", None);
    settle(&mut dom, "one question about the ban", |html| {
        html.contains("Ban Windward for 10 minutes?")
            && html.contains("Windward reads: “Spamming chat”.")
            && html.contains("A report with this reason stays under Done.")
    })
    .await;
    let address = history.current_route();
    assert!(!address.contains("Windward"));
    let (page, selection) = address.split_once("#player=").unwrap();
    // Optional route arguments can leave an empty query slot. Check the
    // selected tab, network and typed reference independently of punctuation.
    assert!(
        matches!(page.parse::<crate::Route>().unwrap(), crate::Route::PlayerStats { network: Some(id), .. } if id == network.to_string())
    );
    let reference = selection.parse().unwrap();
    let scoped = owner
        .clone()
        .with_scope(atoll_types::Scope::Network(network));
    assert_eq!(
        scoped
            .read::<atoll_types::players::PlayerRef>("player.lookup", &json!({"name":"Windward"}))
            .await
            .unwrap()
            .output,
        reference
    );
    let direct = crate::player::permalink(network, reference);
    assert!(html.contains("class=\"players-profile\"") && !direct.contains("Windward"));
    open(&owner, &direct, &["Windward", "Last here", "First seen"]).await;
    server.abort();
}
