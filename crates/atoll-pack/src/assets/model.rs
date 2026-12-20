use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{AssetKind, Diagnostics, invalid};

/// Texture dependencies discovered before resolving parents or importing a rig.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ModelMetadata {
    /// Sorted, distinct resource names including their namespace and folders.
    /// Local vanilla texture variables such as `#layer0` are omitted.
    pub textures: Vec<String>,
}

pub(crate) fn validate(value: &Value) -> Result<(AssetKind, ModelMetadata), Diagnostics> {
    let mut textures = BTreeSet::new();
    let kind = if value.get("meta").is_some() || value.get("outliner").is_some() {
        blockbench(value, &mut textures)?;
        AssetKind::Blockbench
    } else {
        vanilla(value, &mut textures)?;
        AssetKind::Model
    };
    Ok((
        kind,
        ModelMetadata {
            textures: textures.into_iter().collect(),
        },
    ))
}

fn vanilla(model: &Value, textures: &mut BTreeSet<String>) -> Result<(), Diagnostics> {
    if let Some(parent) = model.get("parent")
        && !parent.as_str().is_some_and(resource)
    {
        return Err(invalid("invalid model parent resource"));
    }
    if let Some(entries) = model.get("overrides") {
        for entry in entries
            .as_array()
            .ok_or_else(|| invalid("expected model overrides array"))?
        {
            if !entry["model"].as_str().is_some_and(resource) {
                return Err(invalid("invalid override model resource"));
            }
        }
    }

    let mut add_texture = |value: &Value| {
        let name = value
            .as_str()
            .ok_or_else(|| invalid("expected a texture name"))?;
        if let Some(slot) = name.strip_prefix('#') {
            if !safe_path(slot) {
                return Err(invalid("invalid texture variable"));
            }
        } else if resource(name) {
            textures.insert(name.to_owned());
        } else {
            return Err(invalid("invalid texture resource"));
        }
        Ok(())
    };
    if let Some(slots) = model.get("textures") {
        let slots = slots
            .as_object()
            .ok_or_else(|| invalid("expected model texture map"))?;
        for (slot, name) in slots {
            if !safe_path(slot) {
                return Err(invalid("invalid texture slot"));
            }
            add_texture(name)?;
        }
    }
    if let Some(elements) = model.get("elements") {
        for element in elements
            .as_array()
            .ok_or_else(|| invalid("expected model elements array"))?
        {
            for key in ["from", "to"] {
                if !element[key]
                    .as_array()
                    .is_some_and(|p| p.len() == 3 && p.iter().all(Value::is_number))
                {
                    return Err(invalid("expected three model element coordinates"));
                }
            }
            let faces = element["faces"]
                .as_object()
                .filter(|f| !f.is_empty())
                .ok_or_else(|| invalid("expected model element faces"))?;
            for face in faces.values() {
                add_texture(&face["texture"])?;
            }
        }
    }
    if model.get("parent").is_none()
        && textures.is_empty()
        && model["elements"].as_array().is_none_or(Vec::is_empty)
    {
        return Err(invalid("unrecognized model structure"));
    }
    Ok(())
}

pub(super) fn embedded(entry: &Value) -> bool {
    entry["source"]
        .as_str()
        .is_some_and(|s| s.starts_with("data:image/png;base64,") || s.starts_with("iVBORw0KGgo"))
}

fn blockbench(model: &Value, textures: &mut BTreeSet<String>) -> Result<(), Diagnostics> {
    if model["meta"]["format_version"]
        .as_str()
        .is_none_or(|s| s.trim().is_empty())
        || !model["elements"]
            .as_array()
            .is_some_and(|a| a.iter().all(Value::is_object))
        || model.get("outliner").is_some_and(|v| !v.is_array())
    {
        return Err(invalid("invalid Blockbench metadata, elements or outliner"));
    }
    let entries = model["textures"]
        .as_array()
        .ok_or_else(|| invalid("expected Blockbench textures array"))?;
    for entry in entries {
        // The importer validates inline pixels. Their stale editor links are
        // not dependencies and must never be followed or exposed as keys.
        if embedded(entry) {
            continue;
        }
        let field = |key: &str| match entry.get(key) {
            Some(value) => value
                .as_str()
                .ok_or_else(|| invalid("expected Blockbench texture string")),
            None => Ok(""),
        };
        let namespace = field("namespace")?;
        let folder = field("folder")?;
        let name = field("name")?;
        // Never follow editor links or decode embedded images here. A relative
        // file reference can be the only way to distinguish equal basenames.
        let mut file = None;
        for key in ["relative_path", "path", "source"] {
            let path = field(key)?;
            if path.is_empty() {
                continue;
            }
            if !safe_path(path) {
                return Err(invalid("unsafe Blockbench texture path"));
            }
            if folder.is_empty() && path.rsplit_once('/').is_some_and(|(_, base)| base == name) {
                file.get_or_insert(path);
            }
        }
        let name = file.unwrap_or(name);
        if namespace.is_empty() && folder.is_empty() && resource(name) {
            textures.insert(name.to_owned());
            continue;
        }
        if !safe_path(name)
            || !namespace.is_empty() && !component(namespace)
            || !folder.is_empty() && !safe_path(folder)
        {
            return Err(invalid("invalid Blockbench texture name"));
        }
        let mut reference = String::new();
        if !namespace.is_empty() {
            reference.push_str(namespace);
            reference.push(':');
        }
        if !folder.is_empty() {
            reference.push_str(folder);
            reference.push('/');
        }
        reference.push_str(name);
        textures.insert(reference);
    }
    Ok(())
}

fn safe_path(path: &str) -> bool {
    !path.contains(['\\', ':'])
        && !path.contains(char::is_control)
        && path
            .split('/')
            .all(|part| !matches!(part.trim(), "" | "." | ".."))
}

fn component(s: &str) -> bool {
    !matches!(s, "" | "." | "..")
        && s.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.' | b'-')
        })
}

fn resource(name: &str) -> bool {
    let path = match name.split_once(':') {
        Some((namespace, path)) if component(namespace) => path,
        Some(_) => return false,
        None => name,
    };
    path.split('/').all(component)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn preserves_resource_locations_and_skips_local_variables() -> Result<(), Diagnostics> {
        let (kind, metadata) = validate(&json!({
            "parent": "minecraft:block/cube",
            "textures": {"a":"demo:item/blue", "b":"ui:item/blue", "particle":"#a"},
            "elements": [{"from":[0,0,0], "to":[16,16,16],
                "faces":{"up":{"texture":"demo:block/blue"}, "down":{"texture":"ui:item/blue"}}}]
        }))?;
        assert_eq!(kind, AssetKind::Model);
        assert_eq!(
            metadata.textures,
            ["demo:block/blue", "demo:item/blue", "ui:item/blue"]
        );
        Ok(())
    }

    #[test]
    fn blockbench_distinguishes_folders_and_rejects_editor_traversal() -> Result<(), Diagnostics> {
        let mut project = json!({
            "meta":{"format_version":"5.0"}, "elements":[], "outliner":[],
            "textures":[{"namespace":"demo", "folder":"item", "name":"leaf.png"}, {"name":"leaf.png"},
                {"name":"leaf.png", "relative_path":"a/leaf.png"}, {"name":"leaf.png", "path":"b/leaf.png"}]
        });
        let (kind, metadata) = validate(&project)?;
        assert_eq!(kind, AssetKind::Blockbench);
        assert_eq!(
            metadata.textures,
            ["a/leaf.png", "b/leaf.png", "demo:item/leaf.png", "leaf.png"]
        );
        for field in ["path", "relative_path", "folder", "name", "source"] {
            project["textures"][0][field] = json!("../escape");
            assert!(validate(&project).is_err());
            project["textures"][0][field] = json!("leaf.png");
        }
        Ok(())
    }

    #[test]
    fn rejects_spoofed_structures_and_escaping_resources() {
        for model in [
            json!({}),
            json!({"textures":[]}),
            json!({"elements":[{}]}),
            json!({"meta":{}, "parent":"item/generated"}),
            json!({"meta":{"format_version":"5.0"}, "elements":[], "textures":{}}),
            json!({"parent":"../base"}),
            json!({"textures":{"layer0":"demo:../bad"}}),
            json!({"textures":{"top":"block\\bad"}}),
            json!({"textures":{"top":12}}),
            json!({"parent":"item/generated", "overrides":[{"model":"/bad"}]}),
        ] {
            assert!(validate(&model).is_err());
        }
    }
}
