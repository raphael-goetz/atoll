//! The form of a template. It edits the JSON of `game.scaffold` in place: a
//! field holds the text a person typed until the input is built.

use super::{
    duration::{self, Unit},
    source::{Revision, Selection},
};
use atoll_types::{ApiError, game::PlaceRequirement};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(super) struct Number {
    pub(super) name: String,
    group: String,
    pub(super) label: String,
    min: i64,
    max: i64,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(super) struct Template {
    pub(super) template: String,
    pub(super) title: String,
    pub(super) summary: String,
    pub(super) numbers: Vec<Number>,
    #[serde(default)]
    pub(super) places: Vec<PlaceRequirement>,
    pub(super) values: Value,
}

impl Template {
    pub(super) fn fractional_times(&self, saved: &Form) -> Vec<String> {
        self.numbers
            .iter()
            .filter_map(|n| {
                let ticks = saved.values["numbers"][&n.name].as_u64()?;
                (Unit::at(&format!("/values/numbers/{}", n.name)) == Some(Unit::Ticks)
                    && !ticks.is_multiple_of(20))
                .then(|| format!("{} · {ticks} ticks", duration::label(&n.name, &n.label)))
            })
            .collect()
    }

    pub(super) fn description(&self) -> String {
        let sentence = self.summary.split('.').next().unwrap_or_default();
        let min = minimum(&self.values);
        format!("{sentence}. {min} to 16 players")
    }
}

pub(super) fn places(values: &Value) -> u64 {
    values["players"].as_u64().unwrap_or_else(|| {
        values["teams"]
            .as_object()
            .into_iter()
            .flat_map(|teams| teams.values())
            .filter_map(Value::as_u64)
            .sum()
    })
}

/// Team games need an opponent. Without the house, the ghost needs one too.
pub(super) fn minimum(values: &Value) -> u32 {
    if values["teams"]
        .as_object()
        .is_some_and(|teams| !teams.is_empty())
        || matches!(&values["numbers"]["house"], Value::String(s) if s == "0")
        || values["numbers"]["house"] == 0
    {
        2
    } else {
        1
    }
}

/// Keep generated keys legible and leave room for a collision suffix. Never
/// silently point a new game at a key that would edit an existing game.
pub(super) fn key_for(name: &str, taken: &[String]) -> String {
    let words = name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .to_ascii_lowercase();
    let base = if words.is_empty() {
        "game"
    } else {
        &words[..words.len().min(32)]
    };
    let mut key = base.trim_end_matches('-').to_string();
    let mut number = 2;
    while taken.contains(&key) {
        let suffix = format!("-{number}");
        let stem = &base[..base.len().min(32 - suffix.len())];
        key = format!("{}{suffix}", stem.trim_end_matches('-'));
        number += 1;
    }
    key
}

/// A value to repair, by its path in the input or in an entry.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(super) struct Problem {
    pub(super) path: String,
    pub(super) message: String,
    #[serde(default)]
    pub(super) entry: Option<String>,
}

impl Problem {
    pub(super) fn new(path: &str, message: &str) -> Self {
        Self {
            path: path.into(),
            message: message.into(),
            entry: None,
        }
    }
}

/// The problems of a refused plan.
pub(super) fn problems(error: &ApiError) -> Vec<Problem> {
    serde_json::from_value(error.details["problems"].clone()).unwrap_or_default()
}

/// The message for a field. A problem of a whole marker or kit belongs to
/// each of its fields.
pub(super) fn error_at(problems: &[Problem], path: &str) -> Option<String> {
    problems
        .iter()
        .find(|problem| covers(&problem.path, path))
        .map(|problem| problem.message.clone())
}

pub(super) fn covers(problem: &str, field: &str) -> bool {
    field
        .strip_prefix(problem)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Control ID of a field.
pub(super) fn control(path: &str) -> String {
    format!("game{}", path.replace('/', "-"))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Kind {
    Number,
    Text,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Field {
    pub(super) path: String,
    pub(super) label: String,
    pub(super) kind: Kind,
    pub(super) value: String,
    pub(super) hint: Option<String>,
}

/// The first group of every game.
pub(super) const BEFORE: &str = "Before a round starts";

#[derive(Clone, PartialEq)]
pub(super) struct Section {
    pub(super) title: String,
    pub(super) fields: Vec<Field>,
    /// A list that can grow: `kit-<team>` or `checkpoints`.
    pub(super) list: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Form {
    pub(super) template: String,
    pub(super) key: String,
    pub(super) name: String,
    pub(super) seed: String,
    pub(super) saved_map: Option<Revision>,
    pub(super) map: Selection,
    pub(super) values: Value,
}

pub(super) fn title(name: &str) -> String {
    let name = name.replace('_', " ");
    let mut chars = name.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

impl Form {
    pub(super) fn new(template: Option<&Template>) -> Self {
        Self {
            template: template.map(|t| t.template.clone()).unwrap_or_default(),
            key: String::new(),
            name: template.map(|t| t.title.clone()).unwrap_or_default(),
            seed: "1".into(),
            saved_map: None,
            map: Selection::Template,
            values: template.map(|t| t.values.clone()).unwrap_or_default(),
        }
    }

    pub(super) fn saved(template: &str, key: &str, name: &str, seed: u64, values: Value) -> Self {
        Self {
            template: template.into(),
            key: key.into(),
            name: name.into(),
            seed: seed.to_string(),
            saved_map: None,
            map: Selection::Template,
            values,
        }
    }

    pub(super) fn identity_problems(&self) -> Vec<Problem> {
        let mut problems = Vec::new();
        if let Selection::Pick(message) = &self.map {
            problems.push(Problem::new("/map", message));
        }
        if self.name.trim().is_empty()
            || self.name.trim().len() > 64
            || self.name.chars().any(char::is_control)
        {
            problems.push(Problem::new(
                "/name",
                "Enter a short name on one line (up to 64 bytes).",
            ));
        }
        let key = self.key.trim();
        if !(1..=32).contains(&key.len())
            || !key
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-'))
        {
            problems.push(Problem::new(
                "/key",
                "Use 1 to 32 lowercase letters, digits, hyphens or underscores.",
            ));
        }
        if self.seed.trim().parse::<u64>().is_err() {
            problems.push(Problem::new(
                "/seed",
                "Use a whole number from 0 to 18446744073709551615.",
            ));
        }
        problems
    }

    pub(super) fn set_places(&mut self, places: u32) {
        if self.values["teams"].get("red").is_some() {
            self.values["teams"]["red"] = json!(places.div_ceil(2));
            self.values["teams"]["blue"] = json!(places / 2);
        } else {
            self.values["players"] = json!(places);
        }
    }

    /// The phases of a Ghost House round follow one another. Whoever changes
    /// one of them wants to know what that means for the whole round.
    pub(super) fn longest(&self) -> Option<String> {
        let number = |name: &str| self.number(&format!("/values/numbers/{name}")).as_u64();
        let seconds = number("hide_seconds")?
            .checked_add(number("night_minutes")?.checked_mul(60)?)?
            .checked_add(number("lights_seconds")?)?
            .checked_add(10)?; // Results
        let minutes = seconds.div_ceil(60);
        Some(format!("A round takes at most about {minutes} minutes."))
    }

    pub(super) fn dynamic_light(&self) -> bool {
        self.values["dynamic_light"] == true
    }

    pub(super) fn set_dynamic_light(&mut self, enabled: bool) {
        self.values["dynamic_light"] = Value::Bool(enabled);
    }

    pub(super) fn text(&self, path: &str) -> String {
        let value = path
            .strip_prefix("/values")
            .and_then(|path| self.values.pointer(path));
        match value {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Null) | None => String::new(),
            Some(value) => match (Unit::at(path), value.as_i64()) {
                (Some(unit), Some(n)) => unit.display(n),
                _ => value.to_string(),
            },
        }
    }

    /// The number that a field stands for, as the server would store it.
    pub(super) fn number(&self, path: &str) -> Value {
        let mut value = path
            .strip_prefix("/values")
            .and_then(|path| self.values.pointer(path))
            .cloned()
            .unwrap_or_default();
        let mut wrong = Vec::new();
        parse(&mut value, path, &mut wrong);
        if wrong.is_empty() { value } else { Value::Null }
    }

    fn field(&self, path: String, label: String, hint: Option<String>) -> Field {
        let kind = if path.ends_with("/item") || Unit::at(&path).is_some() {
            Kind::Text
        } else {
            Kind::Number
        };
        let value = self.text(&path);
        Field {
            path,
            label,
            kind,
            value,
            hint,
        }
    }

    pub(super) fn sections(&self, template: Option<&Template>) -> Vec<Section> {
        let plain = |title: &str, fields: Vec<Field>| Section {
            title: title.into(),
            fields,
            list: None,
        };
        let names = |part: &str| -> Vec<String> {
            self.values[part]
                .as_object()
                .map(|map| map.keys().cloned().collect())
                .unwrap_or_default()
        };
        let mut sections = Vec::new();
        let mut seats: Vec<Field> = names("teams")
            .into_iter()
            .map(|team| {
                self.field(
                    format!("/values/teams/{team}"),
                    format!("Places on the {team} team"),
                    Some("1 to 8".into()),
                )
            })
            .collect();
        if !self.values["players"].is_null() {
            seats.push(self.field(
                "/values/players".into(),
                "Places per round".into(),
                Some("1 to 16".into()),
            ));
        }
        sections.push(plain(BEFORE, seats));
        for (group, title) in [
            ("phase", "Timing"),
            ("objective", "How to win"),
            ("duration", "How long"),
            ("count", "How many"),
            ("strength", "How strong"),
        ] {
            let fields: Vec<_> = template
                .into_iter()
                .flat_map(|t| &t.numbers)
                .filter(|number| number.group == group)
                .map(|n| {
                    let path = format!("/values/numbers/{}", n.name);
                    if let Some(unit) = Unit::at(&path) {
                        self.field(
                            path,
                            duration::label(&n.name, &n.label),
                            Some(format!(
                                "{} to {}",
                                unit.display(n.min),
                                unit.display(n.max)
                            )),
                        )
                    } else {
                        self.field(
                            path,
                            n.label.clone(),
                            Some(format!("{} to {}", n.min, n.max)),
                        )
                    }
                })
                .collect();
            sections.push(plain(title, fields));
        }
        for team in names("kits") {
            let count = self.values["kits"][&team].as_array().map_or(0, Vec::len);
            let fields = (0..count)
                .flat_map(|index| {
                    ["item", "quantity", "slot"].map(|part| {
                        self.field(
                            format!("/values/kits/{team}/{index}/{part}"),
                            format!("{} {}", title(part), index + 1),
                            match part {
                                "item" => Some("Item name or published item ID".into()),
                                "slot" => {
                                    Some("0–35 inventory, 36–39 feet to head, 40 offhand".into())
                                }
                                _ => None,
                            },
                        )
                    })
                })
                .collect();
            sections.push(Section {
                title: format!("What the {team} team starts with"),
                fields,
                list: Some(format!("kit-{team}")),
            });
        }
        let rewards = names("rewards")
            .into_iter()
            .map(|name| {
                self.field(
                    format!("/values/rewards/{name}"),
                    format!("Tokens for a {name}"),
                    None,
                )
            })
            .collect();
        sections.push(plain("Rewards", rewards));
        let markers = names("markers")
            .into_iter()
            .flat_map(|name| {
                let marker = &self.values["markers"][&name];
                let parts: &[&str] = if marker["kind"] == "zone" {
                    &["min", "max"]
                } else {
                    &["at"]
                };
                parts
                    .iter()
                    .flat_map(|part| {
                        [0, 1, 2].map(|axis| {
                            let end = if *part == "at" { "" } else { part };
                            self.field(
                                format!("/values/markers/{name}/{part}/{axis}"),
                                format!("{} {end} {}", title(&name), ["X", "Y", "Z"][axis])
                                    .replace("  ", " "),
                                Some("Blocks".into()),
                            )
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        sections.push(Section {
            title: "Map markers".into(),
            fields: markers,
            list: self.values["markers"]
                .get("finish")
                .map(|_| "checkpoints".into()),
        });
        sections.retain(|section| !section.fields.is_empty() || section.list.is_some());
        sections
    }

    pub(super) fn set(&mut self, path: &str, text: String) {
        if let Some(value) = path
            .strip_prefix("/values")
            .and_then(|path| self.values.pointer_mut(path))
        {
            *value = Value::String(text);
        }
    }

    fn checkpoints(&self) -> usize {
        (1..)
            .take_while(|n| !self.values["markers"][format!("checkpoint_{n}")].is_null())
            .count()
    }

    /// Add a stack to a kit, or a checkpoint that a person then moves.
    pub(super) fn add(&mut self, list: &str) {
        if let Some(team) = list.strip_prefix("kit-") {
            if let Some(kit) = self.values["kits"][team].as_array_mut() {
                let slot = kit.len();
                kit.push(json!({"item": "minecraft:bread", "quantity": 1, "slot": slot}));
            }
        } else {
            let next = self.checkpoints() + 1;
            let finish = self.values["markers"]["finish"].clone();
            self.values["markers"][format!("checkpoint_{next}")] = finish;
        }
    }

    pub(super) fn remove(&mut self, list: &str) {
        if let Some(team) = list.strip_prefix("kit-") {
            if let Some(kit) = self.values["kits"][team].as_array_mut() {
                kit.pop();
            }
        } else {
            // A course without any would get the template's own back.
            let last = self.checkpoints();
            if last > 1
                && let Some(markers) = self.values["markers"].as_object_mut()
            {
                markers.remove(&format!("checkpoint_{last}"));
            }
        }
    }

    /// The control to focus for a problem: its field, or the first one below.
    pub(super) fn target(&self, path: &str) -> String {
        let mut found = path.to_owned();
        if let Some(mut value) = path
            .strip_prefix("/values")
            .and_then(|path| self.values.pointer(path))
        {
            loop {
                let next = match value {
                    Value::Object(map) => map
                        .iter()
                        .find(|(name, _)| *name != "kind")
                        .map(|(name, value)| (name.clone(), value)),
                    Value::Array(rows) => rows.first().map(|value| ("0".into(), value)),
                    _ => None,
                };
                let Some((name, below)) = next else { break };
                found = format!("{found}/{name}");
                value = below;
            }
        }
        control(&found)
    }

    /// The allowed values of a counted field.
    fn range(template: &Template, path: &str) -> Option<(i64, i64)> {
        if path == "/values/players" {
            return Some((1, 16));
        }
        if path.starts_with("/values/teams/") {
            return Some((1, 8));
        }
        let name = path.strip_prefix("/values/numbers/")?;
        let rule = template.numbers.iter().find(|n| n.name == name)?;
        Some((rule.min, rule.max))
    }

    /// What a person has to correct before the server sees the rules. One
    /// short sentence for each field, in the units that the field shows.
    pub(super) fn wrong(&self, template: &Template) -> Vec<Problem> {
        let mut problems = self.identity_problems();
        let mut values = self.values.clone();
        parse(&mut values, "/values", &mut problems);
        let fields = self.sections(Some(template));
        for field in fields.iter().flat_map(|section| &section.fields) {
            let Some((min, max)) = Self::range(template, &field.path) else {
                continue;
            };
            let unit = Unit::at(&field.path);
            let given = field
                .path
                .strip_prefix("/values")
                .and_then(|path| values.pointer(path));
            if let Some(Value::Number(given)) = given
                && given.as_i64().is_some_and(|n| (min..=max).contains(&n))
            {
                continue;
            }
            // Say how to write a time that cannot be read at all.
            if unit.is_some() && !given.is_some_and(Value::is_number) {
                continue;
            }
            problems.retain(|problem| problem.path != field.path);
            let show = |n| unit.map_or_else(|| format!("{n}"), |unit| unit.display(n));
            problems.push(Problem::new(
                &field.path,
                &format!("Choose {} to {}", show(min), show(max)),
            ));
        }
        problems
    }

    pub(super) fn rules_input(&self, template: &Template) -> Result<Value, Vec<Problem>> {
        let problems = self.wrong(template);
        if problems.is_empty() {
            self.input()
        } else {
            Err(problems)
        }
    }

    /// Build the input. Text that is no number is a problem of its field.
    pub(super) fn input(&self) -> Result<Value, Vec<Problem>> {
        let mut values = self.values.clone();
        let mut problems = self.identity_problems();
        parse(&mut values, "/values", &mut problems);
        if problems.is_empty() {
            let mut input = json!({
                "template": self.template,
                "key": self.key.trim(),
                "name": self.name.trim(),
                "seed": self.seed.trim().parse::<u64>().ok(),
                "values": values,
            });
            match &self.map {
                Selection::Template if self.saved_map.is_some() => input["map"] = json!("template"),
                Selection::Saved(pin) if Some(pin) != self.saved_map.as_ref() => {
                    input["map"] = json!(pin);
                }
                _ => {}
            }
            Ok(input)
        } else {
            Err(problems)
        }
    }
}

/// Buttons of a list, by the name of what they change.
pub(super) fn list_label(list: &str, add: bool) -> String {
    match (list.strip_prefix("kit-"), add) {
        (Some(team), true) => format!("Add an item to the kit of {team}"),
        (Some(team), false) => format!("Remove the last item of the kit of {team}"),
        (None, true) => "Add a checkpoint".into(),
        (None, false) => "Remove the last checkpoint".into(),
    }
}

fn parse(value: &mut Value, path: &str, problems: &mut Vec<Problem>) {
    match value {
        Value::Object(map) => {
            for (name, value) in map {
                parse(value, &format!("{path}/{name}"), problems);
            }
        }
        Value::Array(rows) => {
            for (index, value) in rows.iter_mut().enumerate() {
                parse(value, &format!("{path}/{index}"), problems);
            }
        }
        Value::String(text) if !path.ends_with("/item") && !path.ends_with("/kind") => {
            if let Some(unit) = Unit::at(path) {
                match unit.parse(text) {
                    Ok(n) => *value = json!(n),
                    Err(message) => problems.push(Problem::new(path, message)),
                }
                return;
            }
            let text = text.trim();
            let number = text.parse::<i64>().map(|n| json!(n)).ok().or_else(|| {
                let number = text.parse::<f64>().ok().filter(|n| n.is_finite())?;
                Some(json!(number))
            });
            match number {
                Some(number) => *value = number,
                None => problems.push(Problem {
                    path: path.into(),
                    message: "Enter a number".into(),
                    entry: None,
                }),
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form() -> Form {
        Form::saved(
            "capture",
            "hill",
            "Hill",
            1,
            json!({
                "players": null,
                "teams": {"red": 4},
                "numbers": {"target": 3},
                "kits": {"red": [{"item": "minecraft:bread", "quantity": 1, "slot": 0}]},
                "rewards": {"win": 10},
                "markers": {
                    "red": {"kind": "point", "at": [0.5, 64.0, 0.5]},
                    "hill": {"kind": "zone", "min": [1, 64, 1], "max": [3, 70, 3]},
                },
            }),
        )
    }

    #[test]
    fn game_settings_show_clocks_counts_and_strengths_in_separate_groups() {
        let template: Template = serde_json::from_value(json!({
            "template":"ghost-house", "title":"Ghost House", "summary":"",
            "numbers":[
                {"group":"strength","name":"ghost_health","label":"Ghost health","min":4,"max":40},
                {"group":"duration","name":"hide_seconds","label":"Hiding (seconds)","min":10,"max":60},
                {"group":"count","name":"keys","label":"Keys","min":0,"max":4}
            ],
            "values":{"players":16, "numbers":{"ghost_health":16,"hide_seconds":20,"keys":0}}
        })).unwrap();
        let mut form = Form::new(Some(&template));
        let sections = form.sections(Some(&template));
        let names: Vec<_> = sections.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(names, [BEFORE, "How long", "How many", "How strong"]);
        form.key = "house".into();
        assert_eq!(sections[0].fields[0].path, "/values/players");
        let duration = &sections[1].fields[0];
        assert_eq!(duration.value, "20 s");
        assert_eq!(duration.hint.as_deref(), Some("10 s to 1 min"));
        form.set(&duration.path, "1 min 0 s".into());
        assert_eq!(
            form.input().unwrap()["values"]["numbers"]["hide_seconds"],
            60
        );
    }

    #[test]
    fn the_phases_of_a_round_add_up() {
        let mut form = form();
        assert_eq!(form.longest(), None);
        form.values["numbers"] = json!({"hide_seconds":20,"night_minutes":8,"lights_seconds":120});
        let about = |minutes| Some(format!("A round takes at most about {minutes} minutes."));
        assert_eq!(form.longest(), about(11));
        form.set("/values/numbers/night_minutes", "10 min".into());
        assert_eq!(form.longest(), about(13));
        form.set("/values/numbers/night_minutes", "ten".into());
        assert_eq!(form.longest(), None);
    }

    #[test]
    fn editing_another_rule_keeps_the_exact_saved_tick_count() {
        let template: Template = serde_json::from_value(json!({
            "template":"parkour","title":"Parkour","summary":"",
            "numbers":[{"group":"phase","name":"time_limit","label":"Time on the course","min":200,"max":72000}],
            "values":{"players":8,"numbers":{"time_limit":12001}}
        })).unwrap();
        let mut form = Form::new(Some(&template));
        form.key = "steps".into();
        let path = "/values/numbers/time_limit";
        assert_eq!(form.text(path), "10 min 0.05 s");
        assert_eq!(
            template.fractional_times(&form),
            ["Time on the course · 12001 ticks"]
        );
        form.set("/values/players", "6".into());
        assert_eq!(form.input().unwrap().pointer(path), Some(&json!(12001)));
        form.set(path, "4 min 10 s".into());
        assert_eq!(form.input().unwrap().pointer(path), Some(&json!(5000)));
        form.set(path, "1:01:00".into());
        assert_eq!(form.rules_input(&template).unwrap_err()[0].path, path);
        form.set(path, "61 min".into());
        assert_eq!(
            form.rules_input(&template).unwrap_err()[0].message,
            "Choose 10 s to 60 min"
        );
        form.set(path, "2:".into());
        assert_eq!(form.input().unwrap_err()[0].path, path);
        assert_eq!(form.text(path), "2:");
    }

    #[test]
    fn a_wrong_number_has_one_short_answer() {
        let template: Template = serde_json::from_value(json!({
            "template":"parkour","title":"Parkour","summary":"",
            "numbers":[{"group":"count","name":"runs","label":"Runs per player","min":1,"max":10}],
            "values":{"players":8,"numbers":{"runs":2}}
        }))
        .unwrap();
        let mut form = Form::new(Some(&template));
        form.key = "steps".into();
        assert!(form.wrong(&template).is_empty());
        let path = "/values/numbers/runs";
        for text in ["23", "0", "2.5", "many", ""] {
            form.set(path, text.into());
            let wrong = form.wrong(&template);
            assert_eq!(wrong.len(), 1, "{text}");
            assert_eq!(wrong[0].path, path);
            assert_eq!(wrong[0].message, "Choose 1 to 10");
            assert!(form.rules_input(&template).is_err());
        }
        form.set("/values/players", "17".into());
        assert_eq!(form.wrong(&template).len(), 2);
        form.set(path, "10".into());
        form.set("/values/players", "16".into());
        assert!(form.rules_input(&template).is_ok());
    }

    #[test]
    fn older_games_start_bright_and_light_is_saved_as_a_switch() {
        let mut form = form();
        assert!(!form.dynamic_light());
        form.set_dynamic_light(true);
        assert!(form.dynamic_light());
        assert_eq!(form.input().unwrap()["values"]["dynamic_light"], true);
        form.set_dynamic_light(false);
        assert_eq!(form.input().unwrap()["values"]["dynamic_light"], false);
    }

    #[test]
    fn kit_form_preserves_a_released_head_item() {
        let mut form = form();
        let id = "cnt_00000000000000000000000001";
        form.set("/values/kits/red/0/item", id.into());
        form.set("/values/kits/red/0/slot", "39".into());
        let input = form.input().unwrap();
        assert_eq!(input["values"]["kits"]["red"][0]["item"], id);
        assert_eq!(input["values"]["kits"]["red"][0]["slot"], 39);
    }

    #[test]
    fn typed_text_becomes_the_value_of_its_field() {
        let mut form = form();
        form.set("/values/markers/red/at/0", "2.5".into());
        form.set("/values/numbers/target", " 5 ".into());
        form.set("/values/kits/red/0/item", "minecraft:stone".into());
        let input = form.input().unwrap();
        assert_eq!(
            input["values"]["markers"]["red"]["at"],
            json!([2.5, 64.0, 0.5])
        );
        assert_eq!(input["values"]["numbers"]["target"], 5);
        assert_eq!(input["values"]["kits"]["red"][0]["item"], "minecraft:stone");
    }

    #[test]
    fn a_problem_marks_its_field_and_leads_to_it() {
        let mut form = form();
        form.set("/values/teams/red", "many".into());
        let found = form.input().unwrap_err();
        assert_eq!(found[0].path, "/values/teams/red");
        assert!(error_at(&found, "/values/teams/red").is_some());
        assert_eq!(form.target("/values/teams/red"), "game-values-teams-red");

        // The host names a whole marker. Its first field takes the focus.
        let marker = [Problem {
            path: "/values/markers/hill".into(),
            message: "too small".into(),
            entry: None,
        }];
        assert!(error_at(&marker, "/values/markers/hill/min/0").is_some());
        assert!(error_at(&marker, "/values/markers/hill2/min/0").is_none());
        let target = form.target(&marker[0].path);
        assert!(
            form.sections(None)
                .iter()
                .flat_map(|section| &section.fields)
                .any(|field| control(&field.path) == target),
            "{target}"
        );
    }

    #[test]
    fn lists_grow_and_shrink() {
        let mut form = form();
        form.add("kit-red");
        assert_eq!(form.values["kits"]["red"][1]["slot"], 1);
        form.remove("kit-red");
        form.values["markers"]["finish"] =
            json!({"kind": "zone", "min": [9, 64, 0], "max": [10, 70, 2]});
        form.add("checkpoints");
        form.add("checkpoints");
        assert_eq!(form.checkpoints(), 2);
        form.remove("checkpoints");
        form.remove("checkpoints");
        assert_eq!(form.checkpoints(), 1);
    }
}
