use std::{collections::BTreeMap, sync::Arc};

use atoll_world::chunk::BlockState;
use serde::Deserialize;
use serde_json::Value;

use super::{Model, Orientation};

type Properties = BTreeMap<String, String>;

#[derive(Deserialize)]
pub(super) struct Apply {
    pub model: String,
    #[serde(flatten)]
    pub rotation: Orientation,
    weight: Option<u32>,
}

fn predicate(value: &Value, properties: &Properties) -> bool {
    value.as_object().is_some_and(|object| {
        object.iter().all(|(name, test)| match name.as_str() {
            "OR" => test
                .as_array()
                .is_some_and(|items| items.iter().any(|v| predicate(v, properties))),
            "AND" => test
                .as_array()
                .is_some_and(|items| items.iter().all(|v| predicate(v, properties))),
            _ => properties.get(name).is_some_and(|actual| match test {
                Value::String(values) => matches_value(values, actual),
                Value::Bool(v) => actual == if *v { "true" } else { "false" },
                _ => false,
            }),
        })
    })
}

fn matches_value(list: &str, actual: &str) -> bool {
    let inverted = list.starts_with('!');
    list.trim_start_matches('!').split('|').any(|v| v == actual) != inverted
}

fn matches_key(key: &str, properties: &Properties) -> bool {
    key.is_empty()
        || key.split(',').all(|field| {
            field.split_once('=').is_some_and(|(k, values)| {
                properties.get(k).is_some_and(|v| matches_value(values, v))
            })
        })
}

fn choices(value: &Value) -> Option<Vec<Apply>> {
    let values = value
        .as_array()
        .map_or_else(|| std::slice::from_ref(value), Vec::as_slice);
    if values.is_empty() || values.len() > 256 {
        return None;
    }
    let entries: Vec<Apply> = values
        .iter()
        .map(|v| Apply::deserialize(v).ok())
        .collect::<Option<_>>()?;
    entries
        .iter()
        .all(|v| v.weight != Some(0) && v.model.len() <= 512)
        .then_some(entries)
}

pub(super) type Groups = Vec<Vec<Apply>>;

pub(super) fn select(bytes: &[u8], state: &BlockState) -> Option<Groups> {
    let value: Value = serde_json::from_slice(bytes).ok()?;
    let mut groups = Vec::new();
    if let Some(variants) = value.get("variants") {
        let (_, v) = variants
            .as_object()?
            .iter()
            .filter(|(k, _)| matches_key(k, &state.properties))
            .max_by_key(|(k, _)| k.len())?;
        groups.push(choices(v)?);
    }
    if let Some(parts) = value.get("multipart") {
        for part in parts.as_array()? {
            if part
                .get("when")
                .is_none_or(|v| predicate(v, &state.properties))
            {
                if groups.len() >= 256 {
                    return None;
                }
                groups.push(choices(part.get("apply")?)?);
            }
        }
    }
    (!groups.is_empty()).then_some(groups)
}

// Use one stable selection per coordinate. Cache the selected tuple, so blocks
// sharing the same variant share the same quads even with different seeds.
pub(super) enum Program {
    Fixed(Arc<Model>),
    Weighted {
        groups: Groups,
        cache: BTreeMap<Vec<usize>, Arc<Model>>,
    },
}

impl Program {
    pub(super) fn pick(
        &mut self,
        seed: u64,
        build: impl FnOnce(Vec<&Apply>) -> Arc<Model>,
    ) -> Arc<Model> {
        match self {
            Self::Fixed(model) => model.clone(),
            Self::Weighted { groups, cache } => {
                let key: Vec<_> = groups
                    .iter()
                    .enumerate()
                    .map(|(index, options)| {
                        let total: u64 = options
                            .iter()
                            .map(|o| u64::from(o.weight.unwrap_or(1)))
                            .sum();
                        let mut draw = seed
                            .wrapping_add((index as u64).wrapping_mul(0x9e3779b97f4a7c15))
                            % total;
                        options
                            .iter()
                            .position(|o| {
                                let weight = u64::from(o.weight.unwrap_or(1));
                                if draw < weight {
                                    return true;
                                }
                                draw -= weight;
                                false
                            })
                            .unwrap_or(0)
                    })
                    .collect();
                if let Some(model) = cache.get(&key) {
                    return model.clone();
                }
                let selected = groups.iter().zip(&key).map(|(g, &i)| &g[i]).collect();
                let model = build(selected);
                cache.insert(key, model.clone());
                model
            }
        }
    }
}
