//! What players would get that they do not have yet. The entries of the
//! release they play are compared with the draft, never with the saved form
//! alone, because Content can change the same entries.
use std::collections::{BTreeMap, BTreeSet};

use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    form::{Form, Template},
    model::Game,
    rules,
};
use crate::{instances::read, kraken};

/// Reading a name takes one request for each entry. Later ones keep the words
/// of their key.
const NAMED: usize = 8;

/// The draft of a game at one moment.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Draft {
    pub id: String,
    pub version: u64,
    pub status: Value,
}

impl Draft {
    pub(super) async fn load(client: &Client, id: &str) -> Result<Self, ApiError> {
        let draft: Value = read(client, "kraken.draft.get", &json!({"draft_id":id})).await?;
        Ok(Self {
            id: id.into(),
            version: draft["edit_version"].as_u64().unwrap_or_default(),
            status: draft["status"].clone(),
        })
    }
}

/// Entry IDs of a draft with their pinned revisions, or none for a removal.
pub(super) type Pins = BTreeMap<String, Option<u64>>;

pub(super) async fn pins(client: &Client, draft: Option<&Draft>) -> Result<Pins, ApiError> {
    let Some(draft) = draft else {
        return Ok(Pins::new());
    };
    let input = json!({"draft_id":draft.id});
    let diff = kraken::collect(client, "kraken.draft.diff", input).await?;
    Ok(diff
        .iter()
        .filter_map(|row| {
            Some((
                row["id"].as_str()?.into(),
                row["after"]["revision"].as_u64(),
            ))
        })
        .collect())
}

/// Entries of a release or a draft. The payload is read only when needed.
#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Row {
    #[serde(default)]
    id: String,
    key: String,
    revision: u64,
    digest: String,
    #[serde(default)]
    tombstone: bool,
    /// The draft that proposes this revision. Nobody else can read it yet.
    #[serde(skip)]
    draft: Option<String>,
}

type Rows = BTreeMap<String, Row>;
/// Key and new row, none for a removal.
type Own = (String, Option<Row>);
/// ID, new row and key.
type Other = (String, Option<Row>, String);

/// An entry in the draft that does not belong to the game.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Extra {
    pub id: String,
    pub revision: Option<u64>,
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Changes {
    /// Old and new values, then names of changed kits, items and the map.
    pub lines: Vec<String>,
    pub extras: Vec<Extra>,
    /// Changes made in Content that saving the open form would replace.
    pub replaced: Vec<String>,
}

fn prefix(key: &str) -> String {
    format!("games:{key}/")
}

/// Rows of the draft diff, split into the game's own and all others.
fn split(key: &str, draft: &str, diff: &[Value]) -> (Vec<Own>, Vec<Other>) {
    let own = prefix(key);
    let (mut mine, mut others) = (Vec::new(), Vec::new());
    for change in diff {
        let entry = if change["after"].is_object() {
            &change["after"]
        } else {
            &change["before"]
        };
        let Some(path) = entry["key"].as_str() else {
            continue;
        };
        let id = change["id"].as_str().unwrap_or_default().to_owned();
        let after = serde_json::from_value::<Row>(change["after"].clone())
            .ok()
            .map(|row| Row {
                id: id.clone(),
                draft: Some(draft.to_owned()),
                ..row
            })
            .filter(|row| !row.tombstone);
        if path.starts_with(&own) {
            mine.push((path.to_owned(), after));
        } else {
            others.push((id, after, path.to_owned()));
        }
    }
    (mine, others)
}

async fn released(client: &Client, id: Option<&String>, key: &str) -> Result<Rows, ApiError> {
    let Some(id) = id else {
        return Ok(Rows::new());
    };
    let release: Value = read(client, "kraken.release.get", &json!({"release_id":id})).await?;
    let own = prefix(key);
    Ok(release["content"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(id, row)| {
            let row = serde_json::from_value::<Row>(row.clone()).ok()?;
            (row.key.starts_with(&own) && !row.tombstone).then(|| {
                (
                    row.key.clone(),
                    Row {
                        id: id.clone(),
                        ..row
                    },
                )
            })
        })
        .collect())
}

async fn payload(client: &Client, row: &Row) -> Result<Value, ApiError> {
    let (operation, input) = match &row.draft {
        Some(draft) => ("kraken.draft.entry", json!({"draft_id":draft,"id":row.id})),
        None => (
            "kraken.entry.get",
            json!({"id":row.id,"revision":row.revision}),
        ),
    };
    let entry: Value = read(client, operation, &input).await?;
    Ok(entry["payload"].clone())
}

async fn name(
    client: &Client,
    key: &str,
    row: Option<&Row>,
    reads: &mut usize,
) -> Result<String, ApiError> {
    if let Some(row) = row
        && *reads < NAMED
    {
        *reads += 1;
        return Ok(kraken::entry_title(key, &payload(client, row).await?));
    }
    Ok(kraken::entry_title(key, &Value::Null))
}

/// Entries of this draft that belong to something else.
pub(super) async fn extras(
    client: &Client,
    key: &str,
    draft: &str,
) -> Result<Vec<Extra>, ApiError> {
    let diff = kraken::collect(client, "kraken.draft.diff", json!({"draft_id":draft})).await?;
    named(client, split(key, draft, &diff).1).await
}

async fn named(
    client: &Client,
    others: Vec<(String, Option<Row>, String)>,
) -> Result<Vec<Extra>, ApiError> {
    let mut extras = Vec::new();
    let mut reads = 0;
    for (id, row, path) in others {
        let name = name(client, &path, row.as_ref(), &mut reads).await?;
        extras.push(Extra {
            id,
            revision: row.as_ref().map(|row| row.revision),
            name: if row.is_some() {
                name
            } else {
                format!("{name} (removed)")
            },
        });
    }
    Ok(extras)
}

/// The value of a rule in the saved game entry.
fn setting(entry: &Value, path: &str) -> Value {
    if path == "/values/players" {
        return entry["players"]["max"].clone();
    }
    if let Some(team) = path.strip_prefix("/values/teams/") {
        return entry["teams"][team]["max"].clone();
    }
    path.strip_prefix("/values/numbers/")
        .map_or(Value::Null, |name| entry["settings"][name].clone())
}

/// Rules whose value the game entry holds itself, with their labels.
fn counted(template: &Template, form: &Form) -> Vec<(String, String)> {
    form.sections(Some(template))
        .into_iter()
        .flat_map(|section| section.fields)
        .filter(|field| {
            ["/values/players", "/values/teams/", "/values/numbers/"]
                .iter()
                .any(|start| field.path.starts_with(start))
        })
        .map(|field| {
            let label = rules::label(&field.path).map_or(field.label, str::to_owned);
            (field.path, label)
        })
        .collect()
}

/// Rules first, as "Runs per player: 2 → 3". A value that only the open form
/// has wins over the saved entry.
fn rule_lines(
    template: &Template,
    before: &Value,
    after: &Value,
    saved: &Form,
    form: &Form,
) -> Vec<String> {
    let mut lines = Vec::new();
    for (path, label) in counted(template, form) {
        let old = setting(before, &path);
        let edited = form.text(&path) != saved.text(&path);
        let new = if edited {
            form.number(&path)
        } else {
            setting(after, &path)
        };
        if !old.is_null() && !new.is_null() && old != new {
            lines.push(format!(
                "{label}: {} → {}",
                rules::shown(&path, &old),
                rules::shown(&path, &new)
            ));
        }
    }
    lines
}

/// Everything else that only the open form has.
fn unsaved_lines(saved: &Form, form: &Form) -> Vec<String> {
    let mut lines = Vec::new();
    if form.name.trim() != saved.name {
        lines.push(format!("Name: {} → {}", saved.name, form.name.trim()));
    }
    if form.dynamic_light() != saved.dynamic_light() {
        lines.push("Light".into());
    }
    for (path, value) in form.values["rewards"].as_object().into_iter().flatten() {
        let field = format!("/values/rewards/{path}");
        if saved.text(&field) != form.text(&field) && !value.is_null() {
            lines.push(format!(
                "Tokens for a {path}: {} → {}",
                saved.text(&field),
                form.text(&field)
            ));
        }
    }
    for (team, kit) in form.values["kits"].as_object().into_iter().flatten() {
        if saved.values["kits"][team] != *kit {
            lines.push(part_name(&format!("kit/{team}")));
        }
    }
    // The seed can redraw the map, and markers are part of it.
    if form.values["markers"] != saved.values["markers"] || form.seed != saved.seed {
        lines.push("Map".into());
    }
    lines
}

/// The words for a part of a game. Items have a name of their own.
fn part_name(part: &str) -> String {
    match part.split_once('/') {
        Some(("reward", name)) => format!("Reward for a {name}"),
        _ if part == "map" => "Map".into(),
        _ => kraken::entry_title(&format!("games:game/{part}"), &Value::Null),
    }
}

fn unique(lines: Vec<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    lines
        .into_iter()
        .filter(|line| {
            seen.insert(
                line.split_once(": ")
                    .map_or(line.clone(), |(l, _)| l.into()),
            )
        })
        .collect()
}

/// Compare what players have with what they would get. `form` holds rules
/// that are not saved yet.
pub(super) async fn load(
    client: &Client,
    game: &Game,
    template: &Template,
    form: Option<&Form>,
) -> Result<Changes, ApiError> {
    let saved = game.form();
    let live = game.live.as_ref().and_then(|live| live.release_id.as_ref());
    let before = released(client, live, &game.key).await?;
    let mut after = if live == game.release_id.as_ref() {
        before.clone()
    } else {
        released(client, game.release_id.as_ref(), &game.key).await?
    };
    let mut changes = Changes::default();
    if let Some(draft) = &game.draft_id {
        let diff = kraken::collect(client, "kraken.draft.diff", json!({"draft_id":draft})).await?;
        let (mine, others) = split(&game.key, draft, &diff);
        for (key, row) in mine {
            match row {
                Some(row) => after.insert(key, row),
                None => after.remove(&key),
            };
        }
        changes.extras = named(client, others).await?;
    }
    let own = prefix(&game.key);
    let entry = format!("{own}game");
    let old = match before.get(&entry) {
        Some(row) => payload(client, row).await?,
        None => Value::Null,
    };
    let new = match after.get(&entry) {
        Some(row)
            if before
                .get(&entry)
                .is_some_and(|old| old.digest == row.digest) =>
        {
            old.clone()
        }
        Some(row) => payload(client, row).await?,
        None => Value::Null,
    };
    let edited = form.unwrap_or(&saved);
    if !old.is_null() {
        changes.lines = rule_lines(template, &old, &new, &saved, edited);
    }
    if form.is_some() {
        changes.lines.extend(unsaved_lines(&saved, edited));
    }
    if !before.is_empty() {
        let mut reads = 0;
        for (key, row) in &after {
            if *key == entry || before.get(key).is_some_and(|old| old.digest == row.digest) {
                continue;
            }
            let part = key.strip_prefix(&own).unwrap_or(key);
            changes.lines.push(if part.starts_with("item/") {
                name(client, key, Some(row), &mut reads).await?
            } else {
                part_name(part)
            });
        }
    }
    changes.lines = unique(std::mem::take(&mut changes.lines));
    if form.is_some() {
        changes.replaced = overwritten(client, game, template, &saved, &after, &new).await?;
    }
    Ok(changes)
}

/// The same check for saving alone, which needs no comparison with players.
pub(super) async fn replaced(
    client: &Client,
    game: &Game,
    template: &Template,
) -> Result<Vec<String>, ApiError> {
    let mut rows = released(client, game.release_id.as_ref(), &game.key).await?;
    if let Some(draft) = &game.draft_id {
        let diff = kraken::collect(client, "kraken.draft.diff", json!({"draft_id":draft})).await?;
        for (key, row) in split(&game.key, draft, &diff).0 {
            match row {
                Some(row) => rows.insert(key, row),
                None => rows.remove(&key),
            };
        }
    }
    let entry = match rows.get(&format!("{}game", prefix(&game.key))) {
        Some(row) => payload(client, row).await?,
        None => Value::Null,
    };
    overwritten(client, game, template, &game.form(), &rows, &entry).await
}

/// Saving writes every entry of the game again from its rules. Plan the rules
/// as they are saved: an entry that differs from that plan was changed by hand.
async fn overwritten(
    client: &Client,
    game: &Game,
    template: &Template,
    saved: &Form,
    rows: &Rows,
    entry: &Value,
) -> Result<Vec<String>, ApiError> {
    let Ok(input) = saved.input() else {
        return Ok(Vec::new());
    };
    let plan = match client.plan("game.scaffold", &input).await {
        Ok(plan) => plan.impact.changes,
        // The saved rules no longer fit the template, so nothing can be
        // compared. The new rules get their own plan and its answer.
        Err(error) if error.code == ErrorCode::InvalidInput => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    Ok(by_hand(game, template, saved, &plan, rows, entry))
}

fn by_hand(
    game: &Game,
    template: &Template,
    saved: &Form,
    plan: &Value,
    rows: &Rows,
    entry: &Value,
) -> Vec<String> {
    let own = prefix(&game.key);
    let written = &plan["manifest"]["entries"];
    let mut names: Vec<_> = counted(template, saved)
        .into_iter()
        .filter(|(path, _)| {
            let now = setting(entry, path);
            !now.is_null() && now != saved.number(path)
        })
        .map(|(_, label)| label)
        .collect();
    // A template starts without these. Only Content can add them.
    for (field, label) in [
        ("events", "Events"),
        ("loot_tables", "Loot tables"),
        ("models", "Models"),
    ] {
        let filled = match &entry[field] {
            Value::Array(rows) => !rows.is_empty(),
            Value::Object(rows) => !rows.is_empty(),
            _ => false,
        };
        if filled {
            names.push(label.into());
        }
    }
    let world = game.candidate.as_ref().map(|c| &c["world"]);
    if world.is_some_and(|world| !world.is_null() && *world != plan["manifest"]["world"]) {
        names.push("Map".into());
    }
    for (key, row) in rows {
        let part = key.strip_prefix(&own).unwrap_or(key);
        // Bundled entries that somebody changed are kept, and the plan says so.
        if matches!(part, "game" | "map") || !plan["retained_entries"][key].is_null() {
            continue;
        }
        if let Some(digest) = written[key]["digest"].as_str()
            && digest != row.digest
        {
            names.push(part_name(part));
        }
    }
    unique(names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::games::model::tests::game;

    fn template() -> Template {
        serde_json::from_value(json!({
            "template":"capture","title":"Capture","summary":"",
            "numbers":[
                {"group":"count","name":"target","label":"Points to win","min":1,"max":10},
                {"group":"phase","name":"countdown","label":"Countdown","min":20,"max":1200},
                {"group":"strength","name":"weapon","label":"Weapon","min":0,"max":2}
            ],
            "values":{"players":null}
        }))
        .unwrap()
    }

    fn entry(target: u64, red: u64) -> Value {
        json!({
            "settings":{"target":target,"countdown":200,"weapon":0},
            "players":{"min":2,"max":8},
            "teams":{"red":{"min":1,"max":red},"blue":{"min":1,"max":4}}
        })
    }

    fn row(key: &str, digest: &str) -> (String, Row) {
        let row = json!({"key":key,"revision":1,"digest":digest});
        (key.into(), serde_json::from_value(row).unwrap())
    }

    #[test]
    fn rules_show_the_value_players_have_and_the_one_they_get() {
        let mut game = game();
        game.values["numbers"] = json!({"target":3,"countdown":200,"weapon":0});
        let saved = game.form();
        let lines = |form: &Form| rule_lines(&template(), &entry(2, 4), &entry(3, 4), &saved, form);
        assert_eq!(lines(&saved), ["Points to win: 2 → 3"]);
        let mut form = saved.clone();
        form.set("/values/numbers/target", "5".into());
        form.set("/values/numbers/countdown", "0 min 20 s".into());
        form.set("/values/numbers/weapon", "1".into());
        form.set("/values/teams/red", "6".into());
        assert_eq!(
            lines(&form),
            [
                "Places on the red team: 4 → 6",
                "Countdown: 0 min 10 s → 0 min 20 s",
                "Points to win: 2 → 5",
                "Ghost weapon: Sword → Axe",
            ]
        );
        // Going back to the value that players have is no change.
        form = saved.clone();
        form.set("/values/numbers/target", "2".into());
        assert!(lines(&form).is_empty());
    }

    #[test]
    fn unsaved_kits_rewards_and_markers_have_names() {
        let saved = game().form();
        let mut form = saved.clone();
        form.set("/values/kits/red/0/quantity", "2".into());
        form.set("/values/rewards/win", "15".into());
        form.set("/values/markers/red/at/0", "3".into());
        form.name = "Hill at Dawn".into();
        assert_eq!(
            unsaved_lines(&saved, &form),
            [
                "Name: Hill → Hill at Dawn",
                "Tokens for a win: 10 → 15",
                "Red kit",
                "Map"
            ]
        );
        assert!(unsaved_lines(&saved, &saved).is_empty());
    }

    #[test]
    fn only_entries_changed_by_hand_are_named() {
        let mut game = game();
        game.values["numbers"] = json!({"target":3,"countdown":200,"weapon":0});
        let saved = game.form();
        let plan = json!({
            "manifest":{"world":"first","entries":{
                "games:hill/game":{"digest":"never compared"},
                "games:hill/kit/red":{"digest":"kit"},
                "games:hill/item/bread":{"digest":"bread"},
                "games:hill/sound/creak":{"digest":"creak"}
            }},
            "retained_entries":{"games:hill/sound/creak":"louder"}
        });
        let mut rows: Rows = [
            row("games:hill/game", "any"),
            row("games:hill/map", "any"),
            row("games:hill/kit/red", "kit"),
            row("games:hill/item/bread", "bread"),
            row("games:hill/sound/creak", "louder"),
        ]
        .into();
        let check = |game: &Game, rows: &Rows, entry: &Value| {
            by_hand(game, &template(), &saved, &plan, rows, entry)
        };
        assert!(check(&game, &rows, &entry(3, 4)).is_empty());
        assert_eq!(check(&game, &rows, &entry(9, 4)), ["Points to win"]);
        rows.extend([row("games:hill/kit/red", "other")]);
        let mut changed = entry(3, 4);
        changed["events"] = json!([{"at":1}]);
        game.candidate = Some(json!({"world":"built by hand"}));
        assert_eq!(check(&game, &rows, &changed), ["Events", "Map", "Red kit"]);
    }

    #[test]
    fn entries_of_other_things_are_kept_apart_by_the_whole_key() {
        let after = |key: &str| json!({"key":key,"revision":2,"digest":"d"});
        let diff = [
            json!({"id":"a","before":null,"after":after("games:hill/map")}),
            json!({"id":"b","before":null,"after":after("games:hills/map")}),
            json!({"id":"c","before":after("hub:coin"),"after":null}),
        ];
        let (mine, others) = split("hill", "draft", &diff);
        assert_eq!(mine.len(), 1);
        assert_eq!(mine[0].1.as_ref().unwrap().id, "a");
        assert_eq!(others.len(), 2);
        assert!(others[1].1.is_none());
    }
}
