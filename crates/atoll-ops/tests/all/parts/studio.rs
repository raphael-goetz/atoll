//! What Studio gets of the installed parts, and the way back into them.
use atoll_part::ActiveSet;

use super::*;

const PART: &str = "trail.beacon_quests";
const ADVANCE: &str = "trail.advance";
const FILE: &str = "recipes/advance.json";

fn quests() -> Files {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/parts/beacon-quests");
    atoll_part::read_folder(&path).unwrap()
}

fn document(files: &Files) -> Value {
    serde_json::from_slice(&files[FILE]).unwrap()
}

async fn read(n: &Network, ctx: &Context, name: &str, input: Value) -> Result<Value, ApiError> {
    let call = Call {
        input,
        ..Default::default()
    };
    n.registry.dispatch(&ctx.fresh(), name, call).await
}

async fn list(n: &Network, ctx: &Context) -> Value {
    read(n, ctx, "part.studio.list", json!({})).await.unwrap()
}

fn page<'a>(list: &'a Value, address: &str) -> Option<&'a Value> {
    list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["address"] == address)
}

fn uses(set: &ActiveSet, step: usize) -> String {
    set.part(PART).unwrap().documents.recipes[ADVANCE].steps[step]
        .uses
        .clone()
}

#[tokio::test]
async fn each_person_gets_the_pages_and_controls_that_are_open_to_them() {
    let password = OperationId::generate().to_string();
    let mut n = Network::provision(tempfile::tempdir().unwrap(), &password);
    let empty = json!({"generation":0,"items":[]});
    assert_eq!(list(&n, &n.ctx).await, empty);
    n.change("part.install", n.upload(&quests())).await.unwrap();
    n.next_request();

    let all = list(&n, &n.ctx).await;
    assert_eq!(all["generation"], 1);
    let quests = page(&all, "quests").unwrap();
    assert_eq!(quests["kind"], "page");
    for item in all["items"].as_array().unwrap() {
        assert_eq!(item["part"], PART);
    }
    assert_eq!(quests["title"], "Beacon quests");
    assert_eq!(quests["area"], "content");
    assert_eq!(quests["operations"].as_array().unwrap().len(), 10);
    // The names in a picker come from reads that the page does not declare.
    let form = page(&all, "quest_form").unwrap()["operations"].to_string();
    assert!(form.contains("kraken.entry.search") && form.contains("kraken.draft.diff"));
    let help = page(&all, "quest_help").unwrap()["operations"].to_string();
    for name in ["trail.reset", "player.list", "player.lookup"] {
        assert!(help.contains(name) && !form.contains(name), "{name}");
    }
    let recipes = |list: &Value| {
        let items = list["items"].as_array().unwrap().iter();
        items
            .filter(|item| item["kind"] == "recipe")
            .map(|item| (item["recipe"].clone(), item["title"].clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(recipes(&all).len(), 5);
    // What a click can send and what a menu can show, for whoever builds them.
    let offered = |list: &Value| [list["words"].clone(), list["lists"].clone()];
    let offers = offered(&all);
    assert_eq!(offers[0].as_array().unwrap().len(), 3);
    assert!(offers[0].as_array().unwrap().contains(&json!({
        "word":"accept", "label":"Accept a quest", "entry":"trail.quest"
    })));
    assert_eq!(
        offers[1],
        json!([{"list":"trail.quest_list","title":"Quests","command":"quests","on":true}])
    );
    assert!(recipes(&all).contains(&(json!("trail.turn_in"), json!("Turn in"))));

    let viewer = n.colleague(&password, "viewer", "viewer").await.unwrap();
    let nothing = json!({"generation":1,"items":[]});
    assert_eq!(list(&n, &viewer).await, nothing);
    for target in [
        json!({"generation":1,"address":"quests"}),
        json!({"generation":1,"address":"nowhere"}),
    ] {
        let error = read(&n, &viewer, "part.studio.get", target).await;
        assert_eq!(error.unwrap_err().code, ErrorCode::NotFound);
    }

    // A developer writes content, but does not publish it. The numbers about
    // players belong to a right of the part, and recipes to administrators.
    let writer = n.colleague(&password, "writer", "developer").await.unwrap();
    let own = list(&n, &writer).await;
    assert!(recipes(&own).is_empty());
    assert_eq!(offered(&own), offers);
    assert!(page(&own, "quest_help").is_none());
    let operations = page(&own, "quests").unwrap()["operations"].to_string();
    assert!(operations.contains("kraken.entry.search"));
    assert!(operations.contains("kraken.review.request"));
    assert!(!operations.contains("trail.participation"));
    assert!(!operations.contains("kraken.release.publish"));
    let target = json!({"generation":1,"address":"quests"});
    let shown = read(&n, &writer, "part.studio.get", target.clone())
        .await
        .unwrap();
    let reads = shown["page"]["reads"].as_object().unwrap();
    assert!(reads.contains_key("entries") && !reads.contains_key("progress"));
    let text = shown.to_string();
    assert!(!text.contains("trail.participation") && !text.contains("kraken.release.publish"));
    let recipe = json!({"generation":1,"recipe":ADVANCE});
    let error = read(&n, &writer, "part.studio.get", recipe).await;
    assert_eq!(error.unwrap_err().code, ErrorCode::Forbidden);
    let save =
        json!({"id":PART,"recipe":ADVANCE,"generation":1,"document":document(&self::quests())});
    let error = read(&n, &writer, "part.recipe.save", save).await;
    assert_eq!(error.unwrap_err().code, ErrorCode::Forbidden);

    // A form comes with the exact schema of the type that it edits.
    let form = json!({"generation":1,"address":"quest_form"});
    let form = read(&n, &writer, "part.studio.get", form).await.unwrap();
    assert_eq!(form["page"]["address"], "quest_form");
    assert_eq!(form["owner"], PART);
    let schema = &form["definitions"]["trail.quest"];
    assert_eq!(schema["references"]["/steps/*/map"], "atoll.map");

    // Nobody mixes two generations, not even for a page that is the same.
    n.change("part.disable", json!({"id":PART})).await.unwrap();
    assert_eq!(list(&n, &n.ctx).await, json!({"generation":2,"items":[]}));
    let error = read(&n, &n.ctx, "part.studio.get", target).await;
    assert_eq!(error.unwrap_err().code, ErrorCode::Conflict);
}

#[tokio::test]
async fn a_command_that_is_off_stays_off_after_an_update() {
    let n = Network::new();
    let mut files = quests();
    let set = || {
        let read = n.store.read(|tx| tx.get(parts::SETS, &n.network));
        read.unwrap().unwrap().value
    };
    let plan = n.plan("part.install", &n.upload(&files)).await;
    let added = plan.impact.changes["added"].to_string();
    assert!(added.contains("command /quests"), "{added}");
    n.change("part.install", n.upload(&files)).await.unwrap();
    assert_eq!(set().commands()["quests"], "trail.quest_list");
    assert!(set().hears("trail.quest", "accept") && !set().hears("trail.quest", "accpet"));

    let op = "part.command.set";
    let switch = |list: &str, on: bool| json!({"id":PART,"list":list,"on":on});
    let plan = n.plan(op, &switch("trail.quest_list", false)).await;
    let changed = plan.impact.changes["changed"].to_string();
    assert!(changed.contains("/quests to off"), "{changed}");
    n.change(op, switch("trail.quest_list", false))
        .await
        .unwrap();
    assert!(set().commands().is_empty());
    // A menu still shows the list.
    assert_eq!(set().list("trail.quest_list").unwrap().title, "Quests");
    for refused in [
        switch("trail.quest_list", false),
        switch("trail.other", true),
    ] {
        n.refused_plan(op, refused).await;
    }

    version(&mut files, "1.1.0");
    let update = json!({"id":PART,"upload":n.upload(&files)["upload"]});
    n.change("part.update", update).await.unwrap();
    assert!(set().commands().is_empty());
    n.change(op, switch("trail.quest_list", true))
        .await
        .unwrap();
    assert_eq!(set().commands().len(), 1);
    n.change("part.disable", json!({"id":PART})).await.unwrap();
    assert!(set().commands().is_empty() && !set().hears("trail.quest", "accept"));
}

#[tokio::test]
async fn a_recipe_of_your_own_survives_an_update_and_can_be_undone() {
    let n = Network::new();
    let mut files = quests();
    n.change("part.install", n.upload(&files)).await.unwrap();
    let get = |generation: u64| {
        let input = json!({"generation":generation,"recipe":ADVANCE});
        read(&n, &n.ctx, "part.studio.get", input)
    };
    let supplied = document(&files);
    let shown = get(1).await.unwrap();
    assert_eq!(shown["owner"], PART);
    assert_eq!(shown["saved"], supplied);
    assert_eq!(shown["original"], supplied);
    // Steps with the same ports can take each other's place.
    let ports = shown["signatures"].as_object().unwrap();
    assert_eq!(ports["trail.qualify"], ports["trail.quests.qualify"]);
    assert!(ports.contains_key("trail.quests.advance"));
    assert!(!ports.contains_key("trail.quests.participation"));
    assert!(
        shown["labels"]["atoll.round.confirmed"]
            .as_str()
            .unwrap()
            .starts_with("When")
    );

    let op = "part.recipe.save";
    let save = |generation: u64, document: &Value| json!({"id":PART,"recipe":ADVANCE,"generation":generation,"document":document});
    let error = n.refused_plan(op, save(1, &supplied)).await;
    assert!(error.message.contains("saved like this already"), "{error}");
    let mut own = supplied.clone();
    own["steps"][0]["uses"] = json!("trail.quests.qualify");
    let plan = n.plan(op, &save(1, &own)).await;
    let changes = &plan.impact.changes;
    assert_eq!(changes["generation"], 1);
    assert_eq!(
        changes["changed"],
        json!(["trail.advance step win uses trail.quests.qualify"])
    );
    assert_eq!(changes["blocked"], json!([]));
    assert_eq!(plan.impact.resources, [PART]);
    assert_eq!(plan.impact.recovery.len(), 1);
    n.change(op, save(1, &own)).await.unwrap();
    let set = active(&n.store, n.network).unwrap();
    assert_eq!(set.generation(), 2);
    assert_eq!(uses(&set, 0), "trail.quests.qualify");
    let shown = get(2).await.unwrap();
    assert_eq!(shown["saved"], own);
    assert_eq!(shown["original"], supplied);
    let input = json!({"id":PART});
    let detail = read(&n, &n.ctx, "part.inspect", input).await.unwrap();
    assert_eq!(detail["own_recipes"], json!([ADVANCE]));

    // Someone still has the first generation open.
    let error = n.refused_plan(op, save(1, &supplied)).await;
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(get(1).await.unwrap_err().code, ErrorCode::Conflict);

    // A broken recipe never becomes active, and neither does another start.
    let mut broken = own.clone();
    broken["connections"].as_array_mut().unwrap().remove(2);
    let plan = n.plan(op, &save(2, &broken)).await;
    let blocked = plan.impact.changes["blocked"].to_string();
    assert!(blocked.contains("Connect advance.eligible"), "{blocked}");
    let mut other = own.clone();
    other["on"]["event"] = json!("atoll.interaction.accepted");
    let plan = n.plan(op, &save(2, &other)).await;
    let blocked = plan.impact.changes["blocked"].to_string();
    assert!(blocked.contains("belong to the part"), "{blocked}");
    assert!(n.change(op, save(2, &broken)).await.is_err());
    assert_eq!(n.generation(), 2);

    // The next version moves the step. The own implementation moves along.
    let update = |files: &Files| json!({"id":PART,"upload":n.upload(files)["upload"]});
    version(&mut files, "1.1.0");
    let mut next = supplied.clone();
    next["steps"].as_array_mut().unwrap().reverse();
    files.insert(FILE.into(), next.to_string().into_bytes());
    let plan = n.plan("part.update", &update(&files)).await;
    let changed = plan.impact.changes["changed"].to_string();
    assert!(
        changed.contains("trail.advance keeps your changes"),
        "{changed}"
    );
    n.change("part.update", update(&files)).await.unwrap();
    let set = active(&n.store, n.network).unwrap();
    assert_eq!(uses(&set, 0), "trail.quests.advance");
    assert_eq!(uses(&set, 1), "trail.quests.qualify");
    let shown = get(3).await.unwrap();
    assert_eq!(shown["original"], next);

    // Both sides changed one step now. Nobody guesses which one is right.
    let header = std::str::from_utf8(&files["part.toml"])
        .unwrap()
        .replacen("1.1.0", "1.2.0", 1)
        .replacen(
            "provide = [",
            "provide = [\n{kind='recipe',id='trail.other',file='other.json'},",
            1,
        );
    files.insert("part.toml".into(), header.into_bytes());
    files.insert("other.json".into(), files["recipes/qualify.json"].clone());
    let mut theirs = next.clone();
    theirs["steps"][1]["uses"] = json!("trail.other");
    files.insert(FILE.into(), theirs.to_string().into_bytes());
    let plan = n.plan("part.update", &update(&files)).await;
    let blocked = plan.impact.changes["blocked"].to_string();
    assert!(blocked.contains("The part also changed win"), "{blocked}");
    assert!(n.change("part.update", update(&files)).await.is_err());

    // The original comes back, together with every other way to change it.
    let choice = json!({"id":PART,"recipe":ADVANCE,"step":"win","with":"trail.qualify"});
    n.change("part.replace", choice).await.unwrap();
    assert_eq!(get(4).await.unwrap()["saved"], next);
    n.change(op, save(4, &own)).await.unwrap();
    n.change(op, save(5, &next)).await.unwrap();
    let shown = get(6).await.unwrap();
    assert_eq!(shown["saved"], shown["original"]);
    n.change("part.update", update(&files)).await.unwrap();
    let set = active(&n.store, n.network).unwrap();
    assert_eq!(uses(&set, 1), "trail.other");
}

/// A change of Atoll can take away a step that an own version uses. Nobody
/// reviews that, so write it like this.
fn outdate(n: &Network) {
    use atoll_store::parts;
    let change = |tx: &mut WriteTx| {
        let row = tx.get(parts::SETS, &n.network)?.unwrap();
        let mut set = row.value;
        set.generation += 1;
        let part = set.parts.get_mut(PART).unwrap();
        part.recipes.get_mut(ADVANCE).unwrap()["steps"][1]["uses"] = json!("trail.gone");
        parts::save(tx, n.network, &set, row.version)
    };
    n.store.write(change).unwrap();
}

#[tokio::test]
async fn the_recipes_of_the_folder_come_back_while_the_part_does_not_run() {
    let n = Network::new();
    let files = quests();
    n.change("part.install", n.upload(&files)).await.unwrap();
    let mut own = document(&files);
    own["steps"][0]["uses"] = json!("trail.quests.qualify");
    let save = |generation: u64| json!({"id":PART,"recipe":ADVANCE,"generation":generation,"document":own});
    n.change("part.recipe.save", save(1)).await.unwrap();
    let choice = json!({"id":PART,"recipe":ADVANCE,"step":"win","with":"trail.qualify"});
    n.change("part.replace", choice).await.unwrap();
    outdate(&n);
    assert!(active(&n.store, n.network).unwrap().part(PART).is_none());

    // The review says what is lost and what runs from now on.
    let (op, input) = ("part.recipe.reset", json!({"id":PART}));
    let plan = n.plan(op, &input).await;
    let changes = &plan.impact.changes;
    assert_eq!(changes["blocked"], json!([]));
    assert_eq!(
        changes["notices"],
        json!(["Your version of trail.advance is deleted, and Atoll keeps no copy."])
    );
    assert_eq!(
        changes["changed"],
        json!([
            "trail.advance step win uses trail.qualify",
            "trail.advance step advance uses trail.quests.advance",
            "Reset trail.advance step win"
        ])
    );
    assert!(plan.impact.recovery.is_empty());
    n.change(op, input.clone()).await.unwrap();
    let set = active(&n.store, n.network).unwrap();
    assert_eq!(uses(&set, 0), "trail.qualify");
    let detail = read(&n, &n.ctx, "part.inspect", input.clone())
        .await
        .unwrap();
    assert_eq!(
        [&detail["own_recipes"], &detail["replacements"]],
        [&json!([]), &json!([])]
    );
    let error = n.refused_plan(op, input.clone()).await;
    assert!(error.message.contains("that it came with"), "{error}");

    // A lost file is another problem. It stays, and does not keep the own
    // version in the way of the update that brings the file back.
    n.change("part.recipe.save", save(5)).await.unwrap();
    outdate(&n);
    super::health::damage(&n, &files["texts/en.json"]);
    let plan = n.plan(op, &input).await;
    let changes = &plan.impact.changes;
    assert_eq!(changes["blocked"], json!([]));
    let notices = changes["notices"].to_string();
    assert!(notices.contains("does not run"), "{notices}");
    n.change(op, input).await.unwrap();
    let update = json!({"id":PART,"upload":n.upload(&files)["upload"]});
    n.change("part.update", update).await.unwrap();
    let set = active(&n.store, n.network).unwrap();
    assert_eq!(uses(&set, 0), "trail.qualify");
}

/// Two parts. The second one puts its own recipe into a step of the first.
fn filled() -> [Files; 2] {
    let message = |text: &str| {
        json!({"version":1,"inputs":{},"outputs":{},"connections":[],
            "steps":[{"id":"show","uses":"atoll.notify","constants":{"message":text}}]})
    };
    let outer = json!({"version":1,"inputs":{},"outputs":{},"connections":[],"steps":[
        {"id":"greet","uses":"demo.greeting"}, {"id":"part","uses":"demo.farewell"}
    ]});
    let base = r#"
format=1
id="demo.base"
version="1.0.0"
host="^1"
rights=["messages.send"]
provide=[
    {kind="recipe",id="demo.outer",file="outer.json"},
    {kind="recipe",id="demo.greeting",file="greeting.json"},
    {kind="recipe",id="demo.farewell",file="farewell.json"}
]
"#;
    let client = r#"
format=1
id="demo.client"
version="1.0.0"
host="^1"
rights=["messages.send"]
require=[{id="demo.base",version="^1"}]
provide=[{kind="recipe",id="demo.loud",file="loud.json"}]
replace=[{recipe="demo.outer",step="greet",with="demo.loud"}]
"#;
    let files = |rows: &[(&str, String)]| -> Files {
        let rows = rows.iter();
        rows.map(|(name, text)| ((*name).to_owned(), text.clone().into_bytes()))
            .collect()
    };
    [
        files(&[
            ("part.toml", base.into()),
            ("outer.json", outer.to_string()),
            ("greeting.json", message("Hello").to_string()),
            ("farewell.json", message("Goodbye").to_string()),
        ]),
        files(&[
            ("part.toml", client.into()),
            ("loud.json", message("HELLO").to_string()),
        ]),
    ]
}

#[tokio::test]
async fn a_step_that_another_folder_fills_stays_with_that_folder() {
    let n = Network::new();
    let [base, client] = filled();
    let supplied: Value = serde_json::from_slice(&base["outer.json"]).unwrap();
    n.change("part.install", n.upload(&base)).await.unwrap();
    n.change("part.install", n.upload(&client)).await.unwrap();
    let get = |generation: u64| {
        let input = json!({"generation":generation,"recipe":"demo.outer"});
        read(&n, &n.ctx, "part.studio.get", input)
    };
    let op = "part.recipe.save";
    let save = |generation: u64, document: &Value| json!({"id":"demo.base","recipe":"demo.outer","generation":generation,"document":document});

    // The recipe of the other part is as supplied here, with its ports.
    let shown = get(2).await.unwrap();
    assert_eq!(shown["original"], shown["saved"]);
    assert_eq!(shown["saved"]["steps"][0]["uses"], "demo.loud");
    assert!(shown["signatures"]["demo.loud"].is_object());

    let mut own = shown["saved"].clone();
    own["steps"][0]["uses"] = json!("demo.farewell");
    let plan = n.plan(op, &save(2, &own)).await;
    let blocked = plan.impact.changes["blocked"].to_string();
    assert!(blocked.contains("demo.client puts demo.loud"), "{blocked}");

    let mut own = shown["saved"].clone();
    own["steps"][1]["uses"] = json!("demo.greeting");
    n.change(op, save(2, &own)).await.unwrap();
    assert_eq!(get(3).await.unwrap()["saved"], own);
    let remove = json!({"id":"demo.client","data":"keep"});
    n.change("part.remove", remove).await.unwrap();
    // Its step falls back to the supplied one. The own change stays.
    let mut expected = supplied;
    expected["steps"][1]["uses"] = json!("demo.greeting");
    assert_eq!(get(4).await.unwrap()["saved"], expected);
}
