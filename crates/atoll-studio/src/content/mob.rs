//! What a mob definition adds to its rig: the hitboxes in the pose of the
//! timeline and the behavior as text. Hitboxes are resolved like on the
//! server, so a box follows the same bone here and in game.

use std::collections::BTreeMap;

use atoll_content::{Goal, Mob};
use atoll_model::rig::{Affine, HitboxShape};
use dioxus::prelude::*;

use super::{
    Shared,
    facts::{Rows, rounded, short},
    model::{Finding, Loaded},
    raster::{Line, corner_edges},
};

const HITBOX: [u8; 3] = [0xec, 0x48, 0x99];

/// The eight corners of every hitbox in a pose of the rig. The lowest bit of
/// a corner's index chooses the X side, the next one Y, then Z. A box on a
/// bone that the model does not have is left out, see [`problems`].
pub(crate) fn boxes(mob: &Mob, loaded: &Loaded, worlds: &[Affine]) -> Vec<[[f64; 3]; 8]> {
    let resolve = |hitbox| {
        let shape = HitboxShape::resolve(hitbox, &loaded.rig, &loaded.model().bones).ok()?;
        let frame = match shape.node {
            Some(node) => *worlds.get(node)?,
            None => Affine::IDENTITY,
        };
        Some(std::array::from_fn(|corner| {
            frame.transform_point(std::array::from_fn(|axis| {
                if corner >> axis & 1 == 1 {
                    shape.max[axis]
                } else {
                    shape.min[axis]
                }
            }))
        }))
    };
    mob.hitboxes.iter().filter_map(resolve).collect()
}

/// The hitboxes as guide lines, with their text legend.
pub(crate) fn outlines(mob: &Mob, loaded: &Loaded, worlds: &[Affine]) -> (Vec<Line>, String) {
    let boxes = boxes(mob, loaded, worlds);
    let legend = format!("Pink: {}", hitboxes(boxes.len()));
    let lines = boxes
        .into_iter()
        .flat_map(|corners| corner_edges(corners, HITBOX));
    (lines.collect(), legend)
}

fn hitboxes(n: usize) -> String {
    if n == 1 {
        "1 hitbox".into()
    } else {
        format!("{n} hitboxes")
    }
}

/// Bones and clips that the mob names and the model does not have. The pack
/// compiler refuses them.
pub(crate) fn problems(mob: &Mob, loaded: &Loaded) -> Vec<Finding> {
    let error = |path: String, message: String| Finding {
        severity: "error",
        path,
        message,
    };
    let model = loaded.model();
    let bones = mob.hitboxes.iter().enumerate().filter_map(|(i, hitbox)| {
        let cause = HitboxShape::resolve(hitbox, &loaded.rig, &model.bones).err()?;
        Some(error(
            format!("/hitboxes/{i}/bone"),
            format!("This {cause}. No pack can be built with it."),
        ))
    });
    let clips = mob
        .animations
        .named()
        .filter(|(_, clip)| !model.animations.iter().any(|known| known.name == *clip))
        .map(|(field, clip)| {
            error(
                format!("/animations/{field}"),
                format!("The model has no clip {clip}. No pack can be built with it."),
            )
        });
    bones.chain(clips).collect()
}

fn triple(values: [f64; 3], separator: &str) -> String {
    values.map(|value| rounded(value, 4)).join(separator)
}

/// Every hitbox in numbers, in the order of the definition.
#[component]
pub(crate) fn HitboxTable(mob: Shared<Mob>) -> Element {
    let rows = mob.0.hitboxes.iter().map(|hitbox| {
        let (min, max) = (hitbox.min.map(f64::from), hitbox.max.map(f64::from));
        let size = std::array::from_fn(|axis| max[axis] - min[axis]);
        let bone = hitbox.bone.as_deref();
        [
            bone.map_or_else(|| "The mob".to_owned(), |bone| format!("Bone {bone}")),
            triple(size, " × "),
            triple(min, ", "),
            format!("× {}", hitbox.damage),
        ]
    });
    rsx! {
        div { class: "ui-data-scroll", role: "region", aria_label: "Hitboxes", tabindex: "0",
            table {
                caption { "Hitboxes, in blocks" }
                thead { tr {
                    th { scope: "col", "Hitbox" }
                    th { scope: "col", "Follows" }
                    th { scope: "col", "Width × height × depth" }
                    th { scope: "col", "Offset of the lower corner" }
                    th { scope: "col", "Damage" }
                } }
                tbody {
                    for (index, cells) in rows.enumerate() {
                        tr { key: "{index}", th { scope: "row", "{index + 1}" }
                            for (column, cell) in cells.into_iter().enumerate() { td { key: "{column}", "{cell}" } }
                        }
                    }
                }
            }
        }
        p { class: "ui-field-help", "The offset is from the pivot of the bone, or from the feet of the mob." }
    }
}

/// A number of ticks with its time.
fn ticks(n: u32) -> String {
    let unit = if n == 1 { "tick" } else { "ticks" };
    format!("{n} {unit} ({} s)", short(f64::from(n) / 20.))
}

fn blocks(n: f32) -> String {
    format!("{n} {}", if n == 1. { "block" } else { "blocks" })
}

fn goal(goal: &Goal) -> String {
    match goal {
        Goal::Melee {
            reach,
            cooldown_ticks,
            range,
        } => format!(
            "Melee: walks to a player within {} and strikes within {}, at most every {}",
            blocks(*range),
            blocks(*reach),
            ticks(*cooldown_ticks)
        ),
        Goal::LookAtPlayer { range } => {
            format!(
                "Look at player: turns to a player within {}",
                blocks(*range)
            )
        }
        Goal::Wander { radius } => {
            format!("Wander: walks within {} of its home", blocks(*radius))
        }
    }
}

/// Stats, goals in their order, drops and spawn rules as rows of label and
/// value. `items` has the keys of the items that the mob drops, by ID.
pub(crate) fn behavior(mob: &Mob, items: &BTreeMap<String, String>) -> Vec<(String, String)> {
    let stats = &mob.stats;
    let clip = |name: Option<&String>| {
        name.map_or_else(|| "The bind pose".to_owned(), |name| format!("Clip {name}"))
    };
    let clips = &mob.animations;
    let mut rows: Vec<(String, String)> = [
        ("Health", stats.max_health.to_string()),
        (
            "Movement speed",
            format!(
                "{} blocks per tick ({} per second)",
                stats.movement_speed,
                short(f64::from(stats.movement_speed) * 20.)
            ),
        ),
        ("Attack damage", stats.attack_damage.to_string()),
        ("Protected after a hit", ticks(stats.hurt_cooldown_ticks)),
        (
            "Body, width × height",
            format!("{} × {} blocks", mob.body.width, mob.body.height),
        ),
        ("While it stands", clip(clips.idle.as_ref())),
        // Like the server, which has no other clip to play then.
        (
            "While it walks",
            clip(clips.walk.as_ref().or(clips.idle.as_ref())),
        ),
    ]
    .map(|(label, value)| (label.to_owned(), value))
    .into();
    let mut list = |name: &str, none: &str, values: Vec<String>| {
        if values.is_empty() {
            rows.push((format!("{name}s"), none.to_owned()));
        }
        for (index, value) in values.into_iter().enumerate() {
            rows.push((format!("{name} {}", index + 1), value));
        }
    };
    list(
        "Goal",
        "None. The mob stands still",
        mob.goals.iter().map(goal).collect(),
    );
    let drops = mob.drops.iter().map(|drop| {
        let id = drop.item.to_string();
        let count = if drop.min == drop.max {
            drop.min.to_string()
        } else {
            format!("{} to {}", drop.min, drop.max)
        };
        let percent = f64::from(drop.chance) * 100.;
        let chance = if percent > 0. && percent < 0.005 {
            "less than 0.01".to_owned()
        } else {
            short(percent)
        };
        format!(
            "{count} of {}, chance {chance} %",
            items.get(&id).unwrap_or(&id)
        )
    });
    list("Drop", "None", drops.collect());
    let rules = mob.spawn_rules.iter().map(|rule| {
        format!(
            "{}, light {} to {}, weight {}, at most {} alive",
            rule.biome, rule.min_light, rule.max_light, rule.weight, rule.max_alive
        )
    });
    list(
        "Spawn rule",
        "None. The mob appears only through mob.spawn",
        rules.collect(),
    );
    rows
}

/// What the mob does, to read. The entry editor changes it.
#[component]
pub(crate) fn Behavior(mob: Shared<Mob>, items: Shared<BTreeMap<String, String>>) -> Element {
    rsx! { Rows { caption: "Behavior", rows: behavior(&mob.0, &items.0) } }
}
