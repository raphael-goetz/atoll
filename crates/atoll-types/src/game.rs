//! Map places advertised by a game template. Studio checks the wire document
//! while editing. The registry checks the same rules against the saved revision.

use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Most players in a managed game's waiting room.
pub const MAX_PLACES: u32 = 16;

/// Collection in a map description.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PlaceKind {
    /// A player starting position.
    Spawn,
    /// A block with a game-specific purpose.
    Objective,
    /// A named point.
    Marker,
}

impl PlaceKind {
    /// Field of the map metadata.
    pub fn collection(self) -> &'static str {
        match self {
            Self::Spawn => "spawns",
            Self::Objective => "objectives",
            Self::Marker => "markers",
        }
    }
}

/// A family of places with numbered names, such as `lamp_1`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PlaceRequirement {
    /// Prefix before the underscore and number. Also the objective kind.
    pub name: String,
    /// Singular name for a builder.
    pub label: String,
    /// Where to put the place.
    pub description: String,
    /// Collection to edit.
    pub kind: PlaceKind,
    /// Fewest distinct places.
    pub min: usize,
    /// Most distinct places.
    pub max: usize,
    /// An adjacent standing marker with the same name is also required.
    pub paired: bool,
}

/// A single diagnostic covering all incomplete families.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct PlaceProblems(String);

#[derive(Default)]
struct Examples {
    total: usize,
    messages: Vec<String>,
}

impl Examples {
    fn push(&mut self, message: String) {
        self.total += 1;
        if self.messages.len() < 2 {
            self.messages.push(message);
        }
    }

    fn finish(self, name: &str, problems: &mut Vec<String>) {
        if self.total > self.messages.len() {
            problems.push(format!(
                "fix {} problems with {name}_… (for example, {})",
                self.total,
                self.messages.join(", ")
            ));
        } else {
            problems.extend(self.messages);
        }
    }
}

// One state per place, with the same resource and property grammar as a
// platform block. Whitespace and semicolons are guest record delimiters.
fn readable_state(state: &str) -> bool {
    if state.len() > 256 {
        return false;
    }
    let segment = |s: &str| {
        s.bytes().any(|b| b != b'.')
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
    };
    let token = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    };
    let name = if let Some((name, props)) = state.split_once('[') {
        let Some(props) = props.strip_suffix(']') else {
            return false;
        };
        let mut keys = BTreeSet::new();
        for field in props.split(',') {
            let Some((key, value)) = field.split_once('=') else {
                return false;
            };
            if !token(key) || !token(value) || keys.len() == 16 || !keys.insert(key) {
                return false;
            }
        }
        name
    } else {
        state
    };
    name.split_once(':')
        .is_some_and(|(namespace, path)| segment(namespace) && path.split('/').all(segment))
}

fn block(entry: &Value) -> Option<[i32; 3]> {
    let point = &entry["position"];
    let [x, y, z] = point["xyz"].as_array()?.as_slice() else {
        return None;
    };
    let (x, y, z) = (x.as_f64()?, y.as_f64()?, z.as_f64()?);
    (point["dimension"] == "minecraft:overworld"
        && x.abs() <= 29_999_984.0
        && z.abs() <= 29_999_984.0
        && (-64.0..320.0).contains(&y))
    .then(|| [x.floor() as i32, y.floor() as i32, z.floor() as i32])
}

impl PlaceRequirement {
    /// First unused number, leaving unrelated entries and half-finished pairs alone.
    pub fn next_name(&self, metadata: &Value) -> Option<String> {
        (1..=self.max)
            .map(|n| format!("{}_{n}", self.name))
            .find(|key| {
                metadata[self.kind.collection()].get(key).is_none()
                    && (!self.paired || metadata["markers"].get(key).is_none())
            })
    }

    /// Number of usable, distinct places in this family.
    pub fn count(&self, metadata: &Value) -> usize {
        self.inspect(
            metadata,
            &mut Examples::default(),
            &mut BTreeSet::new(),
            &|_| true,
        )
    }

    fn inspect(
        &self,
        metadata: &Value,
        problems: &mut Examples,
        positions: &mut BTreeSet<[i32; 3]>,
        standing: &impl Fn([i32; 3]) -> bool,
    ) -> usize {
        let collection = &metadata[self.kind.collection()];
        let prefix = format!("{}_", self.name);
        let mut count = 0;
        let mut numbers = BTreeSet::new();
        for (id, entry) in collection.as_object().into_iter().flatten() {
            let Some(number) = id.strip_prefix(&prefix) else {
                continue;
            };
            let Some(n) = number
                .parse::<usize>()
                .ok()
                .filter(|n| *n != 0 && n.to_string() == number)
            else {
                let short: String = id.chars().take(48).collect();
                problems.push(format!(
                    "rename {short} using {prefix}1, {prefix}2 and so on"
                ));
                continue;
            };
            numbers.insert(n);
            let Some([x, y, z]) = block(entry) else {
                problems.push(bounds(id));
                continue;
            };
            if self.kind == PlaceKind::Spawn
                && (!matches!(entry["purpose"].as_str(), Some("player" | "start"))
                    || !entry["team"].is_null())
            {
                problems.push(format!("make {id} a player start without a team"));
                continue;
            }
            if self.kind == PlaceKind::Objective && entry["kind"] != self.name {
                problems.push(format!("set the kind of {id} to {}", self.name));
                continue;
            }
            if self.kind == PlaceKind::Objective
                && self.name == "lamp"
                && let Some(on) = entry["fields"].get("on")
                && (on["type"] != "text" || on["value"].as_str().is_none_or(|s| !readable_state(s)))
            {
                problems.push(format!(
                    "set the on field of {id} to a block state as text or remove it"
                ));
                continue;
            }
            if self.paired {
                let Some(marker) = metadata["markers"].get(id) else {
                    problems.push(format!("add the standing marker {id}"));
                    continue;
                };
                let Some([u, v, w]) = block(marker) else {
                    problems.push(bounds(&format!("marker {id}")));
                    continue;
                };
                if x.abs_diff(u) + z.abs_diff(w) != 1 || !(0..=1).contains(&(y - v)) {
                    problems.push(format!(
                        "move the marker {id} to the floor beside its block"
                    ));
                    continue;
                }
                if !standing([u, v, w]) {
                    problems.push(format!(
                        "give the standing marker {id} solid ground and two clear blocks"
                    ));
                    continue;
                }
            }
            if !positions.insert([x, y, z]) {
                problems.push(format!("move {id} to a different block"));
                continue;
            }
            count += 1;
        }
        if let Some(gap) = (1..=numbers.len()).find(|n| !numbers.contains(n)) {
            problems.push(format!(
                "number {prefix}… from 1 without gaps (missing {prefix}{gap})"
            ));
        }
        count
    }
}

fn bounds(id: &str) -> String {
    format!("move {id} into the overworld within ±29,999,984 on X and Z, at height −64 through 319")
}

/// Check the contract returned by `game.template.list`. The current saved-map
/// templates use neutral starts. The host checks terrain and access separately.
pub fn check_places(places: &[PlaceRequirement], metadata: &Value) -> Result<(), PlaceProblems> {
    check_places_with(places, metadata, |_| true)
}

/// Apply the same rules with a host-provided terrain check for each standing marker.
pub fn check_places_with(
    places: &[PlaceRequirement],
    metadata: &Value,
    standing: impl Fn([i32; 3]) -> bool,
) -> Result<(), PlaceProblems> {
    let mut missing = Vec::new();
    let mut problems = Vec::new();
    let mut spawns = BTreeSet::new();
    let mut objectives = BTreeSet::new();
    for place in places {
        let mut markers = BTreeSet::new();
        let positions = match place.kind {
            PlaceKind::Spawn => &mut spawns,
            PlaceKind::Objective => &mut objectives,
            PlaceKind::Marker => &mut markers,
        };
        let mut examples = Examples::default();
        let count = place.inspect(metadata, &mut examples, positions, &standing);
        examples.finish(&place.name, &mut problems);
        let label = &place.label;
        let name = &place.name;
        if count < place.min {
            let n = place.min - count;
            let more = if count == 0 { "" } else { "more " };
            let plural = if n == 1 { "" } else { "s" };
            missing.push(format!("{n} {more}{label}{plural} ({name}_…)"));
        } else if count > place.max {
            problems.push(format!("keep at most {} {label}s ({name}_…)", place.max));
        }
    }
    if !places.is_empty() {
        if metadata["teams"]
            .as_object()
            .is_some_and(|teams| !teams.is_empty())
        {
            problems.push("choose a map without teams".into());
        }
        let limits = &metadata["players"];
        if let Some(min) = limits["min"].as_u64()
            && !(1..=u64::from(MAX_PLACES)).contains(&min)
        {
            problems.push(format!(
                "set the map's minimum to between 1 and {MAX_PLACES} players"
            ));
        }
        if let Some(max) = limits["max"].as_u64() {
            let starts = metadata["spawns"]
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(_, s)| {
                    s["team"].is_null() && matches!(s["purpose"].as_str(), Some("player" | "start"))
                })
                .count();
            if max == 1 && starts == 0 && missing.is_empty() {
                problems.push("add a player start".into());
            } else if max > 1 && max > starts as u64 {
                problems.push(format!("add a separate player start for each of the {max} places or lower the map's player limit"));
            }
        }
    }
    let mut message = String::new();
    if let Some(last) = missing.pop() {
        message.push_str("This map needs ");
        if !missing.is_empty() {
            message.push_str(&missing.join(", "));
            message.push_str(" and ");
        }
        message.push_str(&last);
        message.push('.');
    }
    if !problems.is_empty() {
        if !message.is_empty() {
            message.push(' ');
        }
        message.push_str("To use this map, ");
        message.push_str(&problems.join(", "));
        message.push('.');
    }
    if message.is_empty() {
        Ok(())
    } else {
        Err(PlaceProblems(message))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_map_must_have_room_for_its_players_and_fit_the_waiting_room() {
        let place = PlaceRequirement {
            name: "haunted".into(),
            label: "haunted start".into(),
            kind: PlaceKind::Spawn,
            min: 4,
            max: 16,
            description: String::new(),
            paired: false,
        };
        let map = json!({"players":{"min":17,"max":20},"teams":{"blue":{}}});
        let message = check_places(&[place], &map).unwrap_err().to_string();
        for part in ["4 haunted starts", "1 and 16", "20 places", "without teams"] {
            assert!(message.contains(part), "{message}");
        }
    }

    #[test]
    fn lamp_names_and_state_text_are_checked_without_listing_thousands_of_errors() {
        let lamp = PlaceRequirement {
            name: "lamp".into(),
            label: "lamp".into(),
            kind: PlaceKind::Objective,
            min: 1,
            max: 160,
            paired: false,
            description: String::new(),
        };
        let rules = &[lamp];
        let point = json!({"dimension":"minecraft:overworld","xyz":[0,64,0]});
        let mut map = json!({"objectives":{"lamp_2":{"kind":"lamp","position":point}}});
        assert!(
            check_places(rules, &map)
                .unwrap_err()
                .to_string()
                .contains("missing lamp_1")
        );
        for bad in [
            "minecraft:bad state",
            "lamp[",
            "minecraft:lamp[x=]",
            "minecraft:lamp[x=1,x=2]",
            "minecraft:lamp;0",
        ] {
            map["objectives"]["lamp_2"]["fields"]["on"] = json!({"type":"text","value":bad});
            assert!(
                check_places(rules, &map)
                    .unwrap_err()
                    .to_string()
                    .contains("on field"),
                "{bad}"
            );
        }
        for n in 1..=3000 {
            map["objectives"][format!("lamp_{n}")] = json!({"position":point,"kind":"wrong"});
        }
        let message = check_places(rules, &map).unwrap_err().to_string();
        assert!(
            message.contains("3000 problems") && message.len() < 300,
            "{message}"
        );
    }

    #[test]
    fn unusable_starts_and_lights_share_one_message() {
        let spawn = PlaceRequirement {
            name: "haunted".into(),
            label: "haunted start".into(),
            description: String::new(),
            kind: PlaceKind::Spawn,
            min: 2,
            max: 4,
            paired: false,
        };
        let lamp = PlaceRequirement {
            name: "lamp".into(),
            label: "lamp".into(),
            kind: PlaceKind::Objective,
            min: 1,
            ..spawn.clone()
        };
        let pos = json!({"dimension":"minecraft:overworld","xyz":[1,64,0]});
        let map = json!({
            "spawns":{"haunted_1":{"position":pos,"purpose":"start"},
                      "haunted_2":{"position":pos,"purpose":"spectator"},
                      "haunted_0":{"position":pos,"purpose":"start"}},
            "objectives":{"lamp_1":{"position":pos,"kind":"lamp","fields":{"on":{"type":"boolean","value":true}}}}
        });
        let message = check_places(&[spawn, lamp], &map).unwrap_err().to_string();
        for part in [
            "1 more haunted start",
            "1 lamp",
            "haunted_0",
            "haunted_2",
            "lamp_1",
        ] {
            assert!(message.contains(part), "{message}");
        }
    }

    #[test]
    fn pairs_need_a_free_name_and_an_adjacent_standing_point() {
        let lock = PlaceRequirement {
            name: "lock".into(),
            label: "key block".into(),
            description: String::new(),
            kind: PlaceKind::Objective,
            min: 2,
            max: 3,
            paired: true,
        };
        let point = |x| json!({"position":{"dimension":"minecraft:overworld","xyz":[x,64,0]}});
        let mut map = json!({"markers":{"lock_1":point(-1), "lock_2":point(1)}});
        assert_eq!(lock.next_name(&map).as_deref(), Some("lock_3"));
        map["objectives"]["lock_2"] = point(2);
        map["objectives"]["lock_2"]["kind"] = json!("lock");
        assert_eq!(lock.count(&map), 1);
        map["objectives"]["lock_1"] = point(0);
        map["objectives"]["lock_1"]["kind"] = json!("lock");
        let rules = &[lock];
        assert!(check_places(rules, &map).is_ok());
        let blocked = check_places_with(rules, &map, |_| false)
            .unwrap_err()
            .to_string();
        assert!(blocked.contains("lock_1") && blocked.contains("lock_2"));
        map["markers"]["lock_1"] = point(350);
        map["objectives"]["lock_1"]["position"] = point(351)["position"].clone();
        assert!(check_places(rules, &map).is_ok());
        map["markers"]["lock_1"] = point(8);
        map["markers"]["lock_2"] = point(30_000_000);
        let error = check_places(rules, &map).unwrap_err().to_string();
        for part in ["2 key blocks", "lock_1", "lock_2", "29,999,984"] {
            assert!(error.contains(part), "{error}");
        }
    }
}
