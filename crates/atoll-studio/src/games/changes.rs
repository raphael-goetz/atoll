//! What players would get that they do not have yet. The entries of the
//! release they play are compared with the draft, never with the saved form
//! alone, because Content can change the same entries.
use std::collections::BTreeMap;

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
    pub author: String,
    /// A program saved it with a token that the author issued.
    pub token: bool,
}

impl Draft {
    pub(super) async fn load(client: &Client, id: &str) -> Result<Self, ApiError> {
        let draft: Value = read(client, "kraken.draft.get", &json!({"draft_id":id})).await?;
        Ok(Self {
            id: id.into(),
            version: draft["edit_version"].as_u64().unwrap_or_default(),
            status: draft["status"].clone(),
            author: draft["author"].as_str().unwrap_or_default().into(),
            token: !draft["agent"].is_null(),
        })
    }

    pub(super) fn approved(&self) -> bool {
        self.status == "approved"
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
    /// Old and new values, then names of everything else that differs.
    pub lines: Vec<String>,
    pub extras: Vec<Extra>,
    /// The waiting room gets other places, or its rounds another seed.
    pub room: bool,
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
        && !row.id.is_empty()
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

/// A rule with another value than the one players have.
struct Rule {
    path: String,
    label: String,
    old: Value,
    new: Value,
}

impl Rule {
    /// As "Runs per player: 2 → 3".
    fn line(&self) -> String {
        format!(
            "{}: {} → {}",
            self.label,
            rules::shown(&self.path, &self.old),
            rules::shown(&self.path, &self.new)
        )
    }

    fn places(&self) -> bool {
        self.path == "/values/players" || self.path.starts_with("/values/teams/")
    }
}

/// The switch for the light of the map in the settings of a game entry.
const LIGHT: &str = "dynamic_light";

/// What differs between two entries of a game.
struct Difference {
    rules: Vec<Rule>,
    light: bool,
    program: bool,
    /// Something that has no field in the rules, or fewer players needed.
    other: bool,
}

impl Difference {
    fn of(template: &Template, form: &Form, old: &Value, new: &Value) -> Self {
        let paths = counted(template, form);
        let rest = |entry: &Value, places: bool, program: bool| {
            let mut rest = entry.clone();
            if let Some(fields) = rest.as_object_mut() {
                // The map has a line of its own, and a new program brings its
                // own description of the settings.
                fields.remove("map");
                fields.remove("component");
                if program {
                    fields.remove("settings_schema");
                }
                // The smallest number of players follows the places.
                if places {
                    fields.remove("players");
                    fields.remove("teams");
                }
            }
            if let Some(settings) = rest["settings"].as_object_mut() {
                settings.remove(LIGHT);
                for (path, _) in &paths {
                    if let Some(name) = path.strip_prefix("/values/numbers/") {
                        settings.remove(name);
                    }
                }
            }
            rest
        };
        let rules: Vec<_> = paths
            .iter()
            .filter_map(|(path, label)| {
                let (old, new) = (setting(old, path), setting(new, path));
                (!old.is_null() && !new.is_null() && old != new).then(|| Rule {
                    path: path.clone(),
                    label: label.clone(),
                    old,
                    new,
                })
            })
            .collect();
        let program = old["component"] != new["component"];
        // The players needed can also follow another rule.
        let follows = !rules.is_empty();
        Self {
            light: (old["settings"][LIGHT] == true) != (new["settings"][LIGHT] == true),
            other: rest(old, follows, program) != rest(new, follows, program),
            program,
            rules,
        }
    }

    fn lines(&self) -> Vec<String> {
        let mut lines: Vec<_> = self.rules.iter().map(Rule::line).collect();
        for (differs, name) in [
            (self.light, "Light"),
            (self.other, "Other settings"),
            (self.program, "The game’s program"),
        ] {
            if differs {
                lines.push(name.into());
            }
        }
        lines
    }

    fn places(&self) -> bool {
        self.rules.iter().any(Rule::places)
    }
}

/// The words for a part of a game. Items have a name of their own.
fn part_name(part: &str) -> String {
    match part.split_once('/') {
        Some(("reward", name)) => format!("Reward for a {name}"),
        _ if part == "map" => "Map".into(),
        _ => kraken::entry_title(&format!("games:game/{part}"), &Value::Null),
    }
}

/// Two items can have the same name.
fn numbered(lines: Vec<String>) -> Vec<String> {
    let mut counts = Vec::<(String, usize)>::new();
    for line in lines {
        match counts.iter_mut().find(|(other, _)| *other == line) {
            Some((_, count)) => *count += 1,
            None => counts.push((line, 1)),
        }
    }
    counts
        .into_iter()
        .map(|(line, count)| match count {
            1 => line,
            n => format!("{n} × {line}"),
        })
        .collect()
}

/// The world behind a map entry. A new map release alone changes nothing that
/// players could see.
async fn world(client: &Client, row: Option<&Row>) -> Result<Value, ApiError> {
    Ok(match row {
        Some(row) => payload(client, row).await?["manifest"].clone(),
        None => Value::Null,
    })
}

/// What a changed reward pays, if the amount differs.
async fn reward(
    client: &Client,
    name: &str,
    before: Option<&Row>,
    after: &Row,
    form: &Form,
) -> Result<Option<String>, ApiError> {
    let Some(before) = before else {
        return Ok(None);
    };
    let old = payload(client, before).await?["grants"][0]["amount"].clone();
    let new = if after.id.is_empty() {
        form.number(&format!("/values/rewards/{name}"))
    } else {
        payload(client, after).await?["grants"][0]["amount"].clone()
    };
    Ok((old.is_number() && new.is_number() && old != new)
        .then(|| format!("Tokens for a {name}: {old} → {new}")))
}

/// Compare what players have with what they would get. `unsaved` holds rules
/// that are not saved yet, with the server's plan for saving them.
pub(super) async fn load(
    client: &Client,
    game: &Game,
    template: &Template,
    unsaved: Option<(&Form, &Value)>,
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
    let (entry, map) = (format!("{own}game"), format!("{own}map"));
    let old = match before.get(&entry) {
        Some(row) => payload(client, row).await?,
        None => Value::Null,
    };
    let mut new = match after.get(&entry) {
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
    let mut form = &saved;
    if let Some((edited, plan)) = unsaved {
        changes.replaced = overwritten(client, game, template, &saved, &after, &new).await?;
        write(&mut after, plan, &prefix(&game.key));
        new = plan["entry"].clone();
        form = edited;
        if form.seed != saved.seed {
            changes
                .lines
                .push(format!("Seed: {} → {}", saved.seed, form.seed));
            changes.room = true;
        }
    }
    if old.is_null() {
        return Ok(changes);
    }
    let difference = Difference::of(template, form, &old, &new);
    changes.room |= difference.places() || old["players"]["min"] != new["players"]["min"];
    changes.lines.extend(difference.lines());
    let mut reads = 0;
    let mut parts = Vec::new();
    for (key, row) in &after {
        let had = before.get(key);
        if *key == entry || *key == map || had.is_some_and(|old| old.digest == row.digest) {
            continue;
        }
        let part = key.strip_prefix(&own).unwrap_or(key);
        parts.push(if part.starts_with("item/") {
            name(client, key, Some(row), &mut reads).await?
        } else if let Some(kind) = part.strip_prefix("reward/")
            && let Some(line) = reward(client, kind, had, row, form).await?
        {
            line
        } else {
            part_name(part)
        });
    }
    for (key, row) in &before {
        if !after.contains_key(key) {
            let part = key.strip_prefix(&own).unwrap_or(key);
            let name = if part.starts_with("item/") {
                name(client, key, Some(row), &mut reads).await?
            } else {
                part_name(part)
            };
            parts.push(format!("{name} (removed)"));
        }
    }
    let same_map =
        before.get(&map).map(|row| &row.digest) == after.get(&map).map(|row| &row.digest);
    if unsaved.is_some() || !same_map {
        let now = match unsaved {
            Some((_, plan)) => plan["manifest"]["world"].clone(),
            None => world(client, after.get(&map)).await?,
        };
        if world(client, before.get(&map)).await? != now {
            parts.push("Map".into());
        }
    }
    changes.lines.extend(numbered(parts));
    Ok(changes)
}

/// The entries of the game that saving would write. Bundled entries that
/// somebody changed stay, and the plan says so.
fn write(rows: &mut Rows, plan: &Value, own: &str) {
    for (key, entry) in plan["manifest"]["entries"]
        .as_object()
        .into_iter()
        .flatten()
    {
        let Some(digest) = entry["digest"].as_str() else {
            continue;
        };
        if !key.starts_with(own)
            || !plan["retained_entries"][key].is_null()
            || rows.get(key).is_some_and(|row| row.digest == digest)
        {
            continue;
        }
        rows.insert(
            key.clone(),
            Row {
                id: String::new(),
                key: key.clone(),
                revision: 0,
                digest: digest.into(),
                tombstone: false,
                // Without an ID there is nothing to read yet.
                draft: None,
            },
        );
    }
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
    // A game without its entry has lost all of them, and nobody changed one.
    if entry.is_null() {
        return Vec::new();
    }
    let written = &plan["manifest"]["entries"];
    let difference = Difference::of(template, saved, entry, &plan["entry"]);
    let mut names: Vec<_> = difference
        .rules
        .iter()
        .map(|rule| rule.label.clone())
        .collect();
    // Another program came with an update of Atoll, and so may the rest.
    let ours = !difference.program;
    if ours && difference.other {
        names.push("Other settings".into());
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
    let written = written.as_object().into_iter().flatten();
    for (key, _) in written.filter(|(key, _)| ours && !rows.contains_key(*key)) {
        if let Some(part) = key.strip_prefix(&own) {
            names.push(format!("{} (removed)", part_name(part)));
        }
    }
    numbered(names)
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
                {"group":"strength","name":"darkness","label":"Darkness","min":0,"max":1}
            ],
            "values":{"players":null}
        }))
        .unwrap()
    }

    fn entry(target: u64, red: u64) -> Value {
        json!({
            "settings":{"target":target,"countdown":200,"darkness":0},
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
        let form = game().form();
        let compare = |new: &Value| Difference::of(&template(), &form, &entry(2, 4), new);
        let same = compare(&entry(2, 4));
        assert!(same.lines().is_empty() && !same.places());
        let one = compare(&entry(3, 4));
        assert_eq!(one.lines(), ["Points to win: 2 → 3"]);
        assert!(!one.places());
        let mut new = entry(5, 6);
        new["settings"]["countdown"] = json!(400);
        new["settings"]["darkness"] = json!(1);
        let all = compare(&new);
        assert!(all.places());
        assert_eq!(
            all.lines(),
            [
                "Places on the red team: 4 → 6",
                "Countdown: 10 s → 20 s",
                "Points to win: 2 → 5",
                "Darkness: Off → On",
            ]
        );
    }

    #[test]
    fn what_has_no_field_in_the_rules_is_named_too() {
        let form = game().form();
        let lines = |change: fn(&mut Value)| {
            let mut new = entry(2, 4);
            change(&mut new);
            Difference::of(&template(), &form, &entry(2, 4), &new).lines()
        };
        assert_eq!(
            lines(|new| {
                new["component"] = json!("newer");
                new["settings_schema"] = json!({"more":{}});
            }),
            ["The game’s program"]
        );
        assert_eq!(
            lines(|new| new["settings"]["dynamic_light"] = json!(true)),
            ["Light"]
        );
        let others: [fn(&mut Value); 4] = [
            |new| new["phases"] = json!({"play":[]}),
            |new| new["events"] = json!([{"at":1}]),
            |new| new["settings"]["secret_rule"] = json!(4),
            |new| new["players"]["min"] = json!(1),
        ];
        for change in others {
            assert_eq!(lines(change), ["Other settings"]);
        }
        // The map has a line of its own.
        assert!(lines(|new| new["map"] = json!({"revision":2})).is_empty());
    }

    #[test]
    fn two_items_of_the_same_name_stay_two() {
        let lines = ["Red kit", "Coin", "Coin"].map(str::to_owned);
        assert_eq!(numbered(lines.into()), ["Red kit", "2 × Coin"]);
    }

    #[test]
    fn unsaved_rules_count_as_the_entries_they_would_write() {
        let mut rows: Rows = [
            row("games:hill/kit/red", "kit"),
            row("games:hill/map", "map"),
        ]
        .into();
        write(
            &mut rows,
            &json!({
                "manifest":{"entries":{
                    "games:hill/kit/red":{"digest":"more bread"},
                    "games:hill/sound/creak":{"digest":"creak"},
                    "games:shared/coin":{"digest":"coin"}
                }},
                "retained_entries":{"games:hill/sound/creak":"louder"}
            }),
            "games:hill/",
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows["games:hill/kit/red"].digest, "more bread");
        assert_eq!(rows["games:hill/map"].digest, "map");
    }

    #[test]
    fn only_entries_changed_by_hand_are_named() {
        let mut game = game();
        game.values["numbers"] = json!({"target":3,"countdown":200,"darkness":0});
        let saved = game.form();
        let mut plan = json!({
            "entry":entry(3, 4),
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
        let check = |game: &Game, plan: &Value, rows: &Rows, entry: &Value| {
            by_hand(game, &template(), &saved, plan, rows, entry)
        };
        assert!(check(&game, &plan, &rows, &entry(3, 4)).is_empty());
        assert_eq!(check(&game, &plan, &rows, &entry(9, 4)), ["Points to win"]);
        rows.extend([row("games:hill/kit/red", "other")]);
        let mut changed = entry(3, 4);
        changed["events"] = json!([{"at":1}]);
        game.candidate = Some(json!({"world":"built by hand"}));
        rows.remove("games:hill/item/bread");
        assert_eq!(
            check(&game, &plan, &rows, &changed),
            ["Other settings", "Map", "Red kit", "Bread (removed)"]
        );
        // After an update of Atoll the rest differs without anybody's hand.
        plan["entry"]["component"] = json!("newer");
        assert_eq!(check(&game, &plan, &rows, &changed), ["Map", "Red kit"]);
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
