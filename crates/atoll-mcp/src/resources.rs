//! Resource identifiers carry no authority. Resolve descriptor visibility on
//! each access and use normal registry dispatch for every domain read.

use atoll_ops::{Call, Risk};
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

fn resource(path: &str, name: &str) -> Resource {
    Resource::new(format!("{PREFIX}{path}"), name).with_mime_type(JSON)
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
        ]
        .into_iter()
        .filter(|(operation, _, _)| self.can_read(operation))
        .map(|(_, path, title)| {
            ResourceTemplate::new(format!("{PREFIX}{path}"), title).with_mime_type(JSON)
        })
        .collect()
    }

    fn can_read(&self, name: &str) -> bool {
        self.registry
            .descriptor(name)
            .is_some_and(|op| op.risk == Risk::Read && self.allowed(op))
    }

    async fn lookup(&self, path: &str) -> Result<Value, ApiError> {
        let missing = || ApiError::new(ErrorCode::NotFound, "Unknown resource");
        if matches!(path, "limits" | "project") && self.visible().next().is_some() {
            return Ok(if path == "limits" {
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
            });
        }
        let (group, id) = path.split_once('/').unwrap_or((path, ""));
        if matches!(group, "schemas" | "operations") {
            let op = self
                .registry
                .descriptor(id)
                .filter(|op| self.allowed(op))
                .ok_or_else(missing)?;
            return Ok(if group == "schemas" {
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
            });
        }
        let (name, input) = match group {
            "jobs" if path == "jobs" => ("job.list", json!({})),
            "jobs" if !id.is_empty() => ("job.get", json!({ "job_id": id })),
            "plans" if !id.is_empty() => ("plan.get", json!({ "plan_id": id })),
            _ => return Err(missing()),
        };
        if !self.can_read(name) {
            return Err(missing());
        }
        self.registry
            .dispatch(
                &self.context.fresh(),
                name,
                Call {
                    input,
                    ..Call::default()
                },
            )
            .await
    }

    pub(super) async fn resource(&self, uri: String) -> Result<ReadResourceResult, ErrorData> {
        let missing = || ErrorData::resource_not_found("Resource unavailable", None);
        let (base, cursor) = match uri.split_once("?cursor=") {
            Some((base, cursor)) => (base, Some(cursor)),
            None => (uri.as_str(), None),
        };
        let path = base.strip_prefix(PREFIX).ok_or_else(missing)?;
        let value = self.lookup(path).await.map_err(|error| match error.code {
            ErrorCode::Forbidden | ErrorCode::Unauthorized | ErrorCode::NotFound => missing(),
            _ => ErrorData::invalid_params("Resource read failed", Some(json!(error))),
        })?;
        // Resource JSON travels in a text string, so reserve space for escaping.
        let page = Pager::new(&self.context.principal, base, &Value::Null, cursor)
            .and_then(|pager| pager.read(value, false, pages::PAGE_BYTES / 2))
            .map_err(crate::continuation_error)?;
        let content = ResourceContents::text(page.to_string(), uri).with_mime_type(JSON);
        Ok(ReadResourceResult::new(vec![content])
            .with_cache_scope(CacheScope::Private)
            .with_ttl_ms(0))
    }
}
