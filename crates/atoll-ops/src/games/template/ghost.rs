//! Settings, kits and pinned map fixtures for Ghost House.

mod bots;

#[allow(dead_code)]
#[path = "../../../../atoll-game-sdk/examples/ghost-house/tuning.rs"]
mod tuning;

// The vanilla props have one source of truth in the game. The template needs
// the two equipped kits, not the sounds or the items given out during play.
#[allow(dead_code)]
#[path = "../../../../atoll-game-sdk/examples/ghost-house/assets.rs"]
mod assets;

use std::collections::BTreeMap;

use atoll_kraken::builtin::Game;
use atoll_world::MapMetadata;

use super::{Issue, KitItem, Number, NumberGroup, Values, number, stack};

pub(super) use bots::scenario;

pub(super) fn numbers() -> Vec<Number> {
    use NumberGroup::{Count, Duration, Strength};

    let mut fields = vec![
        number(
            "wish_seconds",
            Duration,
            "Choose a side (seconds, 0 skips the question)",
            (0, 20, 8),
        ),
        number("hide_seconds", Duration, "Hiding (seconds)", (20, 120, 45)),
        number("hunt_minutes", Duration, "Hunt (minutes)", (3, 20, 6)),
        number(
            "escape_seconds",
            Duration,
            "Escape (seconds)",
            (60, 300, 120),
        ),
        number("end_seconds", Duration, "Results (seconds)", (4, 30, 10)),
        number(
            "choice_seconds",
            Duration,
            "Choose a kind (seconds)",
            (1, 20, 15),
        ),
        number(
            "open_seconds",
            Duration,
            "Open a lock (seconds)",
            (1, 10, 3),
        ),
        number(
            "reconnect_seconds",
            Duration,
            "Time to return (seconds)",
            (1, 90, 30),
        ),
        number(
            "knock_seconds",
            Duration,
            "Lost soul knock cooldown (seconds)",
            (1, 120, 20),
        ),
        number(
            "runner_cooldown",
            Duration,
            "Runner cooldown (seconds)",
            (1, 120, 20),
        ),
        number(
            "shade_cooldown",
            Duration,
            "Shade cooldown (seconds)",
            (1, 120, 45),
        ),
        number(
            "medium_cooldown",
            Duration,
            "Medium cooldown (seconds)",
            (1, 120, 40),
        ),
        number(
            "locksmith_cooldown",
            Duration,
            "Locksmith cooldown (seconds)",
            (1, 120, 45),
        ),
        number(
            "medic_cooldown",
            Duration,
            "Medic cooldown (seconds)",
            (1, 120, 60),
        ),
        number(
            "trapper_cooldown",
            Duration,
            "Trapper cooldown (seconds)",
            (1, 120, 50),
        ),
        number(
            "shriek_cooldown",
            Duration,
            "Shriek cooldown (seconds)",
            (1, 120, 30),
        ),
        number(
            "sight_cooldown",
            Duration,
            "Soul sight cooldown (seconds)",
            (1, 120, 60),
        ),
        number(
            "frenzy_cooldown",
            Duration,
            "Frenzy cooldown (seconds)",
            (1, 120, 45),
        ),
        number(
            "step_cooldown",
            Duration,
            "Phantom step cooldown (seconds)",
            (1, 120, 35),
        ),
        number(
            "shade_seconds",
            Duration,
            "Invisibility (seconds)",
            (1, 30, 5),
        ),
        number(
            "medium_seconds",
            Duration,
            "Sense a ghost (seconds)",
            (1, 30, 5),
        ),
        number(
            "locksmith_seconds",
            Duration,
            "Trail of light (seconds)",
            (1, 30, 5),
        ),
        number(
            "trap_seconds",
            Duration,
            "Trap slowdown (seconds)",
            (1, 30, 3),
        ),
        number(
            "shriek_seconds",
            Duration,
            "Shriek effects (seconds)",
            (1, 30, 3),
        ),
        number(
            "sight_seconds",
            Duration,
            "Soul sight (seconds)",
            (1, 30, 3),
        ),
        number("frenzy_seconds", Duration, "Frenzy (seconds)", (1, 30, 6)),
        number(
            "unseen_seconds",
            Duration,
            "Ghost unseen before silence (seconds)",
            (5, 90, 30),
        ),
        number("silence_seconds", Duration, "Silence (seconds)", (1, 5, 2)),
        number(
            "whisper_min_seconds",
            Duration,
            "Shortest gap between whispers (seconds)",
            (10, 90, 40),
        ),
        number(
            "whisper_max_seconds",
            Duration,
            "Longest gap between whispers (seconds)",
            (40, 180, 90),
        ),
        number(
            "candle_delay_seconds",
            Duration,
            "Relight candles after (seconds)",
            (1, 12, 4),
        ),
        number(
            "heartbeat_fast_ticks",
            Duration,
            "Nearest heartbeat interval (ticks)",
            (4, 15, 8),
        ),
        number(
            "heartbeat_slow_ticks",
            Duration,
            "Farthest heartbeat interval (ticks)",
            (16, 60, 30),
        ),
        number(
            "ghosts",
            Count,
            "Ghosts (0 picks one per eight players)",
            (0, 3, 0),
        ),
        number(
            "house",
            Strength,
            "House hunts (0 never, 1 alone, 2 always)",
            (0, 2, 1),
        ),
        number("colours", Count, "Key colours", (2, 4, 4)),
        number(
            "turns",
            Count,
            "Turns per haunted player (0 scales with group size)",
            (0, 4, 0),
        ),
        number("quota", Count, "Required key turns (%)", (50, 100, 80)),
        number("keys", Count, "Keys (0 hidden, 1 carried)", (0, 1, 1)),
        number("arrows", Count, "Arrows at escape", (0, 5, 2)),
        number(
            "weapon",
            Strength,
            "Ghost weapon (0 sword, 1 axe, 2 scythe)",
            (0, 2, 0),
        ),
        number(
            "base_health",
            Strength,
            "Ghost starting health points",
            (2, 100, 20),
        ),
        number(
            "health",
            Strength,
            "Extra health points per haunted player",
            (2, 20, 8),
        ),
        number(
            "dash_speed",
            Strength,
            "Dash speed (tenths of a block per tick)",
            (5, 30, 15),
        ),
        number("heal_hearts", Strength, "Hearts restored", (1, 10, 4)),
        number(
            "heal_radius",
            Strength,
            "Healing radius (blocks)",
            (1, 16, 5),
        ),
        number("trap_radius", Strength, "Trap radius (blocks)", (1, 4, 1)),
        number("trap_slow", Strength, "Trap slowness level", (1, 5, 3)),
        number(
            "shriek_radius",
            Strength,
            "Shriek radius (blocks)",
            (1, 12, 4),
        ),
        number("shriek_range", Strength, "Wisp throw (blocks)", (1, 24, 12)),
        number("shriek_slow", Strength, "Shriek slowness level", (1, 5, 2)),
        number(
            "frenzy_strength",
            Strength,
            "Frenzy strength level",
            (1, 5, 1),
        ),
        number("frenzy_speed", Strength, "Frenzy speed level", (1, 5, 1)),
        number("step_range", Strength, "Phantom step (blocks)", (1, 16, 8)),
        number(
            "heartbeat_range",
            Strength,
            "Heartbeat range (blocks)",
            (8, 48, 24),
        ),
        number(
            "medium_bonus",
            Strength,
            "Medium extra heartbeat range (%)",
            (0, 100, 50),
        ),
        number(
            "candle_range",
            Strength,
            "Candle range (blocks)",
            (1, 14, 7),
        ),
        number(
            "breath_range",
            Strength,
            "Cold breath range (blocks)",
            (1, 24, 12),
        ),
        number(
            "silence_range",
            Strength,
            "Silence range (blocks)",
            (2, 20, 10),
        ),
        number(
            "face",
            Strength,
            "Face when caught (0 off, 1 on)",
            (0, 1, 1),
        ),
    ];
    for &(_, row) in tuning::ROWS {
        fields.extend(
            row.iter()
                .map(|&(key, label, bounds)| number(key, Strength, label, bounds)),
        );
    }
    fields
}

pub(super) fn check(values: &Values, issues: &mut Vec<Issue>) {
    if values.players == Some(1) && values.numbers["house"] == 0 {
        issues.push(Issue::new(
            "/values/players",
            "allow a second player or let the house hunt",
        ));
    }
    if values.numbers["whisper_min_seconds"] > values.numbers["whisper_max_seconds"] {
        issues.push(Issue::new(
            "/values/numbers/whisper_max_seconds",
            "choose at least the shortest gap between whispers",
        ));
    }
}

pub(super) fn kits(values: &Values) -> BTreeMap<String, Vec<KitItem>> {
    let weapon = assets::WEAPON[values.numbers["weapon"] as usize];
    let mut ghost = vec![stack(weapon, 1, 0)];
    for (slot, item) in (1..).zip(assets::GHOST_ITEMS) {
        ghost.push(stack(item, 1, slot));
    }
    let mut escape = vec![stack(assets::SWORD, 1, 1), stack(assets::BOW, 1, 2)];
    let arrows = values.numbers["arrows"] as u8;
    if arrows > 0 {
        escape.push(stack(assets::ARROW, arrows, 3));
    }
    [("ghost".into(), ghost), ("escape".into(), escape)].into()
}

type Settings = BTreeMap<String, String>;

// Keep the release and Studio names explicit. Pack related values only at the
// guest boundary, which accepts up to 64 settings of 1024 bytes each.
fn pack(settings: &mut Settings, name: &str, keys: &[&str]) -> Result<(), Issue> {
    let parts = keys
        .iter()
        .map(|key| {
            settings
                .remove(*key)
                .ok_or_else(|| Issue::new(format!("/settings/{key}"), "set this number"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    settings.insert(name.into(), parts.join(" "));
    Ok(())
}

pub(super) fn settings(
    settings: &mut Settings,
    game: &Game,
    kits: &Settings,
    map: &MapMetadata,
) -> Result<(), Issue> {
    if game.players.max < 2 && settings.get("house").is_some_and(|mode| mode == "0") {
        return Err(Issue::new(
            "/settings/house",
            "allow a second player or let the house hunt",
        ));
    }
    for &(name, row) in tuning::ROWS {
        let keys = row.iter().map(|&(key, _, _)| key).collect::<Vec<_>>();
        // Editions made before solo play have no such declarations.
        if keys.iter().any(|&key| settings.contains_key(key)) {
            pack(settings, name, &keys)?;
        }
    }
    let mut clocks = vec![
        "hide_seconds",
        "hunt_minutes",
        "escape_seconds",
        "end_seconds",
        "choice_seconds",
        "open_seconds",
        "reconnect_seconds",
        "knock_seconds",
    ];
    // Keep the original eight positions, including for older definitions
    // that do not declare a wish window.
    if settings.contains_key("wish_seconds") {
        clocks.push("wish_seconds");
    }
    pack(settings, "timing", &clocks)?;
    pack(
        settings,
        "ranges",
        &[
            "heartbeat_range",
            "candle_range",
            "breath_range",
            "silence_range",
            "heartbeat_fast_ticks",
            "heartbeat_slow_ticks",
            "medium_bonus",
        ],
    )?;
    for (key, options) in [
        ("keys", &["hidden", "carried"][..]),
        ("weapon", &["sword", "axe", "scythe"][..]),
        ("face", &["false", "true"][..]),
    ] {
        let name = settings
            .get(key)
            .and_then(|v| v.parse::<usize>().ok())
            .and_then(|i| options.get(i))
            .ok_or_else(|| Issue::new(format!("/settings/{key}"), "select an available option"))?;
        settings.insert(key.into(), (*name).into());
    }
    for kind in ["ghost", "escape"] {
        let spec = kits
            .get(kind)
            .ok_or_else(|| Issue::new(format!("/settings/kit_{kind}"), "select a kit"))?;
        settings.insert(format!("kit.{kind}"), spec.clone());
    }
    for (group, minimum) in [
        ("ghost", 3),
        ("haunted", 12),
        ("key", 24),
        ("lock", 16),
        ("exit", 2),
        ("lamp", 1),
        ("candle", 1),
        ("door", 1),
        ("sound", 1),
        ("sound_upstairs", 1),
        ("sound_cellar", 1),
    ] {
        let mut points = Vec::new();
        let mut ids = sites(map, group);
        if group == "haunted" {
            // Co-op can fill all sixteen seats. Older maps have three
            // neutral starts, all in the same hall as the haunted.
            ids.extend(["arrival", "arrival_2", "arrival_3"]);
            if map.spawns.contains_key("arrival_4") {
                ids.push("arrival_4");
            }
        }
        for id in ids {
            let at = match group {
                "ghost" | "haunted" => map
                    .spawns
                    .get(id)
                    .filter(|_| game.map.spawns.contains_key(id))
                    .map(|spawn| spawn.position.xyz)
                    .ok_or_else(|| Issue::new("/map/spawns", format!("declare the spawn {id}")))?,
                "lock" | "lamp" | "candle" | "door" => map
                    .objectives
                    .get(id)
                    .filter(|obj| {
                        obj.kind == group && game.map.objectives.iter().any(|key| key == id)
                    })
                    .map(|obj| obj.position.xyz.map(f64::floor))
                    .ok_or_else(|| {
                        Issue::new("/map/objectives", format!("declare the fixture {id}"))
                    })?,
                "exit" if !game.map.regions.iter().any(|key| key == id) => {
                    return Err(Issue::new("/map/regions", format!("declare the exit {id}")));
                }
                _ => map.markers[id].position.xyz,
            };
            let [x, y, z] = at;
            if group == "lock" {
                // A plate is set into a wall. Its marker is the floor tile
                // on the room side, even when approached from the side.
                let [u, _, w] = map.markers[id].position.xyz.map(f64::floor);
                let face = match [(u - x) as i32, (w - z) as i32] {
                    [1, 0] => "E",
                    [-1, 0] => "W",
                    [0, 1] => "S",
                    [0, -1] => "N",
                    _ => {
                        return Err(Issue::new(
                            "/map/markers",
                            format!("put {id} next to its plate"),
                        ));
                    }
                };
                points.push(format!("{x} {y} {z} {face}"));
            } else {
                points.push(format!("{x} {y} {z}"));
            }
        }
        if points.len() < minimum {
            return Err(Issue::new(
                "/map/id",
                format!("the manor needs at least {minimum} {group} markers"),
            ));
        }
        settings.insert(group.into(), points.join(";"));
    }
    settings.insert("origin".into(), "0 0 0".into());
    settings.insert("scoreboard".into(), assets::SCOREBOARD.join(" "));
    if settings.len() > 64 || settings.values().any(|v| v.len() > 1024) {
        return Err(Issue::new(
            "/settings",
            "the game settings exceed the host limit",
        ));
    }
    Ok(())
}

// The suite and the component draw from the same ordered lists. Read lock
// plates west to east, and keys storey by storey towards the entrance level.
fn sites<'a>(map: &'a MapMetadata, group: &str) -> Vec<&'a str> {
    let prefix = if group == "sound" {
        "sound_outside_".into()
    } else {
        format!("{group}_")
    };
    let mut ids: Vec<_> = map
        .markers
        .keys()
        .filter_map(|id| {
            let suffix = id.strip_prefix(&prefix)?;
            let number = suffix.parse::<usize>().ok();
            (number.is_some() || group == "exit").then_some(id.as_str())
        })
        .collect();
    ids.sort_by_key(|id| {
        let [x, y, _] = map.markers[*id].position.xyz;
        let order = match group {
            "key" => -(y - 64.0).abs() as i32,
            "lock" => x.floor() as i32,
            _ => 0,
        };
        (order, id[prefix.len()..].parse::<usize>().ok())
    });
    ids
}
