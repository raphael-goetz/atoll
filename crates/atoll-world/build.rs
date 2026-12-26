//! Keep the few facts about blocks that this crate needs from the catalog of
//! the pinned engine: names, properties with their defaults, and light.

use std::{collections::BTreeMap, env, fmt::Write, fs, path::Path};

use serde::Deserialize;

const ASSETS: &str = "../../vendor/pumpkin/assets";
/// Both flags together make the engine compare the faces of two blocks.
const SHAPE_STOPS_LIGHT: u16 = (1 << 11) | (1 << 13);

#[derive(Deserialize)]
struct Catalog {
    blocks: Vec<Block>,
}

#[derive(Deserialize)]
struct Block {
    name: String,
    /// Keys of the property list, the last one changes fastest.
    properties: Vec<i64>,
    default_state_id: usize,
    block_flags: u16,
    states: Vec<State>,
}

#[derive(Deserialize)]
struct State {
    id: usize,
    state_flags: u16,
    face_occlusion_flags: u8,
    luminance: u8,
    opacity: Option<u8>,
}

#[derive(Deserialize)]
struct Property {
    hash_key: i64,
    serialized_name: String,
    #[serde(flatten)]
    values: Values,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Values {
    Boolean,
    Int { min: u8, max: u8 },
    Enum { values: Vec<String> },
}

impl Values {
    fn list(&self) -> Vec<String> {
        match self {
            Self::Boolean => vec!["true".into(), "false".into()],
            Self::Int { min, max } => (*min..=*max).map(|n| n.to_string()).collect(),
            Self::Enum { values } => values.clone(),
        }
    }
}

fn read<T: serde::de::DeserializeOwned>(name: &str) -> Result<T, Box<dyn std::error::Error>> {
    let path = format!("{ASSETS}/{name}");
    println!("cargo::rerun-if-changed={path}");
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut catalog: Catalog = read("blocks.json")?;
    let properties: BTreeMap<_, _> = read::<Vec<Property>>("properties.json")?
        .into_iter()
        .map(|property| {
            let values = property.values.list();
            (property.hash_key, (property.serialized_name, values))
        })
        .collect();
    catalog.blocks.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    let mut out = String::from("&[\n");
    for block in &catalog.blocks {
        let mut default = block
            .states
            .iter()
            .position(|state| state.id == block.default_state_id)
            .ok_or("a block without its default state")?;
        let mut list = Vec::new();
        let mut states = 1;
        for key in block.properties.iter().rev() {
            let (name, values) = properties.get(key).ok_or("an unknown block property")?;
            list.push(format!(
                "Property {{ name: {name:?}, values: &{values:?}, default: {} }}",
                default % values.len()
            ));
            default /= values.len();
            states *= values.len();
        }
        list.reverse();
        if states != block.states.len() {
            return Err(format!("{} does not have one state per combination", block.name).into());
        }
        let mut light: Vec<_> = block
            .states
            .iter()
            .map(|state| {
                let shaped = (block.block_flags | state.state_flags) & SHAPE_STOPS_LIGHT
                    == SHAPE_STOPS_LIGHT;
                format!(
                    "Light {{ opacity: {}, luminance: {}, faces: {} }}",
                    state.opacity.unwrap_or(0),
                    state.luminance,
                    if shaped {
                        state.face_occlusion_flags
                    } else {
                        0
                    }
                )
            })
            .collect();
        if light.iter().all(|state| *state == light[0]) {
            light.truncate(1);
        }
        writeln!(
            out,
            "Block {{ name: {:?}, properties: &[{}], light: &[{}] }},",
            block.name,
            list.join(", "),
            light.join(", ")
        )?;
    }
    out.push(']');
    fs::write(Path::new(&env::var("OUT_DIR")?).join("blocks.rs"), out)?;
    Ok(())
}
