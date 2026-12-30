//! Ghost House reads the same numbered places on any pinned map.

mod bots;
#[path = "../../../../atoll-game-sdk/examples/ghost-house/route.rs"]
mod route;

#[allow(dead_code)]
#[path = "../../../../atoll-game-sdk/examples/ghost-house/assets.rs"]
mod assets;

use std::collections::{BTreeMap, BTreeSet};

use atoll_kraken::builtin::Game;
use atoll_world::{GameField, MapMetadata, Position};

use super::{Issue, KitItem, Number, NumberGroup, Values, number, stack};

pub(in crate::games) use bots::pinned;
pub(super) use bots::scenario;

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
    check_rules(settings, game.players.max)?;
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

fn check_rules(settings: &Settings, players: u32) -> Result<(), Issue> {
    if settings.contains_key("hunt_minutes") {
        return Err(Issue::new("/settings/hunt_minutes", EARLIER));
    }
    if players < 2 && settings.get("house").is_some_and(|mode| mode == "0") {
        return Err(Issue::new(
            "/settings/house",
            "Allow a second player or let the house hunt.",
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

fn coordinates(id: &str, position: &Position) -> Result<[f64; 3], Issue> {
    let [x, y, z] = position.xyz;
    if position.dimension != "minecraft:overworld"
        || !(x.abs() <= 29_999_984.0 && z.abs() <= 29_999_984.0 && (-64.0..320.0).contains(&y))
    {
        return Err(Issue::new(
            "/map",
            format!("Move {id} inside the Overworld."),
        ));
    }
    Ok(position.xyz)
}

fn places(settings: &mut Settings, map: &MapMetadata) -> Result<(), Issue> {
    if let Some(bounds) = map
        .dimensions
        .get("minecraft:overworld")
        .and_then(|d| d.bounds)
    {
        let [x, y, z] = bounds.min;
        let [x2, y2, z2] = bounds.max;
        settings.insert("bounds".into(), format!("{x} {y} {z} {x2} {y2} {z2}"));
    }
    let mut blocks = BTreeSet::new();
    for (group, kind, min, max) in [
        ("haunted", "spawn", 4, 16),
        ("ghost", "spawn", 3, 12),
        ("lock", "objective", 12, 32),
        ("lamp", "objective", 1, 160),
        ("candle", "objective", 0, 24),
        ("door", "objective", 0, 24),
        ("sound_outside", "marker", 0, 8),
        ("sound_upstairs", "marker", 0, 8),
        ("sound_cellar", "marker", 0, 8),
    ] {
        let ids = sites(map, group);
        let path = format!("/map/{kind}s");
        if ids.len() < min {
            return Err(missing(group, kind, min - ids.len()));
        }
        if ids.len() > max {
            return Err(Issue::new(
                path,
                format!("Use at most {max} {kind}s named {group}_…"),
            ));
        }
        if group == "lock" {
            let count = ids
                .iter()
                .filter(|&&id| !map.markers.contains_key(id))
                .count();
            if count > 0 {
                return Err(missing("lock", "marker", count));
            }
        }

        let mut points = Vec::new();
        for (i, id) in ids.into_iter().enumerate() {
            if id != format!("{group}_{}", i + 1) {
                return Err(Issue::new(
                    path,
                    format!("Number {group}_… from 1 without gaps."),
                ));
            }
            if kind == "objective" {
                points.push(fixture(map, group, id, &mut blocks)?);
            } else {
                let position = if kind == "spawn" {
                    &map.spawns[id].position
                } else {
                    &map.markers[id].position
                };
                let [x, y, z] = coordinates(id, position)?;
                let point = format!("{x} {y} {z}");
                if points.contains(&point) {
                    return Err(Issue::new(path, format!("Give {id} its own position.")));
                }
                points.push(point);
            }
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

fn fixture(
    map: &MapMetadata,
    group: &str,
    id: &str,
    blocks: &mut BTreeSet<[i32; 3]>,
) -> Result<String, Issue> {
    let obj = &map.objectives[id];
    let path = format!("/map/objectives/{id}");
    if obj.kind != group {
        return Err(Issue::new(
            format!("{path}/kind"),
            format!("Set the kind of {id} to {group}."),
        ));
    }
    let block = |p| coordinates(id, p).map(|xyz| xyz.map(|v| v.floor() as i32));
    let [x, y, z] = block(&obj.position)?;
    if !blocks.insert([x, y, z]) {
        return Err(Issue::new(path, format!("Give {id} its own block.")));
    }
    let mut point = format!("{x} {y} {z}");
    if group == "lock" {
        let [u, v, w] = block(&map.markers[id].position)?;
        point.push_str(match [u - x, v - y, w - z] {
            [1, -1 | 0, 0] => " E",
            [-1, -1 | 0, 0] => " W",
            [0, -1 | 0, 1] => " S",
            [0, -1 | 0, -1] => " N",
            _ => {
                return Err(Issue::new(
                    format!("/map/markers/{id}"),
                    format!("Put the {id} marker on the floor in front of its vault."),
                ));
            }
        });
    } else if group == "lamp"
        && let Some(field) = obj.fields.get("on")
    {
        let issue = || {
            Issue::new(
                format!("{path}/fields/on"),
                format!("Name the block state for {id} as text."),
            )
        };
        let GameField::Text(on) = field else {
            return Err(issue());
        };
        if on.is_empty()
            || on.len() > 256
            || !on
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"_:/.-[]=,".contains(&c))
        {
            return Err(issue());
        }
        point.push(' ');
        point.push_str(on);
    }
    Ok(point)
}

fn missing(group: &str, kind: &str, count: usize) -> Issue {
    let plural = if count == 1 { "" } else { "s" };
    Issue::new(
        format!("/map/{kind}s"),
        format!("Add {count} more {kind}{plural} named {group}_…"),
    )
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
        assert_eq!(check(&map).message, "Add 3 more markers named lock_…");
        map.objectives.retain(|_, obj| obj.kind != "lock");
        assert_eq!(check(&map).message, "Add 12 more objectives named lock_…");
        map.spawns.retain(|name, _| !name.starts_with("ghost_"));
        assert_eq!(check(&map).message, "Add 3 more spawns named ghost_…");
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
        assert_eq!(
            places(&mut Settings::new(), &map).unwrap_err().path,
            "/map/objectives/lamp_1/fields/on"
        );
        let lamp = map.objectives.get_mut("lamp_1").unwrap();
        lamp.fields.clear();
        lamp.position = lock;
        assert_eq!(
            places(&mut Settings::new(), &map).unwrap_err().path,
            "/map/objectives/lamp_1"
        );
    }
}
