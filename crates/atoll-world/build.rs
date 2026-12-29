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
    shapes: Vec<Shape>,
}

#[derive(Deserialize)]
struct Shape {
    min: [f64; 3],
    max: [f64; 3],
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
    outline_shapes: Vec<usize>,
    collision_shapes: Vec<usize>,
    luminance: u8,
    opacity: Option<u8>,
}

/// Sample the same 16 × 16 face centres as Pumpkin's lighting/occlusion.rs.
/// Opposite faces share coordinates, so a pair can cover a face together.
fn face(shapes: &[Shape], boxes: &[usize], side: usize) -> [u64; 4] {
    let [normal, u, v] = [[1, 0, 2], [2, 0, 1], [0, 1, 2]][side / 2];
    let mut mask = [0; 4];
    for &index in boxes {
        let shape = &shapes[index];
        let touches = if side.is_multiple_of(2) {
            shape.min[normal] < 1e-7
        } else {
            shape.max[normal] > 1.0 - 1e-7
        };
        if touches {
            let covers = |axis: usize, cell: usize| {
                let center = (cell as f64 + 0.5) / 16.0;
                (shape.min[axis]..=shape.max[axis]).contains(&center)
            };
            for bit in 0..256 {
                if covers(u, bit / 16) && covers(v, bit % 16) {
                    mask[bit / 64] |= 1 << (bit % 64);
                }
            }
        }
    }
    mask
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
    let mut masks = vec![[0u64; 4], [u64::MAX; 4]];
    let mut faces_by_shape = BTreeMap::<&[usize], [usize; 6]>::new();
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
                let faces = if shaped {
                    let boxes = match block.name.as_str() {
                        "lectern" | "sculk_shrieker" => &state.collision_shapes,
                        _ => &state.outline_shapes,
                    };
                    *faces_by_shape.entry(boxes).or_insert_with(|| {
                        std::array::from_fn(|side| {
                            let mask = face(&catalog.shapes, boxes, side);
                            masks.iter().position(|&m| m == mask).unwrap_or_else(|| {
                                masks.push(mask);
                                masks.len() - 1
                            })
                        })
                    })
                } else {
                    [0; 6]
                };
                format!(
                    "Light {{ opacity: {}, luminance: {}, faces: {faces:?} }}",
                    state.opacity.unwrap_or(0),
                    state.luminance,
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
    let directory = env::var("OUT_DIR")?;
    fs::write(Path::new(&directory).join("blocks.rs"), out)?;
    fs::write(
        Path::new(&directory).join("faces.rs"),
        format!("&{masks:?}"),
    )?;
    Ok(())
}
