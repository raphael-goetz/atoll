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
}

impl ReferenceProblems {
    pub(crate) fn add(&mut self, id: ContentId, path: &str, reason: &str) {
        if !self.fields.is_empty() {
            self.message.push(' ');
        }
        self.message.push_str(&location(path));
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

    pub(crate) fn finish(self) -> Result<()> {
        let Some((id, path)) = self.fields.first() else {
            return Ok(());
        };
        let mut error = ApiError::new(ErrorCode::InvalidInput, self.message);
        error.details = json!({"id": id, "path": path});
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
    definition: &'a Value,
    edges: Vec<Dependency>,
    issues: ReferenceProblems,
    checked_lists: HashSet<String>,
}

impl Schema {
    /// Expand each `*` in a reference pointer over one array, preserving
    /// payload order and escaping. A terminal list of IDs also accepts the
    /// pointer of the list itself. Absent optional fields add no edges.
    pub(crate) fn declared_references(
        &self,
        id: ContentId,
        payload: &Value,
        check_remaining: impl FnOnce(&[Dependency], &mut ReferenceProblems) -> Result<()>,
    ) -> Result<Vec<Dependency>> {
        let mut result = Expansion {
            id,
            definition: &self.json_schema,
            edges: Vec::new(),
            issues: ReferenceProblems::default(),
            checked_lists: HashSet::new(),
        };
        for (pattern, family) in &self.references {
            result.walk(payload, &self.json_schema, pattern, "", family)?;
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
        let schema = local(self.definition, schema);
        if part == "*" {
            let Some(values) = value.as_array() else {
                return Err(field_error(
                    self.id,
                    path,
                    "use a list for a repeated reference",
                ));
            };
            let item = local(self.definition, &schema["items"]);
            let keyed = item["required"]
                .as_array()
                .is_some_and(|fields| fields.iter().any(|name| name == "id"))
                && local(self.definition, &item["properties"]["id"])["type"] == "string"
                && self.checked_lists.insert(path.to_owned());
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
