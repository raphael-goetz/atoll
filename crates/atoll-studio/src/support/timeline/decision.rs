//! A single staff decision can need three revision-checked writes. Only
//! perform them after review. Never repeat an issue to repair a failed close.

use atoll_client::Client;
use atoll_types::{ApiError, CaseId, ErrorCode, Plan, players::PlayerRef, sanctions::Receipt};
use serde_json::{Value, json};

use super::{CLAIM, RESOLVE, View, problem};

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod tests;

/// Keep the report as it was when the person opened the review, even if a
/// live refresh changes the status, note history or assignee underneath it.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Decision {
    pub(super) id: CaseId,
    pub(super) subject: PlayerRef,
    pub(super) revision: u64,
    pub(super) open: bool,
}

fn changed() -> ApiError {
    ApiError::new(
        ErrorCode::Conflict,
        "Review the latest report before deciding it.",
    )
}

// The only dependent inputs are the exact claim revision and the sanction ID
// returned by the reviewed issue. Do not consent to new effects, warnings,
// reassignment or any additional approval policy in a follow-up plan.
fn check_edit(plan: &Plan, input: &Value, resolve: bool) -> Result<(), ApiError> {
    let impact = &plan.impact;
    let id = input["id"].as_str().ok_or_else(changed)?;
    let approvals_ok = if resolve {
        impact.approvals == ["Human confirmation"]
    } else {
        impact.approvals.is_empty()
    };
    if !approvals_ok
        || impact.changes
            != json!({"case":id,"revision":input["expected_revision"],"change":input["change"]})
        || impact.resources != [format!("moderation.case:{id}")]
        || !impact.warnings.is_empty()
        || !impact.recovery.is_empty()
        || impact.affected_players.is_some()
        || impact.cost.is_some()
        || impact.migration.is_some()
    {
        return Err(changed());
    }
    Ok(())
}

/// During the transition a server can serialize either absent optional
/// clock fields or nulls. Never accept a different duration or an extra term.
fn same_terms(reviewed: &Value, requested: &Value) -> bool {
    fn normalized(mut terms: Value) -> Value {
        if let Some(fields) = terms.as_object_mut() {
            for field in ["starts_at", "expires_at", "duration_seconds", "address"] {
                if fields.get(field).is_some_and(Value::is_null) {
                    fields.remove(field);
                }
            }
        }
        terms
    }
    normalized(reviewed.clone()) == normalized(requested.clone())
}

impl Decision {
    pub(crate) fn case(self) -> CaseId {
        self.id
    }

    pub(crate) fn needs_claim(self) -> bool {
        self.open
    }

    pub(super) fn dismiss(self) -> Value {
        json!({"id":self.id,"expected_revision":self.revision,
            "change":{"resolve":{"resolution":"no_action","note":"Nothing wrong"}}})
    }

    async fn take(self, client: &Client) -> Result<u64, ApiError> {
        // Claim is idempotent for the current assignee. Requiring its receipt
        // before issue also keeps a second moderator from sanctioning a case
        // which they saw as claimed but do not own.
        let input = json!({"id":self.id,"expected_revision":self.revision,"change":"claim"});
        let plan = client.plan(CLAIM, &input).await?;
        check_edit(&plan, &input, false)?;
        let case = client
            .apply::<View>(CLAIM, &input, plan.plan_id, None)
            .await?
            .output
            .case;
        if case.id != self.id
            || case.subject != self.subject
            || case.status != "claimed"
            || case.pending().is_some()
            || self.revision.checked_add(u64::from(self.open)) != Some(case.revision)
        {
            return Err(changed());
        }
        Ok(case.revision)
    }

    async fn close(client: &Client, input: &Value) -> Result<Value, ApiError> {
        let plan = client.plan(RESOLVE, input).await?;
        check_edit(&plan, input, true)?;
        Ok(client
            .clone()
            .confirm(&plan.digest)
            .apply::<Value>(RESOLVE, input, plan.plan_id, None)
            .await?
            .output)
    }

    /// Called only by the explicit staff confirmation, whose text includes
    /// the claim, the selected outcome and how to record the resolution.
    pub(crate) async fn apply(
        self,
        client: &Client,
        operation: &str,
        input: &Value,
        plan: &Plan,
    ) -> Result<Value, String> {
        let issue = operation == "sanction.issue";
        // The shared dialog checks elapsed time immediately before dispatch.
        // Reject an invalid server interval before any dependent claim.
        if crate::confirm::lifetime(plan).is_zero() {
            return Err(problem(&changed()));
        }
        if issue {
            if input["subject"] != json!(self.subject)
                || input["case_id"] != json!(self.id)
                || !same_terms(&plan.impact.changes["proposal"], input)
            {
                return Err(problem(&changed()));
            }
        } else if operation != RESOLVE
            || *input != self.dismiss()
            || check_edit(plan, input, true).is_err()
        {
            return Err(problem(&changed()));
        } else if !self.open {
            // No dependent writes. Resolve itself verifies the assignee.
            return client
                .clone()
                .confirm(&plan.digest)
                .apply::<Value>(RESOLVE, input, plan.plan_id, None)
                .await
                .map(|r| r.output)
                .map_err(|e| format!("Couldn’t confirm the report was closed. {}", problem(&e)));
        }

        let revision = self.take(client).await.map_err(|e| {
            format!(
                "Couldn’t confirm the claim. {} No decision was sent.",
                problem(&e)
            )
        })?;
        let mut close = self.dismiss();
        close["expected_revision"] = json!(revision);
        if issue {
            let receipt = client
                .clone()
                .confirm(&plan.digest)
                .apply::<Receipt>(operation, input, plan.plan_id, None)
                .await
                .map_err(|e| {
                    format!(
                        "The report is claimed. Couldn’t confirm the sanction. No request to close the report was sent. {} Check earlier sanctions before trying again.",
                        problem(&e)
                    )
                })?;
            close["change"]["resolve"] = json!({
                "resolution":{"sanctioned":receipt.output.id}, "note":input["reason"]
            });
        }
        Self::close(client, &close).await.map_err(|e| {
            if issue {
                "Report claimed and sanction recorded. Couldn’t confirm the report was closed. If it’s still open, close it with the existing sanction.".into()
            } else {
                format!("The report was claimed. Couldn’t confirm its closure. {}", problem(&e))
            }
        })
    }
}
