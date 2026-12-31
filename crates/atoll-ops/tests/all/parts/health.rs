//! A part that cannot run costs the network nothing but itself.
use super::*;

async fn read(n: &Network, name: &str, input: Value) -> Value {
    let call = Call {
        input,
        ..Default::default()
    };
    let result = n.registry.dispatch(&n.ctx.fresh(), name, call).await;
    result.unwrap()
}

async fn problems(n: &Network) -> BTreeMap<String, String> {
    let list = read(n, "part.list", json!({})).await;
    let parts = list["items"].as_array().unwrap().iter();
    parts
        .filter_map(|part| {
            let text = part["problem"].as_str()?.to_owned();
            Some((part["id"].as_str().unwrap().to_owned(), text))
        })
        .collect()
}

/// Lose one file of a part, as after an incomplete backup.
fn damage(n: &Network, bytes: &[u8]) {
    let hash = BlobId::digest(bytes).to_string();
    let blob = n.dir.path().join("blobs").join(&hash[..2]).join(&hash[2..]);
    std::fs::remove_file(blob).unwrap();
}

fn base() -> Files {
    let mut files = words("base", "");
    files.insert("en.json".into(), br#"{"hello":"Base"}"#.to_vec());
    files
}

#[tokio::test]
async fn a_damaged_part_stays_out_with_its_consumers_and_can_be_switched_off() {
    let password = OperationId::generate().to_string();
    let mut n = Network::provision(tempfile::tempdir().unwrap(), &password);
    let base = base();
    let consumer = words("consumer", r#"require = [{id="test.base",version="^1"}]"#);
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/parts/beacon-quests");
    let quests = atoll_part::read_folder(&path).unwrap();
    for files in [&base, &consumer, &quests] {
        n.change("part.install", n.upload(files)).await.unwrap();
    }
    n.next_request();
    damage(&n, &base["en.json"]);

    let set = active(&n.store, n.network).unwrap();
    let running: Vec<_> = set.parts().map(|part| part.manifest.id.as_str()).collect();
    assert_eq!(running, ["trail.beacon_quests"]);
    let catalog = n.registry.catalog(&n.ctx).unwrap();
    let names: Vec<_> = catalog
        .descriptors()
        .iter()
        .map(|op| op.name.to_owned())
        .collect();
    for name in ["part.install", "trail.participation"] {
        assert!(names.iter().any(|known| known == name), "{name}");
    }
    drop(catalog);
    let found = problems(&n).await;
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(
        found["test.base"].contains("Restore it from a backup"),
        "{found:?}"
    );
    assert!(
        found["test.consumer"].contains("needs test.base"),
        "{found:?}"
    );
    let detail = read(&n, "part.inspect", json!({"id":"test.base"})).await;
    assert_eq!(detail["problem"], found["test.base"]);

    // What has to wait says for which part, and what helps.
    let extra = n.upload(&words("extra", ""));
    let plan = n.plan("part.install", &extra).await;
    let reason = &plan.impact.warnings[0];
    assert!(reason.starts_with("test.base does not run and is in the way"));
    for text in [reason, &found["test.base"]] {
        assert!(text.to_lowercase().contains("update exactly this part"));
        assert!(text.contains("switch it off"), "{text}");
    }

    // The broken part holds up neither its consumer nor its own way out.
    for id in ["test.consumer", "test.base"] {
        n.change("part.disable", json!({"id":id})).await.unwrap();
    }
    assert!(problems(&n).await.is_empty());
    assert_eq!(active(&n.store, n.network).unwrap().parts().count(), 1);
    let plan = n.plan("part.enable", &json!({"id":"test.base"})).await;
    let reason = &plan.impact.warnings[0];
    assert!(reason.ends_with("or update exactly this part"), "{reason}");
    n.change(
        "part.update",
        json!({"id":"test.base","upload":n.upload(&base)["upload"]}),
    )
    .await
    .unwrap();
    for id in ["test.base", "test.consumer"] {
        n.change("part.enable", json!({"id":id})).await.unwrap();
    }
    assert_eq!(active(&n.store, n.network).unwrap().parts().count(), 3);
}

#[tokio::test]
async fn updating_exactly_the_broken_part_brings_it_back_with_its_consumers() {
    use atoll_kraken::Kraken;
    use atoll_pack::parts::PartAssets;

    let n = Network::new();
    let (base, book) = (base(), book());
    let consumer = words("consumer", r#"require = [{id="test.base",version="^1"}]"#);
    for files in [&base, &consumer, &book] {
        n.change("part.install", n.upload(files)).await.unwrap();
    }
    let cms = Kraken::new(n.store.clone(), n.network);
    let chapter = |key: &str| {
        let key = format!("test:{key}").parse().unwrap();
        cms.create(key, "test.chapter", 1, json!({"title":"Harbour"}))
    };
    let pack = || {
        n.store
            .read(|tx| PartAssets::active(tx, n.network))
            .unwrap()
    };
    let before = pack();
    assert_eq!(before.len(), 1);
    let repair = |id: &str, files: &Files| {
        let input = json!({"id":id,"upload":n.upload(files)["upload"]});
        n.change("part.update", input)
    };
    let left = async || problems(&n).await.into_keys().collect::<Vec<_>>();
    damage(&n, &base["en.json"]);
    damage(&n, &book["en.json"]);
    assert_eq!(left().await, ["test.base", "test.book", "test.consumer"]);

    // Each can be repaired without the other. The one that waits keeps its
    // types and its pack files.
    repair("test.base", &base).await.unwrap();
    assert_eq!(left().await, ["test.book"]);
    assert_eq!(pack(), before);
    chapter("first").unwrap();

    // A second problem behind the first does not hold up its repair.
    damage(&n, &base["en.json"]);
    damage(&n, &consumer["en.json"]);
    let input = json!({"id":"test.base","upload":n.upload(&base)["upload"]});
    let plan = n.plan("part.update", &input).await;
    let affected = plan.impact.changes["affected"].to_string();
    assert!(
        affected.contains("test.consumer does not run"),
        "{affected}"
    );
    repair("test.base", &base).await.unwrap();
    assert_eq!(left().await, ["test.book", "test.consumer"]);
    repair("test.consumer", &consumer).await.unwrap();
    repair("test.book", &book).await.unwrap();
    assert!(left().await.is_empty());
    assert_eq!(active(&n.store, n.network).unwrap().parts().count(), 3);
    assert_eq!(pack(), before);
    chapter("second").unwrap();
}
