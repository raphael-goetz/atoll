//! Check the actual light emission of each authored state against the offline
//! game data, without linking an engine library into the map crate.

use std::{collections::BTreeMap, fs, path::Path};

use serde::Deserialize;

use crate::platform::parse_state;

#[derive(Deserialize)]
struct Catalog {
    blocks: Vec<Block>,
}

#[derive(Deserialize)]
struct Block {
    name: String,
    default_state_id: u32,
    properties: Vec<i32>,
    states: Vec<State>,
}

#[derive(Deserialize)]
struct State {
    id: u32,
    luminance: u8,
    collision_shapes: Vec<usize>,
}

#[derive(Deserialize)]
struct Property {
    hash_key: i32,
    serialized_name: String,
    #[serde(flatten)]
    domain: Domain,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Domain {
    Boolean,
    Int { min: u8, max: u8 },
    Enum { values: Vec<String> },
}

pub(super) struct Registry {
    blocks: BTreeMap<String, Block>,
    properties: BTreeMap<i32, (String, Vec<String>)>,
}

impl Registry {
    pub(super) fn load() -> Self {
        let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vendor/pumpkin/assets");
        let read = |file: &str| {
            fs::read(assets.join(file))
                .unwrap_or_else(|error| panic!("Cannot read {file}: {error}"))
        };
        let catalog: Catalog = serde_json::from_slice(&read("blocks.json"))
            .unwrap_or_else(|error| panic!("Invalid block data: {error}"));
        let properties: Vec<Property> = serde_json::from_slice(&read("properties.json"))
            .unwrap_or_else(|error| panic!("Invalid property data: {error}"));
        Self {
            blocks: catalog
                .blocks
                .into_iter()
                .map(|block| (format!("minecraft:{}", block.name), block))
                .collect(),
            properties: properties
                .into_iter()
                .map(|property| {
                    let values = match property.domain {
                        Domain::Boolean => vec!["true".into(), "false".into()],
                        Domain::Int { min, max } => (min..=max).map(|i| i.to_string()).collect(),
                        Domain::Enum { values } => values,
                    };
                    (property.hash_key, (property.serialized_name, values))
                })
                .collect(),
        }
    }

    /// Base name, light emission and whether the collision shape is a unit cube.
    pub(super) fn inspect(&self, block: &str) -> (&str, u8, bool) {
        let mut state = parse_state(block).unwrap_or_else(|| panic!("Invalid state {block}"));
        let model = self
            .blocks
            .get(&state.name)
            .unwrap_or_else(|| panic!("Unknown block {block}"));
        let default = model
            .states
            .iter()
            .position(|v| v.id == model.default_state_id)
            .unwrap_or_else(|| panic!("Missing default for {block}"));

        // The last property varies fastest. Read unspecified digits from
        // the block's own default state, including for bare block names.
        let mut index = 0;
        let mut stride = 1;
        for key in model.properties.iter().rev() {
            let (field, values) = &self.properties[key];
            let offset = match state.properties.remove(field) {
                None => (default / stride) % values.len(),
                Some(value) => values
                    .iter()
                    .position(|v| v == &value)
                    .unwrap_or_else(|| panic!("Invalid {field} in {block}")),
            };
            index += offset * stride;
            stride *= values.len();
        }
        assert!(state.properties.is_empty(), "Unknown property in {block}");
        assert_eq!(stride, model.states.len(), "Bad registry entry for {block}");
        let state = &model.states[index];
        (&model.name, state.luminance, state.collision_shapes == [0])
    }

    /// Only a lantern may outshine a group of candles. How dim the rooms stay
    /// is measured in the baked light.
    pub(super) fn verify(&self, block: &str) -> bool {
        let (name, light, solid) = self.inspect(block);
        let most = if name == "lantern" { 15 } else { 12 };
        assert!(light <= most, "{block} emits light level {light}");
        if name == "redstone_lamp" {
            assert_eq!(light, 0, "Lamp starts on at {block}");
        }
        if name == "candle" || name.ends_with("_candle") {
            assert!(light > 0, "Unlit candle at {block}");
        }
        solid
    }
}
