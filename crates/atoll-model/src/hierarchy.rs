//! Join the group and element tables to the outliner, retaining source order.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    CompatibilityReport, Cube, DiagnosticCode, ImportError, Locator, array, geometry, read,
};

/// A transform node, including empty parents and hidden groups.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Bone {
    /// Source UUID, or none for the identity node collecting ungrouped elements.
    pub uuid: Option<String>,
    /// Authored group label. Only UUIDs identify animation targets.
    pub name: String,
    /// Parent index in [`crate::Model::bones`], always smaller than this bone's index.
    pub parent: Option<usize>,
    /// Unrotated offset from the parent pivot, or from the model origin for roots.
    pub pivot: [f64; 3],
    /// Local rest rotation in degrees.
    pub rotation: [f64; 3],
    /// Local visibility, before applying ancestor visibility.
    pub visibility: bool,
    /// Whether Blockbench includes the group in exports.
    pub export: bool,
    /// Rigid geometry in the bone's local frame.
    pub cubes: Vec<Cube>,
    /// Attachment points in the same frame.
    pub locators: Vec<Locator>,
}

#[derive(Deserialize)]
struct Group {
    name: String,
    #[serde(default, alias = "pivot")]
    origin: [f64; 3],
    #[serde(default)]
    rotation: [f64; 3],
    #[serde(default = "yes")]
    visibility: bool,
    #[serde(default = "yes")]
    export: bool,
}

fn yes() -> bool {
    true
}

#[derive(Clone, Copy)]
enum Definition<'a> {
    Element(usize, &'a Value),
    Group(usize, &'a Value),
}

fn uuid<'a>(object: &'a Value, path: &str) -> Result<&'a str, ImportError> {
    object["uuid"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| ImportError::invalid(format!("{path}/uuid"), "expected a nonempty UUID"))
}

fn unsupported(kind: &str) -> DiagnosticCode {
    match kind {
        "mesh" => DiagnosticCode::UnsupportedMesh,
        "texture_mesh" => DiagnosticCode::UnsupportedTextureMesh,
        _ => DiagnosticCode::UnsupportedElement,
    }
}

pub(crate) fn parse(
    project: &Value,
    box_uv: bool,
    legacy_mirror: bool,
    texture_count: usize,
    max_bones: usize,
    report: &mut CompatibilityReport,
) -> Result<Vec<Bone>, ImportError> {
    let elements = project["elements"]
        .as_array()
        .ok_or_else(|| ImportError::invalid("/elements", "expected an element table"))?;
    let groups = array(project, "groups", "")?;
    let outliner = array(project, "outliner", "")?;
    let mut rejected = CompatibilityReport::default();
    for (i, element) in elements.iter().enumerate() {
        match element.get("type") {
            None if element.is_object() => continue, // Legacy cubes omit the tag.
            Some(Value::String(kind)) if matches!(kind.as_str(), "cube" | "locator") => (),
            Some(Value::String(kind)) => rejected.push(unsupported(kind), format!("/elements/{i}")),
            _ => {
                return Err(ImportError::invalid(
                    format!("/elements/{i}"),
                    "invalid element",
                ));
            }
        }
    }
    if !rejected.diagnostics.is_empty() {
        return Err(ImportError::Unsupported(rejected));
    }

    let mut definitions = BTreeMap::new();
    for (table, entries) in [("elements", elements.as_slice()), ("groups", groups)] {
        for (i, value) in entries.iter().enumerate() {
            let path = format!("/{table}/{i}");
            let id = uuid(value, &path)?;
            let definition = if table == "elements" {
                Definition::Element(i, value)
            } else {
                Definition::Group(i, value)
            };
            if definitions.insert(id, definition).is_some() {
                return Err(ImportError::invalid(
                    format!("{path}/uuid"),
                    "duplicate element or group UUID",
                ));
            }
        }
    }

    let mut tree = Tree {
        definitions,
        visited: BTreeSet::new(),
        bones: Vec::new(),
        loose: None,
        box_uv,
        legacy_mirror,
        texture_count,
        max_bones,
        report,
    };
    for (i, node) in outliner.iter().enumerate() {
        tree.visit(node, &format!("/outliner/{i}"), None, [0.0; 3], 0)?;
    }
    // A flat project without an outliner has only ungrouped elements.
    for (i, element) in elements.iter().enumerate() {
        if outliner.is_empty() && groups.is_empty() {
            tree.element(i, element, None, [0.0; 3])?;
        } else if !tree.visited.contains(uuid(element, "/elements")?) {
            return Err(ImportError::invalid(
                format!("/elements/{i}"),
                "element absent from outliner",
            ));
        }
    }
    for (i, group) in groups.iter().enumerate() {
        if !tree.visited.contains(uuid(group, "/groups")?) {
            let path = format!("/groups/{i}");
            if !array(group, "children", &path)?.is_empty() {
                return Err(ImportError::invalid(
                    path,
                    "unreachable group with children",
                ));
            }
            tree.report.push(DiagnosticCode::UnusedGroup, path);
        }
    }
    Ok(tree.bones)
}

struct Tree<'a, 'r> {
    definitions: BTreeMap<&'a str, Definition<'a>>,
    visited: BTreeSet<&'a str>,
    bones: Vec<Bone>,
    loose: Option<usize>,
    box_uv: bool,
    legacy_mirror: bool,
    texture_count: usize,
    max_bones: usize,
    report: &'r mut CompatibilityReport,
}

impl<'a> Tree<'a, '_> {
    fn push(&mut self, bone: Bone, path: &str) -> usize {
        let index = self.bones.len();
        if index == self.max_bones {
            self.report.push(DiagnosticCode::TooManyBones, path);
        }
        self.bones.push(bone);
        index
    }

    fn visit(
        &mut self,
        node: &'a Value,
        path: &str,
        parent: Option<usize>,
        pivot: [f64; 3],
        depth: usize,
    ) -> Result<(), ImportError> {
        if let Some(kind) = node.get("type") {
            let kind: &str = read(kind, &format!("{path}/type"))?;
            if !matches!(kind, "group" | "bone") {
                let mut rejected = CompatibilityReport::default();
                rejected.push(unsupported(kind), path);
                return Err(ImportError::Unsupported(rejected));
            }
        }
        let id = match node.as_str() {
            Some(id) => id,
            None => uuid(node, path)?,
        };
        // A tree has exactly one incoming edge per node. Mark before descent
        // so cycles through string references are caught without recursing.
        if !self.visited.insert(id) {
            return Err(ImportError::invalid(
                path,
                "cyclic or repeated outliner reference",
            ));
        }
        let (source, source_path) = match self.definitions.get(id).copied() {
            Some(Definition::Element(i, element)) if node.is_string() => {
                return self.element(i, element, parent, pivot);
            }
            Some(Definition::Element(..)) => {
                return Err(ImportError::invalid(
                    path,
                    "group UUID also identifies an element",
                ));
            }
            Some(Definition::Group(i, group)) => {
                // v5 outliner stubs can carry editor state but must not
                // silently redefine an authored property in the group table.
                for field in [
                    "name",
                    "origin",
                    "pivot",
                    "rotation",
                    "visibility",
                    "export",
                ] {
                    let Some(value) = node.get(field) else {
                        continue;
                    };
                    let declared = match field {
                        "origin" | "pivot" => group.get("origin").or_else(|| group.get("pivot")),
                        _ => group.get(field),
                    };
                    if declared != Some(value) {
                        return Err(ImportError::invalid(
                            format!("{path}/{field}"),
                            "conflicting group metadata",
                        ));
                    }
                }
                (group, format!("/groups/{i}"))
            }
            None if node.get("name").is_some() => (node, path.to_owned()),
            None => return Err(ImportError::invalid(path, "unknown outliner reference")),
        };
        if depth >= 40 {
            return Err(ImportError::invalid(
                path,
                "bone hierarchy exceeds 40 levels",
            ));
        }
        let group: Group = read(source, &source_path)?;
        let index = self.push(
            Bone {
                uuid: Some(id.to_owned()),
                name: group.name,
                parent,
                pivot: geometry::relative(group.origin, pivot, &source_path)?,
                rotation: group.rotation,
                visibility: group.visibility,
                export: group.export,
                cubes: Vec::new(),
                locators: Vec::new(),
            },
            path,
        );

        // A v5 group table normally stores only metadata. Also accept
        // UUID-only references whose children are declared on the group.
        let inline = array(node, "children", path)?;
        let separate = array(source, "children", &source_path)?;
        let (children, base) = if inline.is_empty() {
            (separate, source_path.as_str())
        } else {
            if !separate.is_empty() && separate != inline {
                return Err(ImportError::invalid(
                    format!("{path}/children"),
                    "conflicting child lists",
                ));
            }
            (inline, path)
        };
        for (i, child) in children.iter().enumerate() {
            self.visit(
                child,
                &format!("{base}/children/{i}"),
                Some(index),
                group.origin,
                depth + 1,
            )?;
        }
        Ok(())
    }

    fn element(
        &mut self,
        i: usize,
        element: &Value,
        parent: Option<usize>,
        pivot: [f64; 3],
    ) -> Result<(), ImportError> {
        let path = format!("/elements/{i}");
        let index = match parent.or(self.loose) {
            Some(index) => index,
            None => {
                let index = self.push(
                    Bone {
                        uuid: None,
                        name: String::new(),
                        parent: None,
                        pivot: [0.0; 3],
                        rotation: [0.0; 3],
                        visibility: true,
                        export: true,
                        cubes: Vec::new(),
                        locators: Vec::new(),
                    },
                    &path,
                );
                self.loose = Some(index);
                index
            }
        };
        let bone = &mut self.bones[index];
        if element["type"] == "locator" {
            bone.locators
                .push(geometry::locator(element, &path, pivot)?);
        } else {
            bone.cubes.push(geometry::cube(
                element,
                &path,
                pivot,
                self.box_uv,
                self.legacy_mirror,
                self.texture_count,
                self.report,
            )?);
        }
        Ok(())
    }
}
