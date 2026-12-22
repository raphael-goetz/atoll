//! Validate the Java carrier catalog against the offline pin without linking the engine.
#![allow(clippy::unwrap_used)]

use std::{collections::BTreeMap, fs, path::Path};

use atoll_content::{CarrierFamily, CarrierState, CollisionClass};
use atoll_pack::compiler::{Target, carrier_state};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
struct Catalog {
    blocks: Vec<Block>,
    shapes: Vec<Value>,
}

#[derive(Deserialize)]
struct Block {
    name: String,
    properties: Vec<i32>,
    states: Vec<Geometry>,
}

#[derive(Debug, Deserialize, Eq, PartialEq)]
struct Geometry {
    collision_shapes: Vec<usize>,
    outline_shapes: Vec<usize>,
    opacity: u8,
    luminance: u8,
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

impl Domain {
    fn values(self) -> Vec<String> {
        match self {
            Self::Boolean => vec!["true".into(), "false".into()],
            Self::Int { min, max } => (min..=max).map(|i| i.to_string()).collect(),
            Self::Enum { values } => values,
        }
    }
}

type Domains = BTreeMap<i32, (String, Vec<String>)>;

impl Catalog {
    fn geometry(&self, domains: &Domains, state: CarrierState) -> &Geometry {
        let (key, selector) = carrier_state(state.family, state.slot).unwrap();
        let name = key.strip_prefix("minecraft:").unwrap();
        let block = self.blocks.iter().find(|block| block.name == name).unwrap();
        let fields: BTreeMap<_, _> = selector
            .split(',')
            .map(|s| s.split_once('=').unwrap())
            .collect();
        assert_eq!(selector.split(',').count(), block.properties.len(), "{key}");
        // The pin enumerates properties in declaration order, with the last
        // varying fastest. Family-local slot numbers use a different order.
        let mut index = 0;
        let mut product = 1;
        for hash in &block.properties {
            let (property, domain) = &domains[hash];
            let value = fields[property.as_str()];
            let offset = domain
                .iter()
                .position(|v| v == value)
                .unwrap_or_else(|| panic!("Invalid {key} state {selector}"));
            index = index * domain.len() + offset;
            product *= domain.len();
        }
        assert_eq!(product, block.states.len(), "{key}");
        &block.states[index]
    }
}

#[test]
fn all_allocatable_states_and_vanilla_substitutes_match_the_pin() {
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vendor/pumpkin/assets");
    let catalog: Catalog =
        serde_json::from_slice(&fs::read(assets.join("blocks.json")).unwrap()).unwrap();
    let properties: Vec<Property> =
        serde_json::from_slice(&fs::read(assets.join("properties.json")).unwrap()).unwrap();
    let domains: Domains = properties
        .into_iter()
        .map(|p| (p.hash_key, (p.serialized_name, p.domain.values())))
        .collect();
    let pools = Target::Java26_4_1.carrier_pools();
    for (&family, slots) in &pools.slots {
        if family == CarrierFamily::DisplayEntity {
            continue;
        }
        assert!(!slots.is_empty());
        for &slot in slots {
            let state = CarrierState { family, slot };
            let geometry = catalog.geometry(&domains, state);
            let substitute = state.vanilla_replacement().unwrap();
            assert!(!pools.slots[&substitute.family].contains(&substitute.slot));
            assert_eq!(
                geometry,
                catalog.geometry(&domains, substitute),
                "{state:?}"
            );
            match family.collision() {
                CollisionClass::None => assert!(geometry.collision_shapes.is_empty()),
                class @ (CollisionClass::Full | CollisionClass::Slab) => {
                    let height = if class == CollisionClass::Full {
                        1.0
                    } else {
                        0.5
                    };
                    let [shape] = geometry.collision_shapes.as_slice() else {
                        panic!("Expected one collision box for {state:?}");
                    };
                    assert_eq!(
                        catalog.shapes[*shape],
                        json!({"min":[0.0,0.0,0.0],"max":[1.0,height,1.0]}),
                        "{state:?}"
                    );
                }
                CollisionClass::Custom { .. } => panic!("Expected a resolved collision class"),
            }
        }
    }
}
