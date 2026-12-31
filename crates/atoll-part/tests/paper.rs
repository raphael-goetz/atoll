//! Five author folders at the point where a team can check its design
//! before writing a component. Every description is an ordinary file.

#![cfg(test)]
#![cfg(unix)]

use std::{fs, path::Path};

use atoll_part::{check, check_draft};
use serde_json::{Value, json};
use tempfile::TempDir;

fn folder(id: &str, body: &str, files: &[(&str, Value)]) -> TempDir {
    let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let manifest = format!("format=1\nversion='1.0.0'\nhost='^1'\nid='{id}'\n{body}");
    fs::write(dir.path().join("part.toml"), manifest).unwrap();
    for (name, value) in files {
        write(dir.path(), name, value);
    }
    dir
}

fn write(root: &Path, name: &str, value: &Value) {
    fs::write(root.join(name), serde_json::to_vec_pretty(value).unwrap()).unwrap();
}

fn schema(fields: &[(&str, &str)]) -> Value {
    let mut object =
        json!({"type":"object","additionalProperties":false,"properties":{},"required":[]});
    for &(name, kind) in fields {
        object["properties"][name] = json!({"type":kind});
        object["required"].as_array_mut().unwrap().push(json!(name));
    }
    object
}

fn definition(fields: &[(&str, &str)]) -> Value {
    json!({"version":1,"json_schema":schema(fields)})
}

fn operation(uses: &str, right: &str, risk: &str, input: Value, output: Value) -> Value {
    json!({"version":1,"summary":"Manage the selected entry","uses":uses,"right":right,
        "risk":risk,"input":input,"output":output})
}

fn on(event: &str, uses: &str, ports: &[(&str, &str)]) -> Value {
    let mut recipe = json!({
        "version":1,"on":{"event":event,"version":1},
        "inputs":{"event":"atoll.delivery"},"outputs":{},"steps":[{"id":"run","uses":uses}],
        "connections":[{"id":"event","from":"input.event","to":"run.event"}]
    });
    if event == atoll_part::CLICK {
        recipe["on"]["word"] = json!(uses.rsplit('.').next());
    }
    for &(name, ty) in ports {
        recipe["inputs"][name] = json!(ty);
        recipe["connections"].as_array_mut().unwrap().push(json!({
            "id":name,"from":format!("input.{name}"),"to":format!("run.{name}")
        }));
    }
    recipe
}

#[test]
fn a_sale_uses_the_accepted_price_and_a_refund_names_the_original_order() {
    let mut order = definition(&[
        ("buyer", "string"),
        ("receipt", "string"),
        ("refunded", "boolean"),
    ]);
    order["players"] = json!(["/buyer"]);
    let shop = folder(
        "team.shop",
        r#"
rights=["content.read","interactions.read","money.move","shop.refund"]
words=[{name="buy",label="Buy an offer",entry="shop.offer"}]
provide=[
  {kind="type",id="shop.offer",file="offer.json"},
  {kind="state",id="shop.order",key=[{name="order",kind="text"}],retention_days=365,file="order.json"},
  {kind="state",id="shop.till",key=[],retention_days=365,file="till.json"},
  {kind="service",id="shop.run",file="shop.wasm",definitions=["shop.offer"],functions={
    buy={inputs={event="atoll.delivery",order="atoll.text",offer="shop.offer"},
      reads={sale={state="shop.order",key={order="order"}},till={state="shop.till",key={}}},
      accounts={buyer="caller",merchant="till"},effects=["atoll.change","atoll.transfer"]},
    refund={inputs={order="atoll.text",reason="atoll.text"},reads={sale={state="shop.order",key={order="order"}}},effects=["atoll.change","atoll.reverse"]}
  }},
  {kind="recipe",id="shop.buy",file="buy.json"},
  {kind="operation",id="shop.refund",file="refund.json"},
  {kind="page",id="shop.sales",file="page.json"}
]
"#,
        &[
            (
                "offer.json",
                definition(&[
                    ("price", "integer"),
                    ("currency", "string"),
                    ("ends", "integer"),
                ]),
            ),
            ("order.json", order),
            ("till.json", definition(&[("sales", "integer")])),
            (
                "buy.json",
                on(
                    "atoll.interaction.accepted",
                    "shop.run.buy",
                    &[("order", "atoll.text"), ("offer", "shop.offer")],
                ),
            ),
            (
                "refund.json",
                operation(
                    "shop.run.refund",
                    "shop.refund",
                    "write",
                    schema(&[("order", "string"), ("reason", "string")]),
                    schema(&[]),
                ),
            ),
            (
                "page.json",
                json!({
                    "version":1,"title":"Refund a sale","address":"sales","reads":{},"blocks":[
                        {"id":"details","label":"Original sale","widget":{"kind":"operation_form","operation":"shop.refund",
                          "fields":[{"path":"/order","label":"Order"},{"path":"/reason","label":"Reason"}]}},
                        {"id":"refund","label":"Request refund","widget":{"kind":"action","primary":true,
                          "call":{"operation":"shop.refund","arguments":{"order":"details.order","reason":"details.reason"}}}}
                    ]
                }),
            ),
        ],
    );
    let draft = check_draft(shop.path(), &[]).unwrap();
    assert_eq!(
        draft.documents.definitions["shop.order"].players,
        ["/buyer"]
    );
    assert!(
        check(shop.path())
            .unwrap_err()
            .iter()
            .any(|e| e.file == "shop.wasm" || e.message.contains("shop.wasm"))
    );
    let manifest = shop.path().join("part.toml");
    let body = fs::read_to_string(&manifest).unwrap();
    fs::write(manifest, body.replace("money.move", "shop.read")).unwrap();
    assert!(check_draft(shop.path(), &[]).is_err());
}

#[test]
fn a_wardrobe_can_ask_about_one_quest_without_access_to_the_players_progress() {
    let quests = folder(
        "trail.quests",
        r#"
rights=["trail.finished.read"]
provide=[
  {kind="type",id="trail.quest",file="quest.json"},
  {kind="state",id="trail.progress",file="progress.json",retention_days=90,key=[
    {name="quest",kind="entry",definition="trail.quest"},{name="player",kind="player"}
  ]},
  {kind="fact",id="trail.finished",file="finished.json"}
]
"#,
        &[
            ("quest.json", definition(&[("title", "string")])),
            ("progress.json", definition(&[("done", "boolean")])),
            (
                "finished.json",
                json!({"version":1,"state":"trail.progress","field":"/done","right":"trail.finished.read"}),
            ),
        ],
    );
    let provider = check_draft(quests.path(), &[]).unwrap();
    let mut look = definition(&[("quest", "string"), ("asset", "string")]);
    look["references"] = json!({"/quest":"trail.quest","/asset":"atoll.item"});
    let wardrobe = folder(
        "team.wardrobe",
        r#"
rights=["trail.finished.read","content.read","wear.write"]
require=[{id="trail.quests",version="^1"}]
provide=[
  {kind="type",id="wear.look",file="look.json"},
  {kind="state",id="wear.closet",file="closet.json",retention_days=365,key=[{name="owner",kind="player"}]},
  {kind="service",id="wear.run",file="wear.wasm",definitions=["wear.look","trail.quest"],functions={
    equip={inputs={quest="trail.quest",look="wear.look"},reads={closet={state="wear.closet",key={owner="caller"}}},
      facts={earned={fact="trail.finished",key={quest="quest",player="caller"}}},effects=["atoll.change"]}
  }},
  {kind="operation",id="wear.equip",file="equip.json"},
  {kind="recipe",id="wear.eligible",file="eligible.json"},
  {kind="page",id="wear.page",file="page.json"}
]
"#,
        &[
            ("look.json", look),
            ("closet.json", definition(&[("hat", "string")])),
            (
                "equip.json",
                operation(
                    "wear.run.equip",
                    "wear.write",
                    "write",
                    schema(&[("quest", "string"), ("look", "string")]),
                    schema(&[]),
                ),
            ),
            (
                "eligible.json",
                json!({
                    "version":1,"inputs":{"quest":"trail.quest","player":"atoll.player"},"outputs":{"unlocked":"atoll.boolean"},
                    "steps":[{"id":"done","uses":"trail.finished"}],"connections":[
                        {"id":"player","from":"input.player","to":"done.player"},
                        {"id":"quest","from":"input.quest","to":"done.quest"},
                        {"id":"result","from":"done.value","to":"output.unlocked"}
                    ]
                }),
            ),
            (
                "page.json",
                json!({
                    "version":1,"address":"wardrobe","title":"Wardrobe","reads":{},
                    "blocks":[{"id":"wear","label":"Equip this look","widget":{"kind":"action",
                        "call":{"operation":"wear.equip","arguments":{"look":"selection.id","quest":"selection.quest"}}}}]
                }),
            ),
        ],
    );
    assert!(check_draft(wardrobe.path(), &[]).is_err());
    let draft = check_draft(wardrobe.path(), &[provider]).unwrap();
    assert!(!draft.documents.definitions.contains_key("trail.progress"));
}

#[test]
fn a_season_uses_one_deadline_for_scoring_and_wakes_to_close_offline() {
    let rules = definition(&[
        ("starts", "integer"),
        ("ends", "integer"),
        ("game", "string"),
    ]);
    let season = folder(
        "team.season",
        r#"
rights=["content.read","players.read","season.read","clock.schedule","rewards.settle"]
provide=[
  {kind="type",id="season.rules",file="rules.json"},
  {kind="state",id="season.board",file="board.json",retention_days=730,key=[
    {name="season",kind="entry",definition="season.rules"},{name="player",kind="player"}
  ]},
  {kind="state",id="season.status",file="status.json",retention_days=730,key=[{name="season",kind="entry",definition="season.rules"}]},
  {kind="service",id="season.run",file="season.wasm",definitions=["season.rules","atoll.reward"],functions={
    schedule={inputs={event="atoll.delivery"},reads={season={state="season.status",key={season="event.entry"}}},effects=["atoll.wake"]},
    score={inputs={event="atoll.delivery",season="season.rules"},
      reads={score={state="season.board",key={season="season",player="subject"},cutoff={entry="season",field="/ends"}}},
      effects=["atoll.change"]},
    close={inputs={event="atoll.delivery",season="season.rules"},reads={status={state="season.status",key={season="season"}}},
      effects=["atoll.change"]},
    award={inputs={season="season.rules",winner="atoll.player"},reads={status={state="season.status",key={season="season"}},
      standing={state="season.board",key={season="season",player="winner"}}},effects=["atoll.pay"]},
    results={inputs={season="season.rules"},outputs={best="atoll.number"},reads={leaders={state="season.board",key={season="season"},limit=100}}}
  }},
  {kind="recipe",id="season.schedule",file="schedule.json"},
  {kind="recipe",id="season.score",file="score.json"},
  {kind="recipe",id="season.close",file="close.json"},
  {kind="recipe",id="season.award",file="award.json"},
  {kind="operation",id="season.results",file="results.json"},
  {kind="page",id="season.archive",file="page.json"}
]
"#,
        &[
            ("rules.json", rules.clone()),
            ("board.json", definition(&[("points", "integer")])),
            ("status.json", definition(&[("closed", "boolean")])),
            (
                "schedule.json",
                on("atoll.entry.released", "season.run.schedule", &[]),
            ),
            (
                "score.json",
                on(
                    "atoll.round.confirmed",
                    "season.run.score",
                    &[("season", "season.rules")],
                ),
            ),
            (
                "close.json",
                on(
                    "atoll.clock.wake",
                    "season.run.close",
                    &[("season", "season.rules")],
                ),
            ),
            (
                "award.json",
                json!({
                    "version":1,"inputs":{"season":"season.rules","winner":"atoll.player"},"outputs":{},
                    "steps":[{"id":"pay","uses":"season.run.award"}],
                    "connections":[{"id":"season","from":"input.season","to":"pay.season"},
                        {"id":"winner","from":"input.winner","to":"pay.winner"}]
                }),
            ),
            (
                "results.json",
                operation(
                    "season.run.results",
                    "season.read",
                    "read",
                    schema(&[("season", "string")]),
                    schema(&[("best", "integer")]),
                ),
            ),
            (
                "page.json",
                json!({
                    "version":1,"address":"archive","title":"Standings","reads":{"board":{"operation":"season.results","arguments":{"season":"selection.id"}}},
                    "blocks":[{"id":"best","label":"Highest score on this page","widget":{"kind":"figure","read":"board","field":"best"}}]
                }),
            ),
        ],
    );
    check_draft(season.path(), &[]).unwrap();
    let mut broken = rules;
    broken["json_schema"]["properties"]["ends"]["type"] = json!("string");
    write(season.path(), "rules.json", &broken);
    assert!(check_draft(season.path(), &[]).is_err());
}

#[test]
fn an_escape_room_reuses_key_counter_and_lamp_steps_from_a_different_part() {
    let kit = folder(
        "team.puzzles",
        r#"
rights=["content.read"]
provide=[
  {kind="type",id="puzzle.rules",file="rules.json"},
  {kind="game",id="puzzle.kit",file="puzzle.wasm",settings="puzzle.rules",start="open",end="finish",
   capabilities=["atoll.capability.props","atoll.capability.blocks","atoll.capability.world_view","atoll.capability.timers"],
   functions={open={},finish={},key={outputs={turn="atoll.number"}},
      counter={inputs={turn="atoll.number",required="atoll.number"},outputs={ready="atoll.boolean"}},
      lamps={inputs={lit="atoll.boolean"}}}}
]
"#,
        &[(
            "rules.json",
            definition(&[
                ("keys", "integer"),
                ("lamps", "integer"),
                ("ticks", "integer"),
            ]),
        )],
    );
    let provider = check_draft(kit.path(), &[]).unwrap();
    let room = folder(
        "team.room",
        r#"
rights=["content.read"]
require=[{id="team.puzzles",version="^1"}]
provide=[
  {kind="recipe",id="room.round",file="round.json"},
  {kind="page",id="room.editor",file="editor.json"}
]
"#,
        &[
            (
                "round.json",
                json!({
                    "version":1,"scope":"match","settings":"puzzle.rules","inputs":{},"outputs":{},
                    "steps":[{"id":"key","uses":"puzzle.kit.key"},
                      {"id":"count","uses":"puzzle.kit.counter","constants":{"required":3}},
                      {"id":"lamps","uses":"puzzle.kit.lamps"}],
                    "connections":[{"id":"turn","from":"key.turn","to":"count.turn"},
                      {"id":"light","from":"count.ready","to":"lamps.lit"}]
                }),
            ),
            (
                "editor.json",
                json!({
                    "version":1,"title":"Escape room","address":"escape","area":"games","reads":{},
                    "blocks":[{"id":"rules","label":"Settings","widget":{"kind":"form","definition":"puzzle.rules",
                      "fields":[{"path":"/keys","label":"Keys"},{"path":"/ticks","label":"Time limit in ticks"}]}}]
                }),
            ),
        ],
    );
    let dependencies = [provider];
    let draft = check_draft(room.path(), &dependencies).unwrap();
    assert_eq!(draft.documents.recipes["room.round"].steps.len(), 3);
    let file = room.path().join("round.json");
    let round = fs::read_to_string(&file).unwrap();
    fs::write(file, round.replace("puzzle.kit.lamps", "puzzle.kit.lamp")).unwrap();
    assert!(
        check_draft(room.path(), &dependencies)
            .unwrap_err()
            .iter()
            .any(|e| e.file == "round.json")
    );
}

#[test]
fn a_guild_chest_reads_the_callers_leadership_even_when_the_page_selects_a_guild() {
    let mut transfer = operation(
        "guild.run.withdraw",
        "guild.write",
        "write",
        schema(&[("guild", "string"), ("amount", "integer")]),
        schema(&[]),
    );
    transfer["about"] = json!({"entry":"guild"});
    let guild = folder(
        "team.guild",
        r#"
rights=["content.read","interactions.read","guild.lead","guild.write","guild.read","money.move"]
words=[{name="join",label="Join a guild",entry="guild.policy"}]
provide=[
  {kind="type",id="guild.policy",file="policy.json"},
  {kind="state",id="guild.members",file="members.json",retention_days=365,key=[
    {name="guild",kind="entry",definition="guild.policy"},{name="member",kind="player"}
  ]},
  {kind="state",id="guild.chest",file="chest.json",retention_days=365,key=[{name="guild",kind="entry",definition="guild.policy"}]},
  {kind="fact",id="guild.leader",file="leader.json"},
  {kind="service",id="guild.run",file="guild.wasm",definitions=["guild.policy"],functions={
    join={inputs={event="atoll.delivery"},reads={membership={state="guild.members",key={guild="event.entry",member="subject"}}},
      effects=["atoll.change"]},
    roster={inputs={guild="guild.policy"},outputs={count="atoll.number"},reads={members={state="guild.members",key={guild="guild"},limit=50}}},
    withdraw={inputs={guild="guild.policy",amount="atoll.number"},reads={chest={state="guild.chest",key={guild="guild"}}},
      facts={leads={fact="guild.leader",key={guild="guild",member="caller"}}},accounts={funds="chest",leader="caller"},effects=["atoll.change","atoll.transfer"]}
  }},
  {kind="recipe",id="guild.join",file="join.json"},
  {kind="operation",id="guild.roster",file="roster.json"},
  {kind="operation",id="guild.transfer",file="transfer.json"},
  {kind="page",id="guild.leaders",file="page.json"}
]
"#,
        &[
            (
                "policy.json",
                definition(&[("withdrawal_limit", "integer")]),
            ),
            ("members.json", definition(&[("rank", "string")])),
            ("chest.json", definition(&[("paid", "integer")])),
            (
                "leader.json",
                json!({"version":1,"state":"guild.members","field":"/rank","equals":"leader","right":"guild.lead"}),
            ),
            (
                "join.json",
                on("atoll.interaction.accepted", "guild.run.join", &[]),
            ),
            (
                "roster.json",
                operation(
                    "guild.run.roster",
                    "guild.read",
                    "read",
                    schema(&[("guild", "string")]),
                    schema(&[("count", "integer")]),
                ),
            ),
            ("transfer.json", transfer.clone()),
            (
                "page.json",
                json!({
                    "version":1,"address":"guild","title":"Guild chest","reads":{"roster":{"operation":"guild.roster","arguments":{"guild":"selection.id"}}},
                    "blocks":[
                        {"id":"count","label":"Members on this page","widget":{"kind":"figure","read":"roster","field":"count"}},
                        {"id":"request","label":"Withdraw","widget":{"kind":"operation_form","operation":"guild.transfer","fields":[{"path":"/amount","label":"Coins"}]}},
                        {"id":"send","label":"Review withdrawal","widget":{"kind":"action","call":{"operation":"guild.transfer","arguments":{"guild":"selection.id","amount":"request.amount"}}}}
                    ]
                }),
            ),
        ],
    );
    check_draft(guild.path(), &[]).unwrap();
    // The service decides. The host has no condition of its own to offer yet.
    transfer["requires"] = json!({"fact":"guild.leader","key":{"guild":"guild","member":"caller"}});
    write(guild.path(), "transfer.json", &transfer);
    let errors = check_draft(guild.path(), &[]).unwrap_err();
    assert!(
        errors
            .iter()
            .any(|e| e.file == "transfer.json" && e.message.contains("not available yet")),
        "{errors:#?}"
    );
}
