//! What a mob definition adds to its rig: the hitboxes in the pose of the
//! timeline and the behavior as text. Hitboxes are resolved like on the
//! server, so a box follows the same bone here and in game.

use atoll_content::Mob;
use atoll_model::rig::{Affine, HitboxShape};
use dioxus::prelude::*;

use super::{
    Shared,
    facts::short,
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
    values.map(short).join(separator)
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
