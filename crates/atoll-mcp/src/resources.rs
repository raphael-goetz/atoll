//! Resource identifiers carry no authority. Resolve descriptor visibility on
//! each access and use normal registry dispatch for every domain read.

use atoll_ops::{Call, Descriptor, Risk};
use atoll_types::{ApiError, ErrorCode};
use rmcp::{
    ErrorData,
    model::{CacheScope, ReadResourceResult, Resource, ResourceContents, ResourceTemplate},
};
use serde_json::{Value, json};

use crate::{
    OperationServer,
    pages::{self, Pager},
};

const PREFIX: &str = "atoll://v1/";
const JSON: &str = "application/json";
const SCHEMAS: &str = "kraken.schema.list";
const SCHEMA: &str = "kraken.schema.get";
const ENTRY: &str = "kraken.entry.get";
const DIFF: &str = "kraken.draft.diff";
const MANIFEST: &str = "kraken.release.get";

fn resource(path: &str, name: &str) -> Resource {
    Resource::new(format!("{PREFIX}{path}"), name).with_mime_type(JSON)
}

// URI templates select only a read and its object. The authenticated context
// supplies the network and projection, even for known immutable identifiers.
fn kraken_read(path: &str) -> Option<(&'static str, Value)> {
    let segments = path.splitn(4, '/').collect::<Vec<_>>();
    Some(match segments.as_slice() {
        ["schemas"] => (SCHEMAS, json!({})),
        ["schemas", id, version] if !id.contains(['+', '&', '=']) => {
            // Reserved characters in a simple URI-template expansion are percent encoded.
            let (schema, _) = url::form_urlencoded::parse(id.as_bytes()).next()?;
            let version = version.parse::<u32>().ok()?;
            (SCHEMA, json!({ "schema": schema, "version": version }))
        }
        ["entries", id] => (ENTRY, json!({ "id": id })),
        ["drafts", id, "diff"] => (DIFF, json!({ "draft_id": id })),
        ["releases", id] => (MANIFEST, json!({ "release_id": id })),
        _ => return None,
    })
}

impl OperationServer {
    pub(super) fn resources(&self) -> Vec<Resource> {
        let mut resources = Vec::new();
        if self.visible().next().is_some() {
            resources.push(resource("limits", "MCP response limits"));
            resources.push(resource("project", "Current project scope"));
        }
        for op in self.visible() {
            if op.name == "job.list" {
                resources.push(resource("jobs", "Visible jobs"));
            }
            if op.name == SCHEMAS && op.risk == Risk::Read {
                resources.push(resource("kraken/schemas", "Kraken schema versions"));
            }
            resources.push(resource(
                &format!("schemas/{}", op.name),
                &format!("{} schemas", op.name),
            ));
            resources.push(resource(&format!("operations/{}", op.name), op.name));
        }
        resources
    }

    pub(super) fn templates(&self) -> Vec<ResourceTemplate> {
        [
            ("plan.get", "plans/{plan_id}", "Pending plan"),
            ("job.get", "jobs/{job_id}", "Job status"),
            (SCHEMA, "kraken/schemas/{schema}/{version}", "Kraken schema"),
            (ENTRY, "kraken/entries/{id}", "Kraken entry"),
            (DIFF, "kraken/drafts/{draft_id}/diff", "Kraken draft diff"),
            (
                MANIFEST,
                "kraken/releases/{release_id}",
                "Kraken release manifest",
            ),
        ]
        .into_iter()
        .filter(|(operation, _, _)| self.read_descriptor(operation).is_some())
        .map(|(_, path, title)| {
            ResourceTemplate::new(format!("{PREFIX}{path}"), title).with_mime_type(JSON)
        })
        .collect()
    }

    fn read_descriptor(&self, name: &str) -> Option<&Descriptor> {
        self.registry
            .descriptor(name)
            .filter(|op| op.risk == Risk::Read && self.allowed(op))
    }

    async fn lookup(&self, path: &str, pager: &Pager) -> Result<(Value, bool), ApiError> {
        let missing = || ApiError::new(ErrorCode::NotFound, "Unknown resource");
        if matches!(path, "limits" | "project") && self.visible().next().is_some() {
            let value = if path == "limits" {
                json!({
                    "max_items": pages::MAX_ITEMS, "tool_page_bytes": pages::PAGE_BYTES,
                    "cursor_ttl_seconds": pages::TTL_SECONDS,
                    "continuation": "Pass next_cursor as cursor with unchanged arguments. For resources append ?cursor= to the original URI. Concatenate json_chunk strings before decoding JSON.",
                })
            } else {
                json!({
                    "scope": self.context.principal.scope,
                    "identity_kind": self.context.principal.kind(),
                    "visible_operations": self.visible().count(),
                })
            };
            return Ok((value, false));
        }
        let (group, id) = path.split_once('/').unwrap_or((path, ""));
        if matches!(group, "schemas" | "operations") {
            let op = self
                .registry
                .descriptor(id)
                .filter(|op| self.allowed(op))
                .ok_or_else(missing)?;
            let value = if group == "schemas" {
                json!({
                    "name": op.name, "version": op.version,
                    "input_schema": op.input_schema, "output_schema": op.output_schema,
                })
            } else {
                json!({
                    "name": op.name, "version": op.version, "summary": op.summary,
                    "description": op.description, "capability": op.capability, "risk": op.risk,
                    "idempotent": op.idempotent, "supports_plan": op.supports_plan,
                    "tool": op.tool_name(), "schemas": format!("{PREFIX}schemas/{}", op.name),
                })
            };
            return Ok((value, false));
        }
        let (name, input) = match group {
            "jobs" if path == "jobs" => ("job.list", json!({})),
            "jobs" if !id.is_empty() => ("job.get", json!({ "job_id": id })),
            "plans" if !id.is_empty() => ("plan.get", json!({ "plan_id": id })),
            "kraken" => kraken_read(id).ok_or_else(missing)?,
            _ => return Err(missing()),
        };
        let op = self.read_descriptor(name).ok_or_else(missing)?;
        let value = self
            .registry
            .dispatch_with_input(
                &self.context.fresh(),
                name,
                Call {
                    input,
                    ..Call::default()
                },
                |op, input| pager.prepare(op, input),
            )
            .await?;
        Ok((value, pages::domain_page(op)))
    }

    pub(super) async fn resource(&self, uri: String) -> Result<ReadResourceResult, ErrorData> {
        let missing = || ErrorData::resource_not_found("Resource unavailable", None);
        let (base, cursor) = match uri.split_once("?cursor=") {
            Some((base, cursor)) => (base, Some(cursor)),
            None => (uri.as_str(), None),
        };
        let path = base.strip_prefix(PREFIX).ok_or_else(missing)?;
        let pager = Pager::new(&self.context.principal, base, &Value::Null, cursor)
            .map_err(crate::continuation_error)?;
        let (value, domain_page) =
            self.lookup(path, &pager)
                .await
                .map_err(|error| match error.code {
                    ErrorCode::Forbidden | ErrorCode::Unauthorized | ErrorCode::NotFound => {
                        missing()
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
