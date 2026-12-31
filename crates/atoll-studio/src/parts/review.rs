//! The page supplies arguments. Only the registry and the signed plan
//! describe the operation in the confirmation window.
use atoll_types::{ApiError, ErrorCode, OperationDescriptor, Plan, Risk};
use atoll_ui::{Button, Modal};
use dioxus::prelude::*;
use serde_json::Value;

use super::{
    index::{Directory, Index, Target},
    page::Names,
};
use crate::{Route, confirm::Confirm, instances::failure, workspace::Session};

pub(super) const SAVE: &str = "part.recipe.save";
pub(super) const REPLACE: &str = "part.replace";

/// Lists of a plan in the words of this review, each in one sentence.
pub(crate) fn lists(changes: &Value, keys: &[(&str, &str)]) -> String {
    let mut sentences = Vec::new();
    for &(key, label) in keys {
        let items = changes[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>();
        if !items.is_empty() {
            sentences.push(format!("{label} {}.", items.join(", ")));
        }
    }
    sentences.join(" ")
}

/// What else a plan says. Atoll wrote these sentences.
pub(crate) fn notices(changes: &Value) -> String {
    let notices = changes["notices"].as_array().into_iter().flatten();
    notices
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(" ")
}

/// What an operation of a part does, from the host's own list. The part has
/// no word in it. The window shows only a few lines, so payments share the
/// first one and everything else shares the second.
pub(crate) fn effects(changes: &Value) -> Vec<String> {
    let (mut money, mut rest) = (Vec::new(), Vec::new());
    for effect in changes["effects"].as_array().into_iter().flatten() {
        let name = |key: &str| effect[key].as_str().unwrap_or_default();
        let part = name("part");
        let holder = |key: &str| match name(key) {
            "player" => "the player",
            _ => "an account of this part",
        };
        match name("effect") {
            "atoll.pay" => {
                let grants = effect["reward"]["grants"].as_array().into_iter().flatten();
                money.extend(grants.map(|grant| match grant["currency"].as_str() {
                    Some(currency) => {
                        let amount = &grant["amount"];
                        format!("The part {part} pays {amount} {currency} to the player")
                    }
                    None => format!("The part {part} gives the player something else"),
                }));
            }
            "atoll.transfer" => money.push(format!(
                "The part {part} moves {} {} from {} to {}",
                effect["amount"],
                name("currency"),
                holder("from"),
                holder("to")
            )),
            "atoll.reverse" => money.push(format!("The part {part} takes back a payment")),
            "atoll.change" if effect["removed"] == true => {
                rest.push(format!("Deletes a record of {}", name("state")));
            }
            "atoll.change" => rest.push(format!("Changes a record of {}", name("state"))),
            "atoll.wake" => rest.push(format!("Sets or cancels an alarm of {part}")),
            "atoll.publish" => rest.push(format!("Publishes {}", name("event"))),
            "atoll.notify" => rest.push(format!("Sends the message {}", name("message"))),
            other => rest.push(format!("Uses {other}")),
        }
    }
    let lines = [money, rest].into_iter().filter(|lines| !lines.is_empty());
    lines.map(counted).collect()
}

/// A sentence for each different line. A round for many players says once
/// what it does for all of them.
fn counted(lines: Vec<String>) -> String {
    let mut found = Vec::<(String, usize)>::new();
    for line in lines {
        match found.iter_mut().find(|(known, _)| *known == line) {
            Some((_, times)) => *times += 1,
            None => found.push((line, 1)),
        }
    }
    let sentences = found.into_iter().map(|(line, times)| match times {
        1 => format!("{line}."),
        _ => format!("{line}, {times} times."),
    });
    sentences.collect::<Vec<_>>().join(" ")
}

/// Keep credential entry in the dedicated settings surface. All other
/// writes must support the standard plan and explicit apply flow.
pub(super) fn available(op: &OperationDescriptor) -> bool {
    crate::console::available(op)
        && op.name != "secret.set"
        && (op.risk == Risk::Read || op.supports_plan)
}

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
        state.error.is_none() && self.granted(index, route, &session.catalog.peek())
    }

    fn granted(&self, index: &Index, route: &Route, catalog: &[OperationDescriptor]) -> bool {
        if index.generation != self.generation {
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
            && catalog
                .iter()
                .any(|op| op.name == self.operation && available(op))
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
    // Observe revocation without resubmitting the plan on each heartbeat.
    let active = directory.data.read();
    let catalog = session.catalog.read();
    let asks = active
        .value
        .as_ref()
        .and_then(|index| index.find(&route)?.asks());
    let allowed = active.error.is_none()
        && active
            .value
            .as_ref()
            .is_some_and(|index| change.granted(index, &route, &catalog));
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
            return rsx! { Modal { id:"part-answer", title:op.summary.clone(), on_dismiss:close,
                if let Some(asks) = asks { p { "{asks}" } }
                pre { "{text}" }
            } };
        }
        other => {
            return rsx! {
                Modal { id:"part-request", title:op.summary.clone(), on_dismiss:close,
                    if let Some(asks) = asks { p { "{asks}" } }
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
    // The part can write the summary of its own operation, but not this.
    let mut sentences = Vec::from_iter(asks);
    sentences.push(op.summary.clone());
    if !plan.impact.resources.is_empty() {
        let names = try_consume_context::<Names>();
        let known = |id: &String| names.and_then(|names| names.get(id));
        let resources = plan.impact.resources.iter();
        let shown: Vec<_> = resources
            .map(|id| known(id).unwrap_or_else(|| id.clone()))
            .collect();
        sentences.push(format!("Affected scope · {}", shown.join(", ")));
    }
    sentences.extend(effects(&plan.impact.changes));
    if change.operation == REPLACE {
        let recipe = change.input["recipe"].as_str().unwrap_or_default();
        let step = change.input["step"].as_str().unwrap_or_default();
        let target = change.input["with"].as_str().unwrap_or("the original step");
        sentences.push(format!("In {recipe}, use {target} for {step}."));
    }
    if change.operation == SAVE {
        // The review leaves out an empty line.
        let changes = &plan.impact.changes;
        sentences.push(lists(
            changes,
            &[
                ("added", "Adds"),
                ("changed", "Changes"),
                ("removed", "Removes"),
            ],
        ));
        sentences.push(lists(changes, &[("affected", "This affects")]));
        sentences.push(notices(changes));
    }
    sentences.extend(plan.impact.recovery.iter().cloned());
    rsx! {
        Confirm { key:"{plan.plan_id}", plan:plan.clone(), action:format!("Apply {}",op.name), scope,
            sentences, destructive:matches!(op.risk,Risk::Destructive | Risk::Production),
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

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_types::{Impact, PlanId, Timestamp};
    use serde_json::json;

    #[test]
    fn a_review_needs_both_current_grants_and_the_same_generation() {
        let mut index: Index = serde_json::from_value(json!({"generation":9,"items":[
            {"kind":"page","part":"garden.shop","address":"orders","title":"Orders","operations":["garden.order"]},
            {"kind":"page","part":"garden.shop","address":"stock","title":"Stock","operations":["garden.count"]}
        ]}))
        .unwrap();
        let route = "/parts/orders".parse::<Route>().unwrap();
        let asks = index.find(&route).unwrap().asks();
        assert_eq!(
            asks.as_deref(),
            Some("A page of the part garden.shop asks for this.")
        );
        let change = Request {
            generation: 9,
            operation: "garden.order".into(),
            input: json!({}),
        };
        let mut ops = [OperationDescriptor {
            name: "garden.order".into(),
            version: 1,
            summary: "Order".into(),
            description: String::new(),
            capability: "garden.order".into(),
            risk: Risk::Production,
            idempotent: true,
            supports_plan: true,
            input_schema: json!({}),
            output_schema: json!({}),
        }];
        assert!(change.granted(&index, &route, &ops));
        assert!(!change.granted(&index, &"/parts/stock".parse().unwrap(), &ops));
        assert!(!change.granted(&index, &route, &[]));
        ops[0].supports_plan = false;
        assert!(!change.granted(&index, &route, &ops));
        ops[0].supports_plan = true;
        index.generation += 1;
        assert!(!change.granted(&index, &route, &ops));
    }

    #[test]
    fn the_host_says_in_sentences_what_an_operation_pays_to_whom() {
        let lines = effects(&json!({"result":"Everything is free","effects":[
            {"effect":"atoll.change","state":"garden.orders","removed":false},
            {"effect":"atoll.change","state":"garden.orders","removed":false},
            {"effect":"atoll.pay","part":"garden.fair","to":"player","slot":"prize",
             "reward":{"grants":[{"kind":"currency","currency":"garden:coins","amount":50}]}},
            {"effect":"atoll.transfer","part":"garden.shop","from":"player","to":"part",
             "currency":"garden:coins","amount":7},
            {"effect":"atoll.reverse","part":"garden.shop"},
            {"effect":"atoll.notify","message":"garden.shop:thanks"}
        ]}));
        assert_eq!(
            lines,
            [
                "The part garden.fair pays 50 garden:coins to the player. \
                 The part garden.shop moves 7 garden:coins from the player to an account of this part. \
                 The part garden.shop takes back a payment.",
                "Changes a record of garden.orders, 2 times. \
                 Sends the message garden.shop:thanks.",
            ]
        );
        assert!(effects(&json!({"added":["page garden.shop"]})).is_empty());
    }

    #[test]
    fn installer_plan_must_name_the_generation_open_in_the_editor() {
        let request = Request {
            generation: 9,
            operation: REPLACE.into(),
            input: json!({"id":"garden.rules","recipe":"garden.play","step":"count","with":"garden.summer"}),
        };
        let mut plan = Plan {
            plan_id: PlanId::generate(),
            digest: "review".into(),
            expires_at: Timestamp::now(),
            impact: Impact::default(),
        };
        assert!(request.check_plan(&plan).is_err());
        plan.impact.changes = json!({"generation":10});
        assert_eq!(
            request.check_plan(&plan).unwrap_err().code,
            ErrorCode::Conflict
        );
        plan.impact.changes = json!({"generation":9});
        request.check_plan(&plan).unwrap();
    }
}
