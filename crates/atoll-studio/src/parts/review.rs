//! The page supplies arguments. Only the registry and the signed plan
//! describe the operation in the confirmation window.
use atoll_types::{ApiError, ErrorCode, OperationDescriptor, Plan, Risk};
use atoll_ui::{Button, Modal};
use dioxus::prelude::*;
use serde_json::Value;

use super::index::{Directory, Target};
use crate::{Route, confirm::Confirm, instances::failure, workspace::Session};

pub(super) const SAVE: &str = "part.recipe.save";
pub(super) const REPLACE: &str = "part.replace";

#[derive(Clone, PartialEq)]
pub(super) struct Request {
    pub generation: u64,
    pub operation: String,
    pub input: Value,
}

impl Request {
    fn permitted(&self, directory: Directory, route: &Route, session: Session) -> bool {
        let state = directory.data.peek();
        let Some(index) = &state.value else {
            return false;
        };
        if state.error.is_some() || index.generation != self.generation {
            return false;
        }
        let Some(item) = index.find(route) else {
            return false;
        };
        let offered = match &item.target {
            Target::Page { operations, .. } => operations.contains(&self.operation),
            Target::Recipe { recipe } => {
                matches!(self.operation.as_str(), SAVE | REPLACE)
                    && self.input["recipe"] == recipe.as_str()
            }
        };
        offered
            && session.catalog.peek().iter().any(|op| {
                op.name == self.operation
                    && crate::console::available(op)
                    && (op.supports_plan || op.risk == Risk::Read)
            })
    }

    fn check_plan(&self, plan: &Plan) -> Result<(), ApiError> {
        // part.replace receives its generation from the plan, while a
        // complete recipe submission carries it in the request itself.
        if self.operation == REPLACE
            && plan.impact.changes["generation"].as_u64() != Some(self.generation)
        {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "The part changed. Check the recipe again.",
            ));
        }
        Ok(())
    }
}

enum Answer {
    Plan(Box<Plan>),
    Read(Value),
}

async fn prepare(
    request: Request,
    session: Session,
    op: OperationDescriptor,
) -> Result<Answer, ApiError> {
    let client = session.client.peek().clone();
    if op.risk == Risk::Read {
        let result = client.read::<Value>(&op.name, &request.input).await?;
        return Ok(Answer::Read(crate::console::public_copy(
            &result.output,
            &op.output_schema,
        )));
    }
    let plan = client.plan(&op.name, &request.input).await?;
    request.check_plan(&plan)?;
    Ok(Answer::Plan(Box::new(plan)))
}

#[component]
pub(super) fn Review(
    mut request: Signal<Option<Request>>,
    on_saved: EventHandler<Value>,
) -> Element {
    let session = use_context::<Session>();
    let directory = use_context::<Directory>();
    let route = use_route::<Route>();
    let Some(change) = use_hook(|| request.peek().clone()) else {
        return rsx! {};
    };
    let mut pending = use_signal(|| false);
    let mut unsure = use_signal(|| None::<String>);
    let mut error = use_signal(|| None::<String>);
    let original = change.clone();
    let location = route.clone();
    let mut result = use_resource(move || {
        let change = original.clone();
        let route = location.clone();
        async move {
            if !change.permitted(directory, &route, session) {
                return Err(ApiError::new(
                    ErrorCode::Forbidden,
                    "This action is unavailable.",
                ));
            }
            let op = session
                .catalog
                .peek()
                .iter()
                .find(|op| op.name == change.operation)
                .cloned()
                .ok_or_else(|| {
                    ApiError::new(ErrorCode::Forbidden, "This action is unavailable.")
                })?;
            let result = prepare(change, session, op).await;
            session.checked("part action", &result);
            result
        }
    });
    let close = move |_| {
        if !*pending.peek() {
            request.set(None);
        }
    };
    let allowed = change.permitted(directory, &route, session);
    let catalog = session.catalog.read();
    let Some(op) = catalog
        .iter()
        .find(|op| allowed && op.name == change.operation)
    else {
        return rsx! { Modal { id:"part-unavailable", title:"Action unavailable", on_dismiss:close,
            p { role:"alert", "This page or your access changed. Close this review and check the page again." }
        } };
    };
    if let Some(message) = unsure() {
        return rsx! { crate::console::RetryReview { message, on_cancel:close, on_review:move |_| unsure.set(None) } };
    }
    let answer = result.read();
    let plan = match answer.as_ref() {
        Some(Ok(Answer::Plan(plan))) => plan.as_ref().clone(),
        Some(Ok(Answer::Read(output))) => {
            let text = serde_json::to_string_pretty(output).unwrap_or_default();
            return rsx! { Modal { id:"part-answer", title:op.summary.clone(), on_dismiss:close, pre { "{text}" } } };
        }
        other => {
            return rsx! {
                Modal { id:"part-request", title:op.summary.clone(), on_dismiss:close,
                    if let Some(Err(problem)) = other {
                        p { role:"alert", {failure(problem)} }
                        Button { label:"Try again", on_press:move |_| result.restart() }
                    } else {
                        p { role:"status", "Checking with Atoll…" }
                    }
                }
            };
        }
    };
    let mut scope = session.scope();
    scope.target.clone_from(&op.name);
    let sentences: Vec<_> = plan.impact.resources.iter().take(5).cloned().collect();
    rsx! {
        Confirm { key:"{plan.plan_id}", plan:plan.clone(), action:op.summary.clone(), scope,
            sentences, destructive:op.risk == Risk::Destructive,
            connected:session.connected(), on_cancel:close,
            pending:pending().then(|| "Saving".to_owned()), error:error(),
            on_confirm:move |approved:Plan| {
                if *pending.peek() || !session.connected() || request.peek().as_ref() != Some(&change)
                    || !change.permitted(directory, &route, session)
                    || approved.plan_id != plan.plan_id || approved.digest != plan.digest {
                    return;
                }
                pending.set(true);
                let change = change.clone();
                spawn(async move {
                    let result = (session.client)().confirm(&approved.digest)
                        .apply::<Value>(&change.operation, &change.input, approved.plan_id, None).await;
                    pending.set(false);
                    session.checked("part action", &result);
                    match result {
                        Ok(receipt) => {
                            request.set(None);
                            on_saved.call(receipt.output);
                            directory.refresh.call(());
                        }
                        Err(e) if e.retryable && e.code != ErrorCode::Conflict => unsure.set(Some(failure(&e))),
                        Err(e) => error.set(Some(failure(&e))),
                    }
                });
            }
        }
    }
}
