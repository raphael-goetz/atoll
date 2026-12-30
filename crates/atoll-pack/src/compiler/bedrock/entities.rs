use std::collections::BTreeMap;

use atoll_content::{AssetRef, ContentId, Definition, FurnitureDisplay, MobAnimations};
use atoll_model::bedrock::{self, Baked};
use serde_json::{Value, json};

use super::{Builder, Diagnostic, DiagnosticCode, EntityDefinition, Renderer, items};

// Use the same embedded overrides and relative bindings that the Java bake
// resolved. Only textures on visible geometry were read and checked there.
pub(super) fn bake(
    source: &Renderer<'_>,
    asset: &AssetRef,
    bindings: &BTreeMap<String, AssetRef>,
    stem: &str,
) -> Result<Baked, Diagnostic> {
    let path = "/bedrock/model";
    let bytes = source.read(asset, path, DiagnosticCode::UnresolvedModel)?;
    let (model, _) = source.import_rig(asset, bindings, &bytes, path)?;
    let mut sprites = BTreeMap::new();
    for hash in model.textures.iter().filter_map(|t| t.hash.as_ref()) {
        let path = format!("assets/atoll/textures/rig/{hash}.png");
        if let Some(texture) = source.files.get(&path) {
            sprites
                .entry(hash.clone())
                .or_insert_with(|| texture.clone());
        }
    }
    bedrock::bake(&model, stem, &sprites).map_err(|_| {
        Diagnostic::error(
            DiagnosticCode::UnsupportedFeature,
            path,
            "Bedrock cannot show this model with its current textures or transforms.",
        )
    })
}

struct Visual {
    stem: String,
    clips: BTreeMap<String, String>,
    emissive: bool,
    placed: bool,
}

fn resources(
    out: &mut Builder<'_>,
    id: ContentId,
    stem: String,
    mut baked: Baked,
    display: Option<&FurnitureDisplay>,
) -> Result<Visual, Diagnostic> {
    for warning in baked.warnings {
        out.warn(id, warning);
    }
    let display = display.filter(|d| **d != FurnitureDisplay::default());
    if let Some(placement) = display {
        let [x, y, z] = placement.translation.map(|v| v * 16.);
        let [pitch, yaw, roll] = placement.rotation;
        baked.animations["animations"][format!("animation.atoll.{stem}.place")] = json!({
            "loop":true,"bones":{"root":{
                "position":[-x,y,z],"rotation":[-pitch,-yaw,roll],"scale":placement.scale
            }}
        });
    }
    if !baked.clips.is_empty() || display.is_some() {
        out.json(
            format!("animations/{stem}.animation.json"),
            &baked.animations,
        )?;
    }
    out.put(format!("textures/entity/{stem}.png"), baked.texture)?;
    out.json(format!("models/entity/{stem}.geo.json"), &baked.geometry)?;
    Ok(Visual {
        stem,
        clips: baked.clips,
        emissive: baked.emissive,
        placed: display.is_some(),
    })
}

fn client(
    out: &mut Builder<'_>,
    id: ContentId,
    visual: &Visual,
    motion: Option<&MobAnimations>,
) -> Result<(), Diagnostic> {
    let mut animations = BTreeMap::new();
    let mut animate = Vec::new();
    let stem = &visual.stem;
    if visual.placed {
        animations.insert("place".into(), format!("animation.atoll.{stem}.place"));
        animate.push(json!("place"));
    }
    for (n, (name, clip)) in visual.clips.iter().enumerate() {
        let alias = format!("a{n}");
        animations.insert(alias.clone(), clip.clone());
        if let Some(motion) = motion {
            let idle = motion.idle.as_ref() == Some(name);
            let walk = motion.walk.as_ref() == Some(name);
            match (idle, walk) {
                (true, true) => animate.push(json!(alias)),
                (true, false) => animate.push(json!({(alias):"q.ground_speed <= 0.01"})),
                (false, true) => animate.push(json!({(alias):"q.ground_speed > 0.01"})),
                _ => {}
            }
        }
    }
    if motion.is_some_and(|m| m.named().any(|(_, name)| !visual.clips.contains_key(name))) {
        out.warn(
            id,
            "Bedrock cannot play one of this creature's movement clips.",
        );
    }
    let entry = &out.index.entries[&id];
    let material = if visual.emissive {
        "entity_emissive_alpha"
    } else {
        "entity_alphatest"
    };
    let mut desc = json!({
        "identifier":entry.name,"materials":{"default":material},
        "textures":{"default":format!("textures/entity/{stem}")},
        "geometry":{"default":format!("geometry.atoll.{stem}")},
        "render_controllers":["controller.render.atoll.entity"]
    });
    if !animations.is_empty() {
        desc["animations"] = json!(animations);
    }
    if !animate.is_empty() {
        desc["scripts"]["animate"] = Value::Array(animate);
    }
    out.index.entities.insert(
        id,
        EntityDefinition {
            identifier: entry.name.clone(),
            runtime_id: entry.number,
            animations: visual.clips.clone(),
        },
    );
    out.json(
        format!("entity/e{}.entity.json", entry.number),
        &json!({
            "format_version":"1.10.0","minecraft:client_entity":{"description":desc}
        }),
    )
}

pub(super) fn generate(out: &mut Builder<'_>, source: &Renderer<'_>) -> Result<(), Diagnostic> {
    let mut visuals = BTreeMap::new();
    let empty = BTreeMap::new();
    for entry in &source.content.entries {
        let (asset, bindings, display) = match &entry.definition {
            Definition::Rig(rig) => (&rig.model, &rig.textures, None),
            Definition::Furniture(piece) => (&piece.model, &empty, Some(&piece.display)),
            _ => continue,
        };
        let id = entry.id;
        let stem = format!("e{}", out.index.entries[&id].number);
        let baked = if source.rigs.contains_key(&id) {
            bake(source, asset, bindings, &stem)
        } else {
            items::java(source, asset, bindings, &stem)
        };
        match baked {
            Ok(baked) => {
                let visual = resources(out, id, stem, baked, display)?;
                visuals.insert(id, visual);
            }
            Err(error)
                if matches!(
                    error.code,
                    DiagnosticCode::UnsupportedFeature | DiagnosticCode::MissingTexture
                ) =>
            {
                out.warn(
                    id,
                    "Bedrock cannot show this model with its current textures or transforms.",
                );
            }
            Err(error) => return Err(error),
        }
    }
    for entry in &source.content.entries {
        let (model, motion) = match &entry.definition {
            Definition::Mob(mob) => (mob.model, Some(&mob.animations)),
            Definition::Rig(_) | Definition::Furniture(_) => (entry.id, None),
            _ => continue,
        };
        if let Some(visual) = visuals.get(&model) {
            client(out, entry.id, visual, motion)?;
        } else if motion.is_some() {
            out.warn(
                entry.id,
                "Bedrock cannot show this creature because its model is unavailable.",
            );
        }
    }
    if !visuals.is_empty() {
        out.json(
            "render_controllers/actors.render_controllers.json".into(),
            &json!({
                "format_version":"1.8.0",
                "render_controllers":{"controller.render.atoll.entity":{
                    "geometry":"Geometry.default","materials":[{"*":"Material.default"}],
                    "textures":["Texture.default"]
                }}
            }),
        )?;
    }
    Ok(())
}
