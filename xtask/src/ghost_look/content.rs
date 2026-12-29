//! Ready-to-pin Kraken payloads and the full frozen asset map. In particular,
//! Java texture dependencies are looked up by path, separately from the model.
use std::collections::BTreeMap;

use anyhow::{Context, Result};
use serde_json::{Value, json};

use super::{Files, ICONS, KEYS, TOOLS, sound::CUES};

fn entry(key: &str, schema: &str, payload: Value) -> Value {
    json!({"key":format!("ghost_house:{key}"),"schema":format!("atoll.{schema}"),
        "version":1,"payload":payload})
}

fn pretty(value: &Value) -> Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec_pretty(value)?;
    bytes.push(b'\n');
    Ok(bytes)
}

pub(super) fn bind(files: &mut Files) -> Result<()> {
    let assets: BTreeMap<_, _> = files
        .iter()
        .filter(|(path, _)| !path.ends_with(".bbmodel"))
        .map(|(path, bytes)| {
            (
                format!("ghost_house:{path}"),
                blake3::hash(bytes).to_hex().to_string(),
            )
        })
        .collect();
    let asset = |name: &str| -> Result<Value> {
        let path = format!("ghost_house:{name}");
        let hash = assets
            .get(&path)
            .with_context(|| format!("missing asset {path}"))?;
        Ok(json!({"path":path,"hash":hash}))
    };

    let mut entries = Vec::new();
    let items = [
        ("ghost", "The mourner", "paper"),
        ("eyes", "Watching eyes", "paper"),
    ]
    .into_iter()
    .chain(KEYS.iter().map(|&(key, name)| (key, name, "paper")))
    .chain(TOOLS.iter().copied())
    .chain(ICONS.iter().map(|&(key, name)| (key, name, "paper")))
    .chain([
        ("haunt", "Haunt", "paper"),
        ("be_haunted", "Be haunted", "paper"),
    ]);
    for (key, name, material) in items {
        // The wishes borrow the shroud and a key, without making the
        // shroud wearable or giving the key a place in the hunt.
        let model = match key {
            "haunt" => "ghost",
            "be_haunted" => "key_yellow",
            _ => key,
        };
        let mut components = json!({"max_stack_size":1});
        if key == "ghost" {
            components["equippable"] = json!({"slot":"head"});
        } else if ICONS.iter().any(|&(icon, _)| icon == key) {
            // Give each paper icon its own Java cooldown group. The guest
            // extends this one-tick click guard only after a successful cast.
            components["use_cooldown"] = json!({"seconds":0.05});
        }
        let material = format!("minecraft:{material}");
        entries.push(entry(
            key,
            "item",
            json!({
                "display_name":[{"text":name}], "material":material,
                "model":asset(&format!("models/{model}.json"))?,
                "components":components, "fallback":{"material":material,"label":name}
            }),
        ));
    }
    for cue in CUES {
        let source = asset(&format!("sounds/{}.ogg", cue.key))?;
        entries.push(entry(
            &format!("sound/{}", cue.key),
            "sound",
            json!({
                "subtitle":cue.subtitle, "variants":[{"volume":cue.level,"source":{
                    "kind":"file","asset":source,"preload":true,"attenuation_distance":24
                }}]
            }),
        ));
    }
    // A title draws at four times the line scale, with its baseline just
    // above the centre. Leave allocation of the private character to the pack.
    entries.push(entry(
        "face",
        "font",
        json!({"glyphs":{"caught":{
            "kind":"bitmap","source":asset("textures/font/face.png")?,"height":100,"ascent":47
        }}}),
    ));
    files.insert("assets.json".into(), pretty(&json!(assets))?);
    files.insert("entries.json".into(), pretty(&Value::Array(entries))?);
    Ok(())
}
