//! Ghost House reads the same numbered places on any pinned map.

mod bots;
#[path = "../../../../atoll-game-sdk/examples/ghost-house/route.rs"]
mod route;

#[allow(dead_code)]
#[path = "../../../../atoll-game-sdk/examples/ghost-house/assets.rs"]
mod assets;

use std::collections::BTreeMap;

use atoll_kraken::builtin::Game;
use atoll_types::game::{PlaceKind, check_places};
use atoll_world::{GameField, MapMetadata};

use super::{Issue, KitItem, Number, NumberGroup, Values, number, stack};

pub(in crate::games) use bots::check_vaults;
pub(super) use bots::on_map;

pub(super) const EARLIER: &str =
    "This game was made with an earlier Ghost House, and you can make a new one.";

pub(super) fn numbers() -> Vec<Number> {
    use NumberGroup::{Count, Duration, Strength};

    vec![
        number(
            "ghosts",
            Count,
            "Ghosts (0 draws one per eight players)",
            (0, 3, 0),
        ),
        number(
            "keys",
            Count,
            "Keys per haunted player (0 uses group size)",
            (0, 4, 0),
        ),
        number("quota", Count, "Keys needed for light (%)", (50, 100, 75)),
        number("hide_seconds", Duration, "Hiding (seconds)", (10, 60, 20)),
        number("night_minutes", Duration, "Night (minutes)", (3, 20, 8)),
        number(
            "lights_seconds",
            Duration,
            "Lights on (seconds)",
            (60, 300, 120),
        ),
        number(
            "turn_seconds",
            Duration,
            "Turning a key (seconds)",
            (1, 10, 3),
        ),
        number(
            "ghost_damage",
            Strength,
            "Sickle damage (points)",
            (2, 20, 7),
        ),
        number(
            "ghost_health",
            Strength,
            "Ghost health per living haunted player (points)",
            (4, 40, 16),
        ),
        number("darkness", Strength, "Darkness (0 off, 1 on)", (0, 1, 1)),
        number(
            "house",
            Strength,
            "House hunts (0 never, 1 alone, 2 always)",
            (0, 2, 1),
        ),
        number(
            "rest_percent",
            Duration,
            "Power cooldowns (%)",
            (50, 200, 100),
        ),
    ]
}

pub(super) fn check(values: &Values, issues: &mut Vec<Issue>) {
    if values.players == Some(1) && values.numbers["house"] == 0 {
        issues.push(Issue::new(
            "/values/players",
            "Allow a second player or let the house hunt.",
        ));
    }
}

pub(super) fn kits(_: &Values) -> BTreeMap<String, Vec<KitItem>> {
    [
        ("ghost".into(), vec![stack(assets::SICKLE, 1, 0)]),
        ("haunted".into(), vec![stack(assets::CANDLESTICK, 1, 1)]),
    ]
    .into()
}

type Settings = BTreeMap<String, String>;

pub(super) fn settings(
    settings: &mut Settings,
    game: &Game,
    kits: &Settings,
    map: &MapMetadata,
) -> Result<(), Issue> {
    check_rules(settings, game.players.min)?;
    for side in ["ghost", "haunted"] {
        let kit = kits
            .get(side)
            .ok_or_else(|| Issue::new(format!("/settings/kit_{side}"), "Choose a kit."))?;
        settings.insert(format!("kit.{side}"), kit.clone());
    }
    settings.insert("origin".into(), "0 0 0".into());
    places(settings, map)?;
    check_deal(settings, game.players.max, sites(map, "lock").len())
}

fn check_deal(settings: &Settings, players: u32, locks: usize) -> Result<(), Issue> {
    let ghosts = settings
        .get("ghosts")
        .and_then(|n| n.parse().ok())
        .unwrap_or(0);
    let house = settings
        .get("house")
        .and_then(|n| n.parse().ok())
        .unwrap_or(1);
    let haunted = route::haunted(players as usize, ghosts, house);
    if haunted > locks {
        return Err(Issue::new(
            "/map/objectives",
            format!("Add key blocks for all {haunted} haunted players or allow fewer players."),
        ));
    }
    Ok(())
}

fn check_rules(settings: &Settings, minimum: u32) -> Result<(), Issue> {
    if settings.contains_key("hunt_minutes") {
        return Err(Issue::new("/settings/hunt_minutes", EARLIER));
    }
    if minimum < 2 && settings.get("house").is_some_and(|mode| mode == "0") {
        return Err(Issue::new(
            "/settings/house",
            "Require at least two players or let the house hunt.",
        ));
    }
    Ok(())
}

// The suite and the component draw from the same numeric order.
fn sites<'a>(map: &'a MapMetadata, group: &str) -> Vec<&'a str> {
    match group {
        "ghost" | "haunted" => numbered(&map.spawns, group),
        "lock" | "lamp" | "candle" | "door" => numbered(&map.objectives, group),
        _ => numbered(&map.markers, group),
    }
}

fn numbered<'a, T>(items: &'a BTreeMap<String, T>, group: &str) -> Vec<&'a str> {
    let prefix = format!("{group}_");
    let mut numbered: Vec<_> = items
        .keys()
        .filter_map(|id| {
            let n = id.strip_prefix(&prefix)?.parse::<usize>().ok()?;
            Some((n, id.as_str()))
        })
        .collect();
    numbered.sort_unstable();
    numbered.into_iter().map(|(_, id)| id).collect()
}

fn places(settings: &mut Settings, map: &MapMetadata) -> Result<(), Issue> {
    let rules = super::Template::GhostHouse.map_places();
    let metadata = serde_json::to_value(map)
        .map_err(|_| Issue::new("/map", "Cannot read the map description."))?;
    check_places(&rules, &metadata).map_err(|e| Issue::new("/map", e.to_string()))?;
    if let Some(bounds) = map
        .dimensions
        .get("minecraft:overworld")
        .and_then(|d| d.bounds)
    {
        let [x, y, z] = bounds.min;
        let [x2, y2, z2] = bounds.max;
        settings.insert("bounds".into(), format!("{x} {y} {z} {x2} {y2} {z2}"));
    }
    for rule in rules {
        let group = rule.name.as_str();
        let mut points = Vec::new();
        for id in sites(map, group) {
            let [x, y, z] = match rule.kind {
                PlaceKind::Spawn => map.spawns[id].position.xyz,
                PlaceKind::Marker => map.markers[id].position.xyz,
                PlaceKind::Objective => {
                    points.push(fixture(map, group, id));
                    continue;
                }
            };
            points.push(format!("{x} {y} {z}"));
        }
        rows(settings, group, points);
    }
    if settings.len() > 64 || settings.values().any(|v| v.len() > 1024) {
        return Err(Issue::new(
            "/settings",
            "Use fewer places or shorter lamp states.",
        ));
    }
    Ok(())
}

// The contract above guarantees a paired, adjacent marker for every lock.
fn fixture(map: &MapMetadata, group: &str, id: &str) -> String {
    let obj = &map.objectives[id];
    let block = |p: &atoll_world::Position| p.xyz.map(|v| v.floor() as i32);
    let [x, y, z] = block(&obj.position);
    let mut point = format!("{x} {y} {z}");
    if group == "lock" {
        let [u, _, w] = block(&map.markers[id].position);
        point.push_str(if u > x {
            " E"
        } else if u < x {
            " W"
        } else if w > z {
            " S"
        } else {
            " N"
        });
    } else if group == "lamp"
        && let Some(GameField::Text(on)) = obj.fields.get("on")
    {
        point.push(' ');
        point.push_str(on);
    }
    point
}

// Split only between whole places. Keep the unsuffixed first row even
// when later places need a second or third setting.
fn rows(settings: &mut Settings, group: &str, points: Vec<String>) {
    let mut key = group.to_owned();
    let mut n = 1;
    let mut row = String::new();
    for point in points {
        if row.len() + 1 + point.len() > 1024 {
            settings.insert(key, std::mem::take(&mut row));
            n += 1;
            key = format!("{group}.{n}");
        }
        if !row.is_empty() {
            row.push(';');
        }
        row.push_str(&point);
    }
    if !row.is_empty() {
        settings.insert(key, row);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_world::manor;

    #[test]
    fn old_numbers_are_never_reinterpreted_as_new_rules() {
        let saved = Settings::from([
            ("keys".into(), "1".into()),
            ("hunt_minutes".into(), "6".into()),
        ]);
        assert_eq!(
            check_rules(&saved, 16),
            Err(Issue::new("/settings/hunt_minutes", EARLIER))
        );
    }

    #[test]
    fn the_estate_follows_the_playable_volume_of_the_pinned_map() {
        let mut map = manor::generate(1).metadata;
        map.dimensions
            .get_mut("minecraft:overworld")
            .unwrap()
            .bounds = Some(atoll_world::MapBounds {
            min: [-90, 2, -54],
            max: [80, 105, 67],
        });
        let mut settings = Settings::new();
        places(&mut settings, &map).unwrap();
        assert_eq!(settings["bounds"], "-90 2 -54 80 105 67");
    }

    #[test]
    fn a_map_needs_only_numbered_starts_locks_and_lamps() {
        let mut map = manor::generate(1).metadata;
        map.dimensions
            .get_mut("minecraft:overworld")
            .unwrap()
            .bounds = None;
        map.spawns.retain(|name, _| {
            matches!(
                name.as_str(),
                "ghost_1"
                    | "ghost_2"
                    | "ghost_3"
                    | "haunted_1"
                    | "haunted_2"
                    | "haunted_3"
                    | "haunted_4"
            )
        });
        map.players.max = 7;
        map.markers.retain(|id, _| id.starts_with("lock_"));
        let mut lamp = map.objectives["lamp_1"].clone();
        map.objectives.retain(|_, o| o.kind == "lock");
        lamp.fields
            .insert("on".into(), GameField::Text("minecraft:sea_lantern".into()));
        for i in 1..=160 {
            lamp.position.xyz = [f64::from(350 + i), -20., 12.];
            map.objectives.insert(format!("lamp_{i}"), lamp.clone());
        }
        let mut settings: Settings = numbers()
            .into_iter()
            .map(|field| (field.name.into(), field.default.to_string()))
            .collect();
        places(&mut settings, &map).unwrap();
        assert!(settings.len() + 3 <= 64 && settings.values().all(|v| v.len() <= 1024));
        assert_eq!(settings["haunted"].split(';').count(), 4);
        assert_eq!(settings["ghost"].split(';').count(), 3);
        assert_eq!(settings["lock"].split(';').count(), 32);
        assert!(!settings.contains_key("door"));
        assert!(!settings.contains_key("candle"));
        let mut lamps = settings["lamp"].split(';').collect::<Vec<_>>();
        for row in (2..).map_while(|n| settings.get(&format!("lamp.{n}"))) {
            lamps.extend(row.split(';'));
        }
        assert_eq!(lamps.len(), 160);
        assert_eq!(lamps[159], "510 -20 12 minecraft:sea_lantern");
    }

    #[test]
    fn every_haunted_player_needs_a_key_block() {
        let mut settings = Settings::new();
        assert!(
            check_deal(&settings, 16, 12)
                .unwrap_err()
                .message
                .contains("14 haunted")
        );
        check_deal(&settings, 16, 14).unwrap();
        settings.insert("house".into(), "2".into());
        assert!(check_deal(&settings, 16, 15).is_err());
        settings.insert("house".into(), "1".into());
        settings.insert("ghosts".into(), "3".into());
        check_deal(&settings, 16, 13).unwrap();
    }

    #[test]
    fn missing_places_name_the_group_and_count() {
        let mut map = manor::generate(1).metadata;
        for i in [3, 5, 11] {
            map.markers.remove(&format!("lock_{i}"));
        }
        let check = |map: &MapMetadata| places(&mut Settings::new(), map).unwrap_err();
        assert!(check(&map).message.contains("3 problems with lock_…"));
        map.objectives.retain(|_, obj| obj.kind != "lock");
        assert!(check(&map).message.contains("12 key blocks (lock_…)"));
        map.spawns.retain(|name, _| !name.starts_with("ghost_"));
        let all = check(&map).message;
        assert!(
            all.contains("3 ghost starts (ghost_…)") && all.contains("12 key blocks"),
            "{all}"
        );
    }

    #[test]
    fn lamps_cannot_overwrite_a_vault_or_inject_another_place() {
        let mut map = manor::generate(1).metadata;
        let lock = map.objectives["lock_1"].position.clone();
        let lamp = map.objectives.get_mut("lamp_1").unwrap();
        lamp.fields.insert(
            "on".into(),
            GameField::Text("minecraft:sea_lantern;0 0 0".into()),
        );
        assert!(
            places(&mut Settings::new(), &map)
                .unwrap_err()
                .message
                .contains("on field of lamp_1")
        );
        let lamp = map.objectives.get_mut("lamp_1").unwrap();
        lamp.fields.clear();
        lamp.position = lock;
        assert!(
            places(&mut Settings::new(), &map)
                .unwrap_err()
                .message
                .contains("different block")
        );
    }
}
