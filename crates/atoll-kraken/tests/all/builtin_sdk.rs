//! Pinned presentation reads across publication, incompatible updates and restart.

#![cfg(feature = "client")]

use std::sync::Arc;

use atoll_kraken::{
    DraftEdit, Kraken,
    builtin::{BindingCatalog, Kind, MESSAGE, SIDEBAR, Scope, VERSION, Value, Values},
    client::{Boundary, Cache, Client, Compiler, View},
    distribution::{ClientMessage, ConsumerKind, Grant, Hub, Phase, Subscription},
};
use atoll_store::Store;
use atoll_types::{AccountId, NetworkId};
use serde_json::json;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn publish(cms: &Kraken, edits: &[DraftEdit]) -> TestResult<u64> {
    let author = AccountId::generate();
    let draft = cms.create_draft("dev", "Player notices", author)?;
    let draft = cms.save_draft(draft.id, draft.edit_version, edits)?;
    let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
    Ok(cms.publish(draft.id, candidate.digest, author)?.generation)
}

async fn activate(
    client: &mut Client,
    sub: &mut Subscription,
    generation: u64,
) -> TestResult<View> {
    for ack in client.receive(sub.next().await?).await? {
        sub.receive(ack).await?;
    }
    let (_, ack) = client.activate(
        generation,
        generation * 10,
        Boundary::Live,
        &Default::default(),
    )?;
    sub.receive(ack.ok_or("incomplete activation")?).await?;
    client.view().ok_or_else(|| "no active view".into())
}

#[tokio::test]
async fn pinned_notices_and_offline_cache_survive_rejected_bindings() -> TestResult {
    let dir = tempfile::tempdir()?;
    let network = NetworkId::generate();
    let cms = Kraken::new(Store::open(dir.path().join("control"))?, network);
    let mut catalog = BindingCatalog::default();
    catalog.register("points", Kind::Int, Scope::Viewer)?;
    cms.register_builtins(&catalog)?;
    let locales = json!({"network_default":"en", "required":["de","en"]});
    let text = |de: &str, en: &str| json!({"translations":{"de":de,"en":en},"packaged":en});
    let notice = |label: &str| {
        json!({
            "locales":locales, "placeholders":{"minutes":"int"},
            "text":text(&format!("<click:support>{label} für <minutes:int> Min. Antworten</click>"),
                        "<click:support>Muted for <minutes:int> min. Reply</click>")
        })
    };
    let message = cms.create("chat:notice".parse()?, MESSAGE, VERSION, notice("Stumm"))?;
    let sidebar = cms.create(
        "hub:status".parse()?,
        SIDEBAR,
        VERSION,
        json!({
            "locales":locales, "refresh_ticks":20, "title":text("Hafen", "Harbor"),
            "lines":[{"text":text("Hallo <player>", "Hello <player>")}]
        }),
    )?;
    let first = publish(
        &cms,
        &[
            DraftEdit::Pin(message.reference()),
            DraftEdit::Pin(sidebar.reference()),
        ],
    )?;

    let grant = Grant::new("hub", ConsumerKind::Server, "dev")
        .allow_schema(MESSAGE)
        .allow_schema(SIDEBAR);
    let hello = grant.hello();
    let projection = grant.projection(network, &hello)?;
    let path = dir.path().join("cache");
    let mut compiler = Compiler::default();
    compiler.register_builtins(&BindingCatalog::default())?;
    let compiler = Arc::new(compiler);
    let mut client = Client::open(
        Cache::open(&path)?,
        hello.clone(),
        projection,
        compiler.clone(),
    )
    .await?;
    let mut sub = Hub::new(cms.clone(), "dev", 10)?
        .subscribe(grant, client.hello())
        .await?;
    let pinned = activate(&mut client, &mut sub, first).await?;
    let values = Values::from([
        ("player".into(), Value::Text("Sailor".into())),
        ("minutes".into(), Value::Int(5)),
    ]);
    let board = pinned.sidebar(sidebar.id, "de_at", &values)?.unwrap();
    assert_eq!(board.title.plain, "Hafen");
    assert_eq!(board.lines[0].plain, "Hallo Sailor");
    let original = pinned.message(message.id, "de_at", &values)?;
    assert_eq!(original.plain, "Stumm für 5 Min. Antworten");
    assert_eq!(
        original.component["click_event"],
        json!({"action":"suggest_command", "command":"/support "})
    );

    let edited = cms.update(message.id, message.revision, VERSION, notice("Chatpause"))?;
    let second = publish(&cms, &[DraftEdit::Pin(edited.reference())])?;
    let live = activate(&mut client, &mut sub, second).await?;
    assert_eq!(live.revision(message.id), Some(edited.reference()));
    assert_eq!(
        live.message(message.id, "de", &values)?.plain,
        "Chatpause für 5 Min. Antworten"
    );
    assert_eq!(pinned.revision(message.id), Some(message.reference()));
    assert_eq!(pinned.message(message.id, "de", &values)?, original);

    // The publisher knows this binding, but the installed consumer does not.
    let mut payload = sidebar.payload;
    payload["lines"][0]["text"] = text("Punkte <points:int>", "Points <points:int>");
    let changed = cms.update(sidebar.id, sidebar.revision, VERSION, payload)?;
    publish(&cms, &[DraftEdit::Pin(changed.reference())])?;
    let replies = client.receive(sub.next().await?).await?;
    assert!(
        matches!(replies.last(), Some(ClientMessage::Ack(ack)) if matches!(ack.phase, Phase::Rejected(_)))
    );
    assert_eq!(client.view().unwrap().cursor(), live.cursor());
    drop(client);

    let offline = Client::open(Cache::open(path)?, hello, projection, compiler).await?;
    let recovered = offline.view().unwrap();
    assert_eq!(recovered.cursor(), live.cursor());
    assert_eq!(recovered.sidebar(sidebar.id, "de", &values)?, Some(board));
    Ok(())
}
