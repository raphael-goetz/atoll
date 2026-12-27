//! Scope and credentials come exclusively from the authenticated Studio shell.
//! The client already owns CSRF, confirmation headers and retry identities.

use atoll_client::Client;
use atoll_types::{ApiError, CallRequest, Cursor, ErrorCode, Impact, Page, Plan};
use dioxus::prelude::ReadableExt;
use serde::Deserialize;
use serde_json::{Value, json};

use super::Cms;

/// One page serves both publication attribution and change ordering.
#[derive(Deserialize, Clone, PartialEq)]
pub(super) struct Evidence {
    pub action: String,
    pub target: String,
    pub sequence: u64,
    pub after: String,
    pub actor: Value,
    pub at: String,
}

// Draft IDs are strings and manifests contain integer numbers only. Sorting
// the keys produces the same compact bytes as the audit writer.
pub(super) fn evidence_key(value: &mut Value) -> String {
    value.sort_all_objects();
    blake3::hash(value.to_string().as_bytes())
        .to_hex()
        .to_string()
}

pub(crate) async fn collect(
    client: &Client,
    name: &str,
    mut input: Value,
) -> Result<Vec<Value>, ApiError> {
    if input.get("limit").is_none() {
        input["limit"] = json!(32);
    }
    let mut call = CallRequest {
        input,
        ..CallRequest::default()
    };
    let mut rows = Vec::new();
    loop {
        let response = client.invoke::<Page<Value>>(name, &call).await?;
        rows.extend(response.output.items);
        let Some(next) = response.next_cursor else {
            return Ok(rows);
        };
        if call.cursor.as_ref() == Some(&next) {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "The list changed. Refresh and try again.",
            ));
        }
        // Sparse filters may yield an empty page with a valid continuation.
        call.cursor = Some(next);
    }
}

impl Cms {
    pub(super) async fn audit(self, cursor: Option<Cursor>) -> Result<Page<Evidence>, ApiError> {
        let request = CallRequest {
            input: json!({"limit":32}),
            cursor,
            ..CallRequest::default()
        };
        let response = self.result(
            (self.session.client)()
                .invoke::<Page<Evidence>>("kraken.history.audit", &request)
                .await,
        )?;
        Ok(Page {
            items: response.output.items,
            next_cursor: response.next_cursor,
        })
    }

    pub(super) fn can(self, name: &str) -> bool {
        let name = format!("kraken.{name}");
        self.session.catalog.read().iter().any(|op| op.name == name)
    }

    pub(super) fn connected(self) -> bool {
        self.session.connected()
    }

    fn result<T>(self, result: Result<T, ApiError>) -> Result<T, ApiError> {
        if result
            .as_ref()
            .is_err_and(|e| e.code == ErrorCode::Unauthorized)
        {
            self.session.expired.call(());
        }
        result
    }

    fn writer(self, name: &str) -> Result<Client, ApiError> {
        if !self.can(name) {
            return Err(ApiError::new(
                ErrorCode::Forbidden,
                "This change requires additional permissions.",
            ));
        }
        if !self.connected() {
            return Err(ApiError::new(
                ErrorCode::Unavailable,
                "Reconnect before saving changes.",
            ));
        }
        Ok((self.session.client)())
    }

    pub(super) async fn read(self, name: &str, input: Value) -> Result<Value, ApiError> {
        if name == "schema.check" {
            let rows = self.pages(name, input).await?;
            let issues: Vec<_> = rows.iter().filter(|row| !row["issue"].is_null()).map(|row|
                json!({"id":row["id"], "key":row["key"], "message":row["issue"]["message"], "details":row["issue"]["details"]})
            ).collect();
            return Ok(json!({"checked": rows.len(), "issues": issues}));
        }
        let client = (self.session.client)();
        let response = self.result(client.read(&format!("kraken.{name}"), &input).await)?;
        Ok(response.output)
    }

    pub(super) async fn pages(self, name: &str, input: Value) -> Result<Vec<Value>, ApiError> {
        let client = (self.session.client)();
        self.result(collect(&client, &format!("kraken.{name}"), input).await)
    }

    pub(super) async fn dry_run(self, name: &str, input: Value) -> Result<Impact, ApiError> {
        self.result(
            self.writer(name)?
                .dry_run(&format!("kraken.{name}"), &input)
                .await,
        )
    }

    pub(super) async fn plan(self, name: &str, input: Value) -> Result<Plan, ApiError> {
        self.result(
            self.writer(name)?
                .plan(&format!("kraken.{name}"), &input)
                .await,
        )
    }

    /// Called only from explicit confirmation of a reviewed deployment plan.
    pub(super) async fn apply(
        self,
        name: &str,
        input: Value,
        plan: &Plan,
    ) -> Result<Value, ApiError> {
        let client = self.writer(name)?.confirm(&plan.digest);
        self.result(
            client
                .apply(&format!("kraken.{name}"), &input, plan.plan_id, None)
                .await,
        )
        .map(|r| r.output)
    }

    pub(super) async fn save(
        self,
        name: &str,
        input: Value,
        plan: Plan,
    ) -> Result<Value, ApiError> {
        if !plan.impact.approvals.is_empty()
            || name.starts_with("release.")
            || name.starts_with("rollout.")
        {
            return Err(ApiError::new(
                ErrorCode::Forbidden,
                "Review and confirm this plan before applying it.",
            ));
        }
        let client = self.writer(name)?;
        self.result(
            client
                .apply(&format!("kraken.{name}"), &input, plan.plan_id, None)
                .await,
        )
        .map(|r| r.output)
    }

    pub(super) async fn write(self, name: &str, input: Value) -> Result<Value, ApiError> {
        let plan = self.plan(name, input.clone()).await?;
        self.save(name, input, plan).await
    }
}
