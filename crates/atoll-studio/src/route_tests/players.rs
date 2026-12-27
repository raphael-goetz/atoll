use super::*;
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
    open(&owner, &page, &["Triage is off", "No annotations yet"]).await;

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
    open(&owner, &page, &["Triage is on", "Assessment queued"]).await;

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
        &["Score 64 of 100", "Player A insults others.", ">Accept<"],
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

/// The whole inbox against the real registry: open, claim, answer, note, close.
#[tokio::test]
async fn staff_claim_answer_note_and_close_a_support_conversation() {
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
        html.contains(&entry) && !html.contains("I lost my items")
    })
    .await;
    interact(&mut dom, &entry, None);
    settle(&mut dom, "the thread before the claim", |html| {
        html.contains("I lost my items")
            && html.contains("Claim the conversation")
            && html.contains("Players never see these notes.")
    })
    .await;
    interact(&mut dom, "support-claim", None);
    settle(&mut dom, "the claimed thread", |html| {
        !html.contains("support-claim") && !html.contains("Claim the conversation")
    })
    .await;
    interact(&mut dom, "support-reply", Some("Which\nworld?"));
    interact(&mut dom, "support-reply-send", None);
    settle(&mut dom, "the queued answer", |html| {
        html.contains("Which world?") && html.contains("Waiting for the player")
    })
    .await;
    interact(&mut dom, "support-note", Some("Known problem"));
    interact(&mut dom, "support-note-add", None);
    settle(&mut dom, "the note", |html| !html.contains("No notes yet.")).await;
    interact(&mut dom, "support-close", None);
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
