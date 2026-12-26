use std::collections::BTreeMap;

#[cfg(not(target_arch = "wasm32"))]
use atoll_types::ContentId;
use atoll_types::{ApiError, ErrorCode};
use jsonschema::{Retrieve, Uri, Validator, error::ValidationErrorKind};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[cfg(not(target_arch = "wasm32"))]
use crate::Dependency;
use crate::Result;

/// Editor guidance for one field, separate from validation constraints.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct FieldHint {
    /// Display name.
    pub label: String,
    /// Optional editor group.
    pub group: Option<String>,
    /// Help text shown alongside the field.
    pub hint: Option<String>,
}

/// Presentation metadata pinned to a schema version.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct EditorMetadata {
    /// Human-readable name of the type.
    pub label: String,
    /// Group labels in display order.
    pub groups: Vec<String>,
    /// Field guidance keyed by payload JSON Pointer.
    pub fields: BTreeMap<String, FieldHint>,
}

/// An immutable, network-local definition of one version of a content type.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Schema {
    /// Stable family name, common to every version.
    pub id: String,
    /// Positive version within the family.
    pub version: u32,
    /// Self-contained JSON Schema. Local `$ref`s are supported.
    pub json_schema: Value,
    /// Editor labels, groups and per-field hints.
    #[serde(default)]
    pub editor: EditorMetadata,
    /// Source version to migration identifier for explicitly supported upgrades.
    /// The caller provides the migrated payload. Kraken validates the result.
    #[serde(default)]
    pub migrations: BTreeMap<u32, String>,
    /// Exact JSON Pointer to required target schema family. Each present field
    /// contains a ContentId string or an array of ContentId strings. Use the JSON
    /// Schema's `required` keyword to make a field mandatory.
    #[serde(default)]
    pub references: BTreeMap<String, String>,
}

impl Schema {
    /// Define a type without migration, reference or editor annotations.
    pub fn new(id: impl Into<String>, version: u32, json_schema: Value) -> Self {
        Self {
            id: id.into(),
            version,
            json_schema,
            editor: EditorMetadata::default(),
            migrations: BTreeMap::new(),
            references: BTreeMap::new(),
        }
    }

    /// Whether a saved version may stand in for this built-in one. Editor
    /// metadata never decides which payloads are valid, so it may differ.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn matches_saved(&self, saved: &Self) -> bool {
        self.id == saved.id
            && self.version == saved.version
            && self.json_schema == saved.json_schema
            && self.migrations == saved.migrations
            && self.references == saved.references
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn conflict(&self) -> ApiError {
        let mut error = ApiError::new(
            ErrorCode::Conflict,
            format!(
                "The saved schema {} version {} differs from the built-in one",
                self.id, self.version
            ),
        );
        error.details = json!({"schema": self.id, "version": self.version});
        error
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn check(&self) -> Result<()> {
        self.checked_validator().map(drop)
    }

    // A compatibility scan checks many heads against the same definition.
    // Compile its offline validator once per transaction.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn checked_validator(&self) -> Result<Validator> {
        let problem = |path: &str, message| {
            let mut error = invalid(message);
            error.details = json!({"path":path});
            error
        };
        if !valid_id(&self.id) {
            return Err(problem("/id", "provide a schema ID without spaces"));
        }
        if self.version == 0 {
            return Err(problem("/version", "provide a positive schema version"));
        }
        for (&source, migration) in &self.migrations {
            if source == 0 || source >= self.version || !valid_id(migration) {
                return Err(problem(
                    "/migrations",
                    "name a migration from an earlier positive version",
                ));
            }
        }
        for (path, target) in &self.references {
            if !valid_pointer(path) || !valid_id(target) {
                return Err(problem(
                    "/references",
                    "declare a reference with a JSON Pointer and a target schema ID",
                ));
            }
        }
        if !self.editor.fields.keys().all(|path| valid_pointer(path)) {
            return Err(problem(
                "/editor/fields",
                "use JSON Pointers for editor fields",
            ));
        }
        self.validator()
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn check_migration(&self, id: ContentId, from: u32) -> Result<()> {
        if self.version != from && !self.migrations.contains_key(&from) {
            return Err(field_error(
                id,
                "/schema_version",
                "select a schema with a migration from the current version",
            ));
        }
        Ok(())
    }

    fn validator(&self) -> Result<Validator> {
        jsonschema::options()
            .with_retriever(Offline)
            .build(&self.json_schema)
            .map_err(|error| {
                let mut failure = invalid("provide a valid self-contained JSON Schema");
                failure.details = json!({
                    "path": error.instance_path().as_str(),
                    "keyword": error.kind().keyword(),
                });
                failure
            })
    }

    pub(crate) fn validate_shape(&self, payload: &Value) -> Result<()> {
        Self::validate_payload(&self.validator()?, payload)
    }

    fn validate_payload(validator: &Validator, payload: &Value) -> Result<()> {
        validator.validate(payload).map_err(|failure| {
            // Descend through optional records and tagged variants. Branches
            // with a failed discriminator describe a different action.
            let mut error = &failure;
            while let ValidationErrorKind::AnyOf { context }
            | ValidationErrorKind::OneOfNotValid { context } = error.kind()
            {
                let wrong_tag = |child: &jsonschema::ValidationError<'_>| {
                    matches!(child.kind(), ValidationErrorKind::Constant { .. })
                        && child.instance_path().as_str().ends_with("/kind")
                };
                let nested = context
                    .iter()
                    .filter(|branch| !branch.iter().any(wrong_tag))
                    .flatten()
                    .find(|child| {
                        child.instance_path().as_str().len() > error.instance_path().as_str().len()
                            || !matches!(child.kind(), ValidationErrorKind::Type { .. })
                    })
                    .or_else(|| context.iter().flatten().find(|child| wrong_tag(child)));
                let Some(nested) = nested else { break };
                error = nested;
            }
            let mut path = error.instance_path().to_string();
            let property = match error.kind() {
                ValidationErrorKind::Required {
                    property: Value::String(name),
                } => Some(name),
                ValidationErrorKind::AdditionalProperties { unexpected }
                | ValidationErrorKind::UnevaluatedProperties { unexpected } => unexpected.first(),
                _ => None,
            };
            if let Some(name) = property {
                path.push('/');
                path.push_str(&name.replace('~', "~0").replace('/', "~1"));
            }
            if matches!(error.kind(), ValidationErrorKind::UniqueItems)
                && let Some(items) = error.instance().as_array()
            {
                let mut seen = std::collections::BTreeSet::new();
                if let Some(index) = items
                    .iter()
                    .position(|v| v.as_str().is_some_and(|s| !seen.insert(s)))
                {
                    path.push_str(&format!("/{index}"));
                }
            }
            let mut failure = invalid("correct the field to satisfy the schema");
            failure.details = json!({
                "path": path, "keyword": error.kind().keyword(),
                "schema_path": error.schema_path().as_str(),
            });
            failure
        })
    }

    // Historical data has already passed actor authorization at authoring.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn validate(&self, id: ContentId, payload: &Value) -> Result<Vec<Dependency>> {
        self.validate_as(id, payload, &|_| true)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn validate_as(
        &self,
        id: ContentId,
        payload: &Value,
        allows: &dyn Fn(&str) -> bool,
    ) -> Result<Vec<Dependency>> {
        self.validate_with(&self.validator()?, id, payload, allows)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn validate_with(
        &self,
        validator: &Validator,
        id: ContentId,
        payload: &Value,
        allows: &dyn Fn(&str) -> bool,
    ) -> Result<Vec<Dependency>> {
        Self::validate_payload(validator, payload).map_err(|mut error| {
            error.details["id"] = json!(id);
            error
        })?;
        let mut edges = crate::builtin::validate(self, id, payload, allows)?;
        for (pointer, schema) in &self.references {
            let Some(field) = payload.pointer(pointer) else {
                continue;
            };
            let mut add = |value: &Value, path: String| -> Result<()> {
                let target = value
                    .as_str()
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| field_error(id, &path, "provide a canonical content ID"))?;
                edges.push(Dependency {
                    id: target,
                    path,
                    schema: schema.clone(),
                });
                Ok(())
            };
            if let Value::Array(values) = field {
                for (i, value) in values.iter().enumerate() {
                    add(value, format!("{pointer}/{i}"))?;
                }
            } else {
                add(field, pointer.clone())?;
            }
        }
        Ok(edges)
    }
}

// Refuse external documents even if another crate enables network/file features.
struct Offline;

impl Retrieve for Offline {
    fn retrieve(
        &self,
        _: &Uri<String>,
    ) -> std::result::Result<Value, Box<dyn std::error::Error + Send + Sync>> {
        Err("external schema retrieval is disabled".into())
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty() && !id.chars().any(|c| c.is_whitespace() || c.is_control())
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn valid_pointer(pointer: &str) -> bool {
    (pointer.is_empty() || pointer.starts_with('/'))
        && pointer
            .split('~')
            .skip(1)
            .all(|s| s.starts_with(['0', '1']))
}

pub(crate) fn invalid(message: &'static str) -> ApiError {
    ApiError::new(ErrorCode::InvalidInput, message)
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn field_error(id: ContentId, path: &str, message: &'static str) -> ApiError {
    let mut error = invalid(message);
    error.details = json!({ "id": id, "path": path });
    error
}
