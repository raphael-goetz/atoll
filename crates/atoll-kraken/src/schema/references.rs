use std::collections::HashSet;

use super::*;

#[cfg(test)]
mod tests;

// Keep the first field for existing editor focus and all the other positions
// for a single repair pass. Never disclose a target's ID, key or actual type.
#[derive(Default)]
pub(crate) struct ReferenceProblems {
    fields: Vec<(ContentId, String)>,
    message: String,
    omitted: usize,
}

impl ReferenceProblems {
    pub(crate) fn add(&mut self, id: ContentId, path: &str, reason: &str) {
        // A short, malformed array must not amplify a long schema name
        // into an arbitrarily large reply. Keep the part checker's budget.
        let path = &path[..path.floor_char_boundary(1024)];
        let reason = &reason[..reason.floor_char_boundary(1024)];
        let label = location(path);
        if self.fields.len() >= 256
            || self.message.len() + label.len() + reason.len() + 80 > 64 * 1024
        {
            self.omitted += 1;
            return;
        }
        if !self.fields.is_empty() {
            self.message.push(' ');
        }
        self.message.push_str(&label);
        self.message.push(' ');
        self.message.push_str(reason);
        self.message.push('.');
        self.fields.push((id, path.to_owned()));
    }

    pub(crate) fn unresolved(&mut self, id: ContentId, edge: &Dependency) {
        self.add(
            id,
            &edge.path,
            &format!("needs a live entry of type {}", edge.schema),
        );
    }

    pub(crate) fn finish(mut self) -> Result<()> {
        let Some((id, path)) = self.fields.first() else {
            return Ok(());
        };
        if self.omitted > 0 {
            self.message.push_str(&format!(
                " Fix these fields and check again for {} more.",
                self.omitted
            ));
        }
        let mut error = ApiError::new(ErrorCode::InvalidInput, self.message);
        error.details = json!({"id": id, "path": path, "keyword":"reference"});
        if self.fields.len() > 1 {
            error.details["field_paths"] =
                json!(self.fields.iter().map(|(_, p)| p).collect::<Vec<_>>());
        }
        Err(error)
    }
}

// Convert a concrete pointer, including nested array positions, into the
// words and one-based numbers an author sees on the form.
fn location(path: &str) -> String {
    let mut parts = path.split('/').skip(1).peekable();
    let mut labels = Vec::new();
    while let Some(part) = parts.next() {
        let name = part
            .replace("~1", "/")
            .replace("~0", "~")
            .replace(['_', '-'], " ");
        let label = if let Some(position) = parts
            .peek()
            .and_then(|n| n.parse::<usize>().ok())
            .and_then(|n| n.checked_add(1))
        {
            parts.next();
            let singular = name.strip_suffix('s').unwrap_or(&name);
            format!("{singular} {position}")
        } else if let Some(position) = part.parse::<usize>().ok().and_then(|n| n.checked_add(1)) {
            format!("row {position}")
        } else if !labels.is_empty() && parts.peek().is_none() {
            format!("the {name}")
        } else {
            name
        };
        labels.push(label);
    }
    let mut label = labels.join(", ");
    if let Some(first) = label.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    if label.is_empty() {
        "This field".into()
    } else {
        label
    }
}

struct Expansion<'a> {
    id: ContentId,
    definition: &'a Schema,
    payload: &'a Value,
    edges: Vec<Dependency>,
    issues: ReferenceProblems,
    checked_lists: HashSet<String>,
}

impl Schema {
    fn reference_at(&self, payload: &Value, path: &str) -> Option<&str> {
        if let Some(family) = self.references.get(path) {
            return Some(family);
        }
        let mut pattern = String::new();
        let mut parent = payload;
        for field in path.split('/').skip(1) {
            pattern.push('/');
            pattern.push_str(if parent.is_array() { "*" } else { field });
            parent = parent.pointer(&format!("/{field}")).unwrap_or(&Value::Null);
        }
        self.references.get(&pattern).map(String::as_str)
    }

    /// Expand each `*` in a reference pointer over one array, preserving
    /// payload order and escaping. A terminal list of IDs also accepts the
    /// pointer of the list itself. Absent optional fields add no edges.
    pub(super) fn declared_references(
        &self,
        id: ContentId,
        payload: &Value,
        invalid_shape: Option<&Validator>,
        check_remaining: impl FnOnce(&[Dependency], &mut ReferenceProblems) -> Result<()>,
    ) -> Result<Vec<Dependency>> {
        if self.references.is_empty() {
            return Ok(Vec::new());
        }
        let mut result = Expansion {
            id,
            definition: self,
            payload,
            edges: Vec::new(),
            issues: ReferenceProblems::default(),
            checked_lists: HashSet::new(),
        };
        for (pattern, family) in &self.references {
            result.walk(payload, &self.json_schema, pattern, "", family)?;
        }
        // Only JSON Schema can tell whether a missing field is mandatory,
        // including a conditional requirement on one particular row.
        if let Some(validator) = invalid_shape {
            for error in validator.iter_errors(payload) {
                if let ValidationErrorKind::Required {
                    property: Value::String(name),
                } = error.kind()
                {
                    let path = format!(
                        "{}/{}",
                        error.instance_path(),
                        name.replace('~', "~0").replace('/', "~1")
                    );
                    if let Some(family) = self.reference_at(payload, &path) {
                        result
                            .issues
                            .add(id, &path, &format!("needs an entry of type {family}"));
                    }
                }
            }
        }
        // A malformed ID stops the save before the transactional graph
        // check. Also report valid IDs pointing to missing or wrong entries.
        if !result.issues.fields.is_empty() {
            check_remaining(&result.edges, &mut result.issues)?;
            result.issues.finish()?;
        }
        Ok(result.edges)
    }
}

impl Expansion<'_> {
    fn add(&mut self, value: &Value, path: String, family: &str) {
        if let Some(id) = value.as_str().and_then(|s| s.parse().ok()) {
            self.edges.push(Dependency {
                id,
                path,
                schema: family.to_owned(),
            });
        } else {
            self.issues.add(
                self.id,
                &path,
                &format!("needs an entry ID of type {family}"),
            );
        }
    }

    fn walk(
        &mut self,
        value: &Value,
        schema: &Value,
        pattern: &str,
        path: &str,
        family: &str,
    ) -> Result<()> {
        let Some(rest) = pattern.strip_prefix('/') else {
            if let Some(values) = value.as_array() {
                for (i, item) in values.iter().enumerate() {
                    self.add(item, format!("{path}/{i}"), family);
                }
            } else {
                self.add(value, path.to_owned(), family);
            }
            return Ok(());
        };
        let (part, rest) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let root = &self.definition.json_schema;
        let schema = local(root, schema);
        if part == "*" {
            let Some(values) = value.as_array() else {
                return Err(field_error(
                    self.id,
                    path,
                    "use a list for a repeated reference",
                ));
            };
            let item = local(root, &schema["items"]);
            let keyed = item["required"]
                .as_array()
                .is_some_and(|fields| fields.iter().any(|name| name == "id"))
                && local(root, &item["properties"]["id"])["type"] == "string"
                && self.checked_lists.insert(path.to_owned())
                && self
                    .definition
                    .reference_at(self.payload, &format!("{path}/0/id"))
                    .is_none();
            let mut ids = HashSet::new();
            for (i, row) in values.iter().enumerate() {
                let path = format!("{path}/{i}");
                if keyed
                    && let Some(key) = row["id"].as_str()
                    && !ids.insert(key)
                {
                    self.issues.add(
                        self.id,
                        &format!("{path}/id"),
                        "must be unique in this list",
                    );
                }
                self.walk(row, item, rest, &path, family)?;
            }
        } else {
            let token = format!("/{part}");
            if let Some(child) = value.pointer(&token) {
                let sub = schema["properties"].pointer(&token).unwrap_or(&Value::Null);
                self.walk(child, sub, rest, &format!("{path}{token}"), family)?;
            }
        }
        Ok(())
    }
}

// Follow the same bounded chains of local definitions as the part checker.
// Only row identity needs schema hints. Every edge comes from the payload.
fn local<'a>(root: &'a Value, mut node: &'a Value) -> &'a Value {
    for _ in 0..32 {
        let Some(target) = node["$ref"]
            .as_str()
            .and_then(|r| r.strip_prefix('#'))
            .and_then(|p| root.pointer(p))
        else {
            break;
        };
        node = target;
    }
    node
}
