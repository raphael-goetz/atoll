//! Resource identifiers carry no authority. Resolve descriptor visibility on
//! each access and use normal registry dispatch for every domain read.
//!
//! Views are declared as data over registry reads. Any visible read without
//! required arguments is also listed under `reads/`, and the `reads` template
//! reaches every other read, so a new operation needs no change here.

use atoll_ops::{Call, Catalog, Contract, Descriptor, Risk};
use atoll_types::{ApiError, ErrorCode};
use rmcp::{
    ErrorData,
    model::{CacheScope, ReadResourceResult, Resource, ResourceContents, ResourceTemplate},
};
use serde_json::{Map, Value, json};
use std::borrow::Cow;

use crate::{
    OperationServer,
    pages::{self, Pager},
};

const PREFIX: &str = "atoll://v1/";
const JSON: &str = "application/json";
const MARKDOWN: &str = "text/markdown";
const GUIDE: &str = include_str!("guide.md");
const READS: &str = "reads/{operation}{?input}";
// The session scope supplies this field. A URI can never select a network.
const NETWORK_FIELD: &str = "network_id";

/// A named read-only view over one registry read. `{name}` segments fill the
/// input field of the same name. Paths must be unambiguous.
struct View {
    path: &'static str,
    operation: &'static str,
    title: &'static str,
}

const VIEWS: &[View] = &[
    View {
        path: "networks",
        operation: "network.list",
        title: "Networks",
    },
    View {
        path: "nodes",
        operation: "node.list",
        title: "Nodes of the scoped network",
    },
    View {
        path: "groups",
        operation: "group.list",
        title: "Groups of the scoped network",
    },
    View {
        path: "groups/{group_id}",
        operation: "group.get",
        title: "Group desired state",
    },
    View {
        path: "instances",
        operation: "instance.list",
        title: "Instances of the scoped network",
    },
    View {
        path: "templates",
        operation: "template.list",
        title: "Server templates",
    },
    View {
        path: "environments",
        operation: "environment.list",
        title: "Environments",
    },
    View {
        path: "queues",
        operation: "queue.inspect",
        title: "Queue occupancy",
    },
    View {
        path: "maps",
        operation: "map.list",
        title: "Maps",
    },
    View {
        path: "maps/{map}/releases",
        operation: "map.release.list",
        title: "Map releases, candidates and channels",
    },
    View {
        path: "maps/{map}/releases/{release}",
        operation: "map.release.get",
        title: "Map release",
    },
    View {
        path: "content/packs",
        operation: "pack.list",
        title: "Resource pack builds",
    },
    View {
        path: "content/releases/{environment}",
        operation: "kraken.release.history",
        title: "Content releases of an environment",
    },
    View {
        path: "jobs",
        operation: "job.list",
        title: "Visible jobs",
    },
    View {
        path: "jobs/{job_id}",
        operation: "job.get",
        title: "Job status",
    },
    View {
        path: "plans/{plan_id}",
        operation: "plan.get",
        title: "Pending plan",
    },
    View {
        path: "kraken/schemas",
        operation: "kraken.schema.list",
        title: "Kraken schema versions",
    },
    View {
        path: "kraken/schemas/{schema}/{version}",
        operation: "kraken.schema.get",
        title: "Kraken schema",
    },
    View {
        path: "kraken/entries/{id}",
        operation: "kraken.entry.get",
        title: "Kraken entry",
    },
    View {
        path: "kraken/drafts/{draft_id}/diff",
        operation: "kraken.draft.diff",
        title: "Kraken draft diff",
    },
    View {
        path: "kraken/releases/{release_id}",
        operation: "kraken.release.get",
        title: "Content release manifest",
    },
];

fn resource(path: &str, name: &str, mime: &str) -> Resource {
    Resource::new(format!("{PREFIX}{path}"), name).with_mime_type(mime)
}

fn missing() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "Unknown resource")
}

fn variables(path: &str) -> impl Iterator<Item = &str> {
    path.split('/')
        .filter_map(|s| s.strip_prefix('{')?.strip_suffix('}'))
}

fn required<'a>(op: &'a Contract<'_>) -> impl Iterator<Item = &'a str> {
    op.input_schema["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

fn property<'a>(op: &'a Contract<'_>, field: &str) -> &'a Value {
    &op.input_schema["properties"][field]
}

// Reserved characters in a simple URI-template expansion are percent encoded.
fn decode(segment: &str) -> Option<String> {
    if segment.is_empty() || segment.contains(['+', '&', '=']) {
        return None;
    }
    let pair = format!("v={segment}");
    let (_, value) = url::form_urlencoded::parse(pair.as_bytes()).next()?;
    Some(value.into_owned())
}

// Template variables are strings. Convert them to the advertised scalar type.
fn coerce(schema: &Value, text: String) -> Option<Value> {
    let kinds: Vec<&str> = match &schema["type"] {
        Value::String(kind) => vec![kind.as_str()],
        Value::Array(kinds) => kinds.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    if kinds.contains(&"integer") {
        return text.parse::<u64>().ok().map(Value::from);
    }
    if kinds.contains(&"boolean") {
        return text.parse::<bool>().ok().map(Value::from);
    }
    Some(Value::String(text))
}

fn matches(pattern: &str, path: &str) -> Option<Vec<(String, String)>> {
    let pattern: Vec<_> = pattern.split('/').collect();
    let path: Vec<_> = path.split('/').collect();
    if pattern.len() != path.len() {
        return None;
    }
    let mut vars = Vec::new();
    for (expected, actual) in pattern.iter().zip(path) {
        match expected.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            Some(name) => vars.push((name.to_owned(), decode(actual)?)),
            None if *expected == actual => {}
            None => return None,
        }
    }
    Some(vars)
}

impl OperationServer {
    fn network(&self) -> Option<&str> {
        self.context.principal.scope.strip_prefix("network:")
    }

    // A required argument can come from the path or, for network_id, from
    // the session scope. Anything else needs the generic reads template.
    fn satisfiable(&self, op: &Contract<'_>, provided: &[&str]) -> bool {
        required(op).all(|field| {
            provided.contains(&field) || field == NETWORK_FIELD && self.network().is_some()
        })
    }

    fn view_op(&self, view: &View) -> Option<&Descriptor> {
        let op = self.read_descriptor(view.operation)?;
        let vars: Vec<_> = variables(view.path).collect();
        self.satisfiable(op, &vars).then_some(op)
    }

    pub(super) fn resources(&self, catalog: &Catalog<'_>) -> Vec<Resource> {
        let mut resources = Vec::new();
        if self.visible(catalog).next().is_none() {
            return resources;
        }
        resources.push(resource("limits", "MCP response limits", JSON));
        resources.push(resource("project", "Current project scope", JSON));
        resources.push(resource("operations", "Visible operation catalog", JSON));
        resources.push(resource(
            "docs/guide",
            "How to work with Atoll over MCP",
            MARKDOWN,
        ));
        let mut covered = Vec::new();
        for view in VIEWS {
            if let Some(op) = self.view_op(view) {
                covered.push(op.name);
                if variables(view.path).next().is_none() {
                    resources.push(resource(view.path, view.title, JSON));
                }
            }
        }
        for op in self.visible(catalog) {
            if op.risk == Risk::Read && !covered.contains(&op.name) && self.satisfiable(&op, &[]) {
                resources.push(resource(&format!("reads/{}", op.name), op.summary, JSON));
            }
            resources.push(resource(
                &format!("schemas/{}", op.name),
                &format!("{} schemas", op.name),
                JSON,
            ));
            resources.push(resource(&format!("operations/{}", op.name), op.name, JSON));
        }
        resources
    }

    pub(super) fn templates(&self, catalog: &Catalog<'_>) -> Vec<ResourceTemplate> {
        let mut templates: Vec<_> = VIEWS
            .iter()
            .filter(|view| variables(view.path).next().is_some() && self.view_op(view).is_some())
            .map(|view| {
                ResourceTemplate::new(format!("{PREFIX}{}", view.path), view.title)
                    .with_mime_type(JSON)
            })
            .collect();
        if self.visible(catalog).any(|op| op.risk == Risk::Read) {
            templates.push(
                ResourceTemplate::new(format!("{PREFIX}{READS}"), "Any visible read")
                    .with_description(
                        "Expand operation with a dotted read name and input with URL-encoded JSON arguments.",
                    )
                    .with_mime_type(JSON),
            );
        }
        templates
    }

    fn read_descriptor(&self, name: &str) -> Option<&Descriptor> {
        self.registry
            .descriptor(name)
            .filter(|op| op.risk == Risk::Read && self.allowed(op))
    }

    fn catalog_entry(op: &Contract<'_>) -> Value {
        json!({
            "name": op.name, "tool": op.tool_name(), "version": op.version,
            "summary": op.summary, "risk": op.risk, "capability": op.capability,
            "supports_plan": op.supports_plan,
        })
    }

    fn metadata(&self, catalog: &Catalog<'_>, path: &str) -> Result<Option<Value>, ApiError> {
        Ok(Some(match path {
            "limits" => json!({
                "max_items": pages::MAX_ITEMS, "tool_page_bytes": pages::PAGE_BYTES,
                "resource_page_bytes": pages::PAGE_BYTES / 2,
                "catalog_page_items": pages::CATALOG_ITEMS,
                "catalog_page_bytes": pages::CATALOG_BYTES,
                "cursor_ttl_seconds": pages::TTL_SECONDS,
                "continuation": "Pass next_cursor as cursor with unchanged arguments. For resources add cursor=<next_cursor> to the original URI query. Concatenate json_chunk strings before decoding JSON.",
            }),
            "project" => json!({
                "scope": self.context.principal.scope,
                "identity_kind": self.context.principal.kind(),
                "visible_operations": self.visible(catalog).count(),
            }),
            "operations" => Value::Array(
                self.visible(catalog)
                    .map(|op| Self::catalog_entry(&op))
                    .collect(),
            ),
            _ => {
                let (group, id) = path.split_once('/').unwrap_or((path, ""));
                if !matches!(group, "schemas" | "operations") {
                    return Ok(None);
                }
                let op = self
                    .visible(catalog)
                    .find(|op| op.name == id)
                    .ok_or_else(missing)?;
                if group == "schemas" {
                    json!({
                        "name": op.name, "version": op.version,
                        "input_schema": op.input_schema, "output_schema": op.output_schema,
                    })
                } else {
                    let mut entry = Self::catalog_entry(&op);
                    entry["description"] = json!(op.description);
                    entry["idempotent"] = json!(op.idempotent);
                    entry["schemas"] = json!(format!("{PREFIX}schemas/{}", op.name));
                    entry
                }
            }
        }))
    }

    // Select a read and its arguments. The authenticated context supplies the
    // network and projection, even for known immutable identifiers.
    fn route<'a>(
        &'a self,
        catalog: &'a Catalog<'_>,
        path: &str,
        input: Option<&str>,
    ) -> Result<(Cow<'a, Contract<'a>>, Value), ApiError> {
        let (op, mut args) = if let Some(name) = path.strip_prefix("reads/") {
            let op = self
                .visible(catalog)
                .find(|op| op.name == name && op.risk == Risk::Read)
                .ok_or_else(missing)?;
            let args = match input {
                None => Map::new(),
                Some(raw) => match serde_json::from_str(raw) {
                    Ok(Value::Object(args)) => args,
                    _ => {
                        return Err(ApiError::new(
                            ErrorCode::InvalidInput,
                            "Expected URL-encoded JSON object input",
                        ));
                    }
                },
            };
            (op, args)
        } else {
            if input.is_some() {
                return Err(missing());
            }
            let (view, vars) = VIEWS
                .iter()
                .find_map(|view| Some((view, matches(view.path, path)?)))
                .ok_or_else(missing)?;
            let op = self.view_op(view).ok_or_else(missing)?;
            let mut args = Map::new();
            for (name, text) in vars {
                let value = coerce(property(op, &name), text).ok_or_else(missing)?;
                args.insert(name, value);
            }
            (Cow::Borrowed(op as &Contract<'a>), args)
        };
        if let Some(network) = self.network()
            && property(&op, NETWORK_FIELD).is_object()
        {
            match args.get(NETWORK_FIELD) {
                None => {
                    args.insert(NETWORK_FIELD.into(), json!(network));
                }
                Some(value) if value == network => {}
                Some(_) => return Err(missing()),
            }
        }
        Ok((op, Value::Object(args)))
    }

    async fn lookup(
        &self,
        catalog: &Catalog<'_>,
        path: &str,
        input: Option<&str>,
        pager: &mut Pager,
    ) -> Result<(Value, bool), ApiError> {
        if self.visible(catalog).next().is_none() {
            return Err(missing());
        }
        if input.is_none()
            && let Some(value) = self.metadata(catalog, path)?
        {
            return Ok((value, false));
        }
        let (op, input) = self.route(catalog, path, input)?;
        let mut ctx = self.context.fresh();
        pager.pin_clock(&op, &mut ctx);
        let value = self
            .registry
            .dispatch_with_input(
                &ctx,
                op.name,
                Call {
                    input,
                    ..Call::default()
                },
                |op, input| pager.prepare(op, input),
            )
            .await?;
        Ok((value, pages::domain_page(&op)))
    }

    pub(super) async fn resource(&self, uri: String) -> Result<ReadResourceResult, ErrorData> {
        let snapshot = self.catalog()?;
        let catalog = &snapshot;
        let unavailable = || ErrorData::resource_not_found("Resource unavailable", None);
        let (base, query) = uri.split_once('?').unwrap_or((uri.as_str(), ""));
        let path = base.strip_prefix(PREFIX).ok_or_else(unavailable)?;
        if path == "docs/guide" && query.is_empty() && self.visible(catalog).next().is_some() {
            let content = ResourceContents::text(GUIDE, uri.clone()).with_mime_type(MARKDOWN);
            return Ok(ReadResourceResult::new(vec![content]));
        }
        let (mut input, mut cursor) = (None, None);
        for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
            let slot = match key.as_ref() {
                "input" => &mut input,
                "cursor" => &mut cursor,
                _ => return Err(unavailable()),
            };
            if slot.replace(value.into_owned()).is_some() {
                return Err(unavailable());
            }
        }
        // Bind continuations to the resource and its arguments, not the cursor.
        let binding = json!({"path": path, "input": input});
        let mut pager = Pager::new(
            &self.context.principal,
            "resources/read",
            &binding,
            cursor.as_deref(),
        )
        .map_err(crate::continuation_error)?;
        let (value, domain_page) = self
            .lookup(catalog, path, input.as_deref(), &mut pager)
            .await
            .map_err(|error| match error.code {
                ErrorCode::Forbidden | ErrorCode::Unauthorized | ErrorCode::NotFound => {
                    unavailable()
                }
                _ => ErrorData::invalid_params("Resource read failed", Some(json!(error))),
            })?;
        // Resource JSON travels in a text string, so reserve space for escaping.
        let page = pager
            .read(value, domain_page, pages::PAGE_BYTES / 2)
            .map_err(crate::continuation_error)?;
        let content = ResourceContents::text(page.to_string(), uri).with_mime_type(JSON);
        Ok(ReadResourceResult::new(vec![content])
            .with_cache_scope(CacheScope::Private)
            .with_ttl_ms(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guide_names_required_scale_fields() {
        let registry = atoll_auth::registry().unwrap();
        let op = registry.descriptor_by_tool("group_scale").unwrap();
        let section = GUIDE.split_once("## Arguments").unwrap().1;
        let args = section.split_once("## Reads").unwrap().0;
        for field in required(op) {
            assert!(args.contains(&format!("`{field}`")), "missing {field}");
        }
        assert!(args.contains("`expires_at`"));
    }

    #[test]
    fn view_paths_are_unambiguous_and_decode_reserved_characters() {
        for (i, a) in VIEWS.iter().enumerate() {
            for b in &VIEWS[i + 1..] {
                let probe = a.path.replace(['{', '}'], "");
                assert!(
                    matches(b.path, &probe).is_none() || matches(a.path, &probe).is_none(),
                    "{} and {} overlap",
                    a.path,
                    b.path
                );
            }
        }
        let vars = matches(
            "kraken/schemas/{schema}/{version}",
            "kraken/schemas/a%2Fb/2",
        )
        .unwrap();
        assert_eq!(vars[0], ("schema".into(), "a/b".into()));
        assert!(matches("kraken/schemas/{schema}/{version}", "kraken/schemas/a+b/2").is_none());
        assert_eq!(
            coerce(&json!({"type":"integer"}), "7".into()),
            Some(json!(7))
        );
        assert_eq!(coerce(&json!({"type":"integer"}), "x".into()), None);
    }
}
