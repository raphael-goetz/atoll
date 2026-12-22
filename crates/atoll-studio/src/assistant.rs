//! Tern in Studio: one drawer that runs assistant turns through the
//! registry, shows the plan they produced and applies it only on request.

use atoll_client::Client;
use atoll_types::PlanId;
use atoll_ui::{
    ASSISTANT_NAME, AssistantDraft, AssistantExchange, AssistantPanel, AssistantPlan,
    AssistantReply, AssistantUsage, Drawer, DrawerKind,
};
use dioxus::prelude::*;
use serde_json::{Value, json};

/// Field and value pairs shown for a plan's top-level changes.
pub(crate) fn plan_view(planned: &Value, draft: bool) -> AssistantPlan {
    let plan = &planned["plan"];
    let impact = &plan["impact"];
    let effects = impact["changes"]
        .as_object()
        .map(|changes| {
            changes
                .iter()
                .map(|(field, value)| {
                    let text = match value {
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    };
                    (field.clone(), text)
                })
                .collect()
        })
        .unwrap_or_default();
    let strings = |value: &Value| {
        value
            .as_array()
            .map(|list| {
                list.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    };
    let operation = planned["operation"].as_str().unwrap_or_default().to_owned();
    AssistantPlan {
        step: match (operation.as_str(), draft) {
            ("kraken.draft.create", _) => "Open draft".into(),
            ("kraken.draft.add", _) => "Stage entry".into(),
            _ => "Change".into(),
        },
        operation,
        effects,
        warnings: strings(&impact["warnings"]),
        approvals: strings(&impact["approvals"]),
        expires: plan["expires_at"].as_str().unwrap_or_default().to_owned(),
    }
}

/// The assistant's reply to a completed turn.
pub(crate) fn reply_view(turn: &Value) -> AssistantReply {
    if let Some(answer) = turn["answer"].as_str() {
        return AssistantReply::Answer(answer.to_owned());
    }
    let draft = &turn["draft"];
    if draft.is_object() {
        let strings = |field: &str| {
            draft[field]
                .as_array()
                .map(|list| {
                    list.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default()
        };
        return AssistantReply::Draft(AssistantDraft {
            kind: draft["kind"].as_str().unwrap_or_default().to_owned(),
            key: draft["key"].as_str().unwrap_or_default().to_owned(),
            name: draft["name"].as_str().unwrap_or_default().to_owned(),
            payload: serde_json::to_string_pretty(&draft["payload"]).unwrap_or_default(),
            assumptions: strings("assumptions"),
            questions: strings("questions"),
        });
    }
    AssistantReply::Operation {
        operation: turn["operation"]["operation"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        summary: turn["operation"]["summary"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
    }
}

fn usage_view(status: &Value) -> Option<AssistantUsage> {
    let provider = status["provider"].as_object()?;
    Some(AssistantUsage {
        provider: provider["kind"].as_str().unwrap_or_default().to_owned(),
        model: provider["model"].as_str().unwrap_or_default().to_owned(),
        tokens_used: status["usage"]["tokens_used"].as_u64().unwrap_or_default(),
        token_budget: status["limits"]["token_budget"]
            .as_u64()
            .unwrap_or_default(),
        remaining_cost: status["remaining_cost_micros"]
            .as_u64()
            .map(|micros| format!("{:.2}", micros as f64 / 1_000_000.0))
            .unwrap_or_default(),
        uncertain: status["usage"]["uncertain_micros"]
            .as_u64()
            .unwrap_or_default()
            > 0,
    })
}

/// A role without `assistant.use` is refused with `forbidden`.
fn lacks_assistant(error: &atoll_types::ApiError) -> bool {
    error.code == atoll_types::ErrorCode::Forbidden
}

fn failure(error: &atoll_types::ApiError) -> AssistantReply {
    let rejection = &error.details["rejection"];
    AssistantReply::Failed {
        message: error.message.clone(),
        reason: rejection["reason"].as_str().map(|reason| {
            match rejection["path"].as_str().filter(|p| !p.is_empty()) {
                Some(path) => format!("{path}: {reason}"),
                None => reason.to_owned(),
            }
        }),
    }
}

/// Link a staged item to its typed editor. Other kinds keep the generic editor.
fn item_editor(
    network: Option<atoll_types::NetworkId>,
    environment: &str,
    operation: &str,
    input: &Value,
    draft: Option<&Value>,
    output: &Value,
) -> Option<crate::Route> {
    let entry = output["id"].as_str()?;
    let draft_id = input["draft_id"].as_str()?;
    (operation == "kraken.draft.add" && draft?["kind"] == "item").then(|| crate::Route::Kraken {
        network: network.map(|id| id.to_string()),
        environment: (environment != "dev").then(|| environment.to_owned()),
        screen: Some("entry".into()),
        schema: None,
        version: None,
        entry: Some(entry.to_owned()),
        draft: Some(draft_id.to_owned()),
    })
}

/// The Tern drawer opened from the header button.
#[component]
pub(crate) fn AssistantDrawer(client: Signal<Client>, on_dismiss: EventHandler<()>) -> Element {
    let mut mode = use_signal(|| "draft".to_owned());
    let mut kind = use_signal(|| "item".to_owned());
    let mut environment = use_signal(|| "dev".to_owned());
    let mut prompt = use_signal(String::new);
    let mut exchanges = use_signal(Vec::<AssistantExchange>::new);
    let mut planned = use_signal(|| None::<Value>);
    let mut draft = use_signal(|| None::<Value>);
    let mut pending = use_signal(|| false);
    let mut applying = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut editor = use_signal(|| None::<crate::Route>);
    let network = try_consume_context::<crate::workspace::Session>().and_then(|s| s.network);
    let mut status = use_resource(move || async move {
        client()
            .read::<Value>("assistant.status", &json!({}))
            .await
            .map(|response| response.output)
    });
    let denied = status
        .read()
        .as_ref()
        .is_some_and(|result| result.as_ref().is_err_and(lacks_assistant));
    let usage = status
        .read()
        .as_ref()
        .and_then(|status| status.as_ref().ok().and_then(usage_view));
    let send = move |text: String| {
        if pending() || text.trim().is_empty() {
            return;
        }
        let turn_mode = mode();
        let mut input = json!({"mode": turn_mode, "prompt": text});
        if turn_mode == "draft" {
            input["kind"] = json!(kind());
            input["environment"] = json!(environment());
        }
        exchanges.write().push(AssistantExchange {
            prompt: text,
            mode: turn_mode,
            reply: AssistantReply::Pending,
        });
        prompt.set(String::new());
        pending.set(true);
        error.set(None);
        spawn(async move {
            let result = client().read::<Value>("assistant.turn", &input).await;
            let reply = match result {
                Ok(response) => {
                    let turn = response.output;
                    planned.set(turn["planned"].as_object().map(|_| turn["planned"].clone()));
                    draft.set(turn["draft"].as_object().map(|_| turn["draft"].clone()));
                    reply_view(&turn)
                }
                Err(e) => failure(&e),
            };
            if let Some(last) = exchanges.write().last_mut() {
                last.reply = reply;
            }
            pending.set(false);
            status.restart();
        });
    };
    let apply = move |()| {
        let Some(current) = planned() else { return };
        if applying() {
            return;
        }
        applying.set(true);
        error.set(None);
        spawn(async move {
            let operation = current["operation"].as_str().unwrap_or_default().to_owned();
            let token = current["plan"]["approval_token"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            let plan_id: Result<PlanId, _> =
                serde_json::from_value(current["plan"]["plan_id"].clone());
            let result = match plan_id {
                Ok(plan_id) => {
                    client()
                        .approval_token(&token)
                        .apply::<Value>(&operation, &current["input"], plan_id, None)
                        .await
                }
                Err(_) => {
                    applying.set(false);
                    return;
                }
            };
            match result {
                Ok(response) if operation == "kraken.draft.create" => {
                    let opened = response.output;
                    let stage = json!({
                        "draft": draft(),
                        "draft_id": opened["draft_id"],
                        "expected": opened["edit_version"],
                    });
                    match client().read::<Value>("assistant.stage", &stage).await {
                        Ok(next) => planned.set(Some(next.output)),
                        Err(e) => {
                            planned.set(None);
                            error.set(Some(e.message));
                        }
                    }
                }
                Ok(response) => {
                    editor.set(item_editor(
                        network,
                        &environment(),
                        &operation,
                        &current["input"],
                        draft().as_ref(),
                        &response.output,
                    ));
                    planned.set(None);
                    draft.set(None);
                    exchanges.write().push(AssistantExchange {
                        prompt: format!("Apply {operation}"),
                        mode: "apply".into(),
                        reply: AssistantReply::Answer(
                            "Applied. Content stays in its draft until a reviewer releases it."
                                .into(),
                        ),
                    });
                }
                Err(e) => error.set(Some(e.message)),
            }
            applying.set(false);
        });
    };
    let plan = planned().map(|p| plan_view(&p, draft().is_some()));
    rsx! {
        Drawer { id: "studio-assistant", title: ASSISTANT_NAME, kind: DrawerKind::Assistant, on_dismiss,
            AssistantPanel { id: "tern", usage,
                mode: mode(), on_mode: move |m| mode.set(m),
                kind: kind(), on_kind: move |k| kind.set(k),
                environment: environment(), on_environment: move |e| environment.set(e),
                prompt: prompt(), on_edit: move |text| prompt.set(text), on_send: send,
                exchanges: exchanges(), plan, on_apply: apply,
                on_discard: move |_| { planned.set(None); },
                applying: applying(), pending: pending(), error: error(), denied }
            if let Some(to) = editor() { Link { class: "ui-nav-link", to, "Open the staged item in the item editor" } }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn a_staged_item_links_to_the_item_editor() {
        let draft = json!({"kind":"item","key":"demo:sword"});
        let input = json!({"draft_id":"d1"});
        let route = item_editor(
            None,
            "staging",
            "kraken.draft.add",
            &input,
            Some(&draft),
            &json!({"id":"e1"}),
        )
        .unwrap();
        assert_eq!(
            route.to_string(),
            "/operations/kraken?environment=staging&screen=entry&entry=e1&draft=d1"
        );
        let mob = json!({"kind":"mob"});
        assert!(
            item_editor(
                None,
                "dev",
                "kraken.draft.add",
                &input,
                Some(&mob),
                &json!({"id":"e1"})
            )
            .is_none()
        );
    }

    #[test]
    fn only_a_refusal_means_the_role_lacks_the_assistant() {
        use atoll_types::{ApiError, ErrorCode};
        assert!(lacks_assistant(&ApiError::new(ErrorCode::Forbidden, "no")));
        assert!(!lacks_assistant(&ApiError::new(
            ErrorCode::Unavailable,
            "down"
        )));
    }

    #[test]
    fn plans_and_turns_map_to_the_panel() {
        let planned = json!({"operation":"kraken.draft.create","input":{},
            "plan":{"plan_id":"pln_01J00000000000000000000000","expires_at":"2026-12-21T12:00:00Z",
                "approval_token":"secret-token",
                "impact":{"changes":{"environment":"dev","name":"Blade"},"warnings":["w"],"approvals":[]}}});
        let view = plan_view(&planned, true);
        assert_eq!(view.step, "Open draft");
        assert!(view.effects.contains(&("environment".into(), "dev".into())));
        // The approval token is never rendered.
        assert!(!format!("{view:?}").contains("secret-token"));
        let turn = json!({"draft":{"kind":"mob","key":"demo:wolf","name":"Wolf","payload":{"stats":{}},
            "assumptions":["a"],"questions":["q"]}});
        let AssistantReply::Draft(draft) = reply_view(&turn) else {
            panic!("expected a draft");
        };
        assert_eq!(draft.key, "demo:wolf");
        assert_eq!(draft.questions, ["q"]);
        let status = json!({"provider":{"kind":"local","endpoint":"http://127.0.0.1:1/v1","model":"m"},
            "usage":{"tokens_used":5,"uncertain_micros":0},"limits":{"token_budget":10},
            "remaining_cost_micros":0});
        assert_eq!(usage_view(&status).unwrap().tokens_used, 5);
        assert!(usage_view(&json!({"provider":null})).is_none());
    }
}
