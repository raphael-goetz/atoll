//! Facts about the blocks of the pinned game version. The build script takes
//! them from the engine's block list, so this crate needs no engine.

use crate::chunk::BlockState;

pub(crate) struct Block {
    name: &'static str,
    properties: &'static [Property],
    /// One entry per state, or a single one if all states are alike.
    light: &'static [Light],
}

struct Property {
    name: &'static str,
    values: &'static [&'static str],
    /// Position of the default in `values`.
    default: usize,
}

/// What a block does to light.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct Light {
    /// Levels that light loses in the block, 15 for a solid one.
    pub(crate) opacity: u8,
    /// Level that the block gives off.
    pub(crate) luminance: u8,
    /// Sides that let no light through, although the block is not solid.
    /// Bits from the lowest: down, up, north, south, west, east.
    pub(crate) faces: u8,
}

static BLOCKS: &[Block] = include!(concat!(env!("OUT_DIR"), "/blocks.rs"));

/// Look a block up with or without the `minecraft:` prefix.
pub(crate) fn block(name: &str) -> Option<&'static Block> {
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    BLOCKS
        .binary_search_by(|block| block.name.cmp(name))
        .ok()
        .map(|at| &BLOCKS[at])
}

/// Add the properties that a writer left out because they have the default.
/// Two writers then describe the same block alike.
pub(crate) fn complete(state: &mut BlockState) {
    for property in block(&state.name).map_or(&[][..], |block| block.properties) {
        if !state.properties.contains_key(property.name) {
            state.properties.insert(
                property.name.to_owned(),
                property.values[property.default].to_owned(),
            );
        }
    }
}

impl Block {
    /// Light of the state with these properties. A property that is missing or
    /// has an unknown value counts as the default.
    pub(crate) fn light<'a>(&self, get: impl Fn(&str) -> Option<&'a str>) -> Light {
        let state = self.properties.iter().fold(0, |state, property| {
            let value = get(property.name)
                .and_then(|value| property.values.iter().position(|v| *v == value))
                .unwrap_or(property.default);
            state * property.values.len() + value
        });
        self.light
            .get(state)
            .or(self.light.first())
            .copied()
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    #[test]
    fn missing_properties_get_the_default_and_given_ones_stay() {
        let mut lantern = BlockState {
            name: "minecraft:lantern".into(),
            properties: BTreeMap::from([("hanging".into(), "true".into())]),
        };
        complete(&mut lantern);
        assert_eq!(
            lantern.properties,
            BTreeMap::from([
                ("hanging".into(), "true".into()),
                ("waterlogged".into(), "false".into()),
            ])
        );
        let mut unknown = BlockState {
            name: "example:block".into(),
            properties: BTreeMap::new(),
        };
        complete(&mut unknown);
        assert!(unknown.properties.is_empty());
    }

    #[test]
    fn light_depends_on_the_state() {
        let light = |name: &str, properties: &[(&str, &'static str)]| {
            block(name).unwrap().light(|key| {
                properties
                    .iter()
                    .find(|(name, _)| *name == key)
                    .map(|(_, value)| *value)
            })
        };
        assert_eq!(light("minecraft:stone", &[]).opacity, 15);
        assert_eq!(light("minecraft:air", &[]), Light::default());
        assert_eq!(light("redstone_lamp", &[]).luminance, 0);
        assert_eq!(light("redstone_lamp", &[("lit", "true")]).luminance, 15);
        // The default is a dry slab on the ground, which covers what is below.
        let slab = light("oak_slab", &[]);
        assert_eq!((slab.opacity, slab.faces), (0, 1));
        assert_eq!(light("oak_slab", &[("type", "top")]).faces, 2);
        assert_eq!(light("oak_slab", &[("type", "double")]).opacity, 15);
    }
}
