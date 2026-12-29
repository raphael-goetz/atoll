//! One decision covers saving the unchanged settings and starting those settings.
//! The second plan is bound to the returned version and the reviewed server copies.
use std::collections::BTreeSet;

use atoll_types::{ApiError, ErrorCode, Impact, NetworkId, Plan};
use atoll_ui::{Button, Modal, page::Details};
use dioxus::prelude::*;
use serde_json::Value;

use super::{GroupInfo, Versions, duplicate, failure, published, rollout};
use crate::{
    instances::{Lifetime, Proposal, Review, ReviewPanel, Same, outcome, summary::GroupRow},
    workspace::Session,
};

#[derive(Clone, PartialEq)]
struct Audience {
    players: Option<u64>,
    copies: BTreeSet<Lifetime>,
}

impl Audience {
    fn of(row: &GroupRow) -> Self {
        Self {
            players: row.players(),
            copies: row
                .replicas
                .iter()
                .filter(|r| r.active())
                .map(|r| Lifetime {
                    instance: r.base.id,
                    generation: r.generation,
                })
                .collect(),
        }
    }

    fn explanation(&self, group: &GroupInfo, writable: bool) -> Vec<String> {
        let start = if writable {
            "Atoll saves the world and restarts the server on the same machine with the same settings."
        } else if self.copies.len() > 1 {
            "Atoll replaces one copy at a time. Each new copy starts with the same settings before the old one stops."
        } else {
            "A new server starts with the same settings, then the old one stops."
        };
        let movement = match (self.players, group.kind.as_deref()) {
            (Some(0), _) => "Nobody is on it.".into(),
            _ if writable => "Players may have to reconnect.".into(),
            (Some(1), Some("lobby")) => "The player on it moves over.".into(),
            (Some(n), Some("lobby")) => format!("The {n} players on it move over."),
            (_, Some("arena" | "game")) => {
                "Players finish their round before the old server stops.".into()
            }
            _ => "Atoll moves lobby players first and lets active rounds finish.".into(),
        };
        vec![start.to_owned(), movement]
    }
}

// The initial decision never authorizes other lifetimes, extra cost, changes
// to the world policy, a new approval or a controller warning. The two normal
// cost notes describe existing hosts. The planner never buys a machine.
fn covered(impact: &Impact, proposal: &Proposal, audience: &Audience, writable: bool) -> bool {
    let changes = &impact.changes;
    let update = &changes["rollout"];
    let strategy = if writable { "in_place" } else { "surge" };
    let copies = update["slots"].as_array().and_then(|slots| {
        slots
            .iter()
            .map(|slot| serde_json::from_value::<Lifetime>(slot["old"].clone()).ok())
            .collect::<Option<BTreeSet<_>>>()
    });
    let planned = changes["plans"].as_array().is_some_and(|plans| {
        !plans.is_empty()
            && plans.iter().all(|plan| {
                plan["group_id"] == proposal.input["group_id"]
                    && plan["blocked"].as_array().is_some_and(Vec::is_empty)
                    && (plan["incremental_monthly_cents"].is_null()
                        || plan["incremental_monthly_cents"] == 0)
            })
    });
    impact.warnings.is_empty()
        && impact.approvals.is_empty()
        && blocked(impact).is_none()
        && impact
            .affected_players
            .is_none_or(|n| Some(n) == audience.players)
        && (!writable || audience.players == Some(0))
        && matches!(
            impact.cost.as_deref(),
            None | Some(
                "0 EUR/month incremental on existing fixed-price hosts"
                    | "Unknown monthly cost (missing host price)"
            )
        )
        && changes.get("policy").is_none()
        && changes.get("content").is_none()
        && update["strategy"] == strategy
        && update["settings"] == proposal.input["settings"]
        && update["failure"].is_null()
        && update["recovery"].is_null()
        && update["status"] == "running"
        && update["from"] == proposal.input["expected_revision"]
        && update["to"] == proposal.input["revision"]
        && !audience.copies.is_empty()
        && copies.as_ref() == Some(&audience.copies)
        && planned
}

fn blocked(impact: &Impact) -> Option<String> {
    let changes = &impact.changes;
    std::iter::once(changes)
        .chain(changes["plans"].as_array().into_iter().flatten())
        .find_map(|p| p["blocked"].as_array()?.first())
        .map(|item| {
            item.as_str()
                .unwrap_or("There is no room for the replacement.")
                .to_owned()
        })
}

#[component]
pub(super) fn Restart(
    network: NetworkId,
    original: GroupInfo,
    row: GroupRow,
    versions: Versions,
    changed: bool,
    connected: bool,
    on_cancel: EventHandler<()>,
    on_applied: EventHandler<()>,
) -> Element {
    let reviewed = use_hook(|| Audience::of(&row));
    let mut version = use_signal(|| None::<u64>);
    let mut invalid = use_signal(|| false);
    let writable = versions.current["world"] == "writable";
    let saved = version();
    let title = format!("Restart {}?", original.name);
    if changed || invalid() {
        return rsx! {
            Modal { id:"restart-changed", title, on_dismiss:on_cancel,
                if invalid() {
                    p { role:"alert","Atoll saved the settings but could not verify the new version. No restart was requested." }
                } else {
                    if let Some(number) = saved { p { "Version {number} was saved." } }
                    p { role:"alert","The server changed. Check its current version before restarting." }
                }
            }
        };
    }
    let mut proposal = match saved {
        None => duplicate(network, &original, &versions),
        Some(number) => rollout(network, &original, number, true, writable),
    };
    proposal.title = "Restart".into();
    proposal.scope.target = title;
    let current = Audience::of(&row);
    let sentences = reviewed.explanation(&original, writable);
    let received = move |output: Value| {
        if saved.is_some() {
            on_applied.call(());
        } else if let Some(number) = published(&original, &output) {
            version.set(Some(number));
        } else {
            invalid.set(true);
        }
    };
    rsx! {
        for request in [proposal] {
            Step { key:"{request.operation}", proposal:request.clone(), saved, connected,
                reviewed:reviewed.clone(), current:current.clone(), sentences:sentences.clone(), writable,
                on_cancel, on_result:received.clone()
            }
        }
    }
}

#[component]
fn Step(
    proposal: Proposal,
    saved: Option<u64>,
    connected: bool,
    reviewed: Audience,
    current: Audience,
    sentences: Vec<String>,
    writable: bool,
    on_cancel: EventHandler<()>,
    on_result: EventHandler<Value>,
) -> Element {
    let session = use_context::<Session>();
    let client = session.client;
    let feedback = try_consume_context::<crate::actions::Feedback>();
    let mut state = use_signal(|| Review::Planning);
    let enabled = connected
        && session
            .network
            .is_some_and(|network| proposal.scope.network == network.to_string());
    let applying = proposal.clone();
    let apply = use_callback(move |plan: Plan| {
        let ready = matches!(&*state.peek(), Review::Ready(p) | Review::Failed {plan:Some(p), ..}
            if p.0.plan_id == plan.plan_id && p.0.digest == plan.digest);
        if !enabled || !session.connected() || !ready || blocked(&plan.impact).is_some() {
            return;
        }
        state.set(Review::Applying(Same(plan.clone())));
        let request = applying.clone();
        spawn(async move {
            let response = client()
                .confirm(&plan.digest)
                .apply::<Value>(request.operation, &request.input, plan.plan_id, None)
                .await;
            match response {
                Ok(receipt) => {
                    if let Some(feedback) = feedback
                        && let Some((summary, route)) = outcome(&request, &receipt.output)
                    {
                        feedback.saved(summary, route);
                    }
                    on_result.call(receipt.output);
                }
                Err(error) => {
                    // After a lost reply replay the same plan-derived idempotency
                    // key. A definite refusal instead needs a new plan for this step.
                    let uncertain =
                        matches!(error.code, ErrorCode::Unavailable | ErrorCode::Internal);
                    let message = if uncertain {
                        "Atoll didn’t receive a reply. Try again to check the same request."
                            .to_owned()
                    } else {
                        failure(&error)
                    };
                    state.set(Review::Failed {
                        plan: uncertain.then_some(Same(plan)),
                        message,
                    });
                }
            }
        });
    });
    let target = proposal.clone();
    let same = reviewed == current;
    let planned = use_callback(move |result: Result<Plan, ApiError>| match result {
        Err(error) => state.set(Review::Failed {
            plan: None,
            message: if error.code == ErrorCode::Conflict {
                error.message
            } else {
                failure(&error)
            },
        }),
        Ok(plan) => {
            if let Some(message) = blocked(&plan.impact) {
                state.set(Review::Failed {
                    plan: None,
                    message,
                });
                return;
            }
            let proceed = saved.is_some()
                && same
                && enabled
                && session.connected()
                && covered(&plan.impact, &target, &reviewed, writable);
            state.set(Review::Ready(Same(plan.clone())));
            if proceed {
                apply.call(plan);
            }
        }
    });
    let request = proposal.clone();
    let mut check = use_future(move || {
        let request = request.clone();
        async move {
            planned.call(client().plan(request.operation, &request.input).await);
        }
    });
    let title = proposal.scope.target.clone();
    let note = saved.map(|version| format!("Version {version} was saved."));
    let review = state();
    match review {
        Review::Planning | Review::Applying(_) => rsx! {
            Modal { id:"restart-progress", title, pending:true, on_dismiss:on_cancel,
                if let Some(text)=note { p { "{text}" } }
                p {role:"status", if matches!(review,Review::Planning) { "Checking the restart…" }
                    else if saved.is_some() { "Starting the replacement…" }
                    else { "Saving the settings…" } }
            }
        },
        Review::Failed { message, plan } => rsx! {
            Modal { id:"restart-retry", title, on_dismiss:on_cancel,
                actions:rsx! {
                    Button { label:"Try again",disabled:!enabled,on_press:move |_| {
                        if !enabled || !matches!(&*state.peek(), Review::Failed { .. }) { return; }
                        if let Some(plan) = &plan {
                            apply.call(plan.0.clone());
                        } else {
                            state.set(Review::Planning);
                            check.restart();
                        }
                    } }
                },
                if let Some(text)=note { p { "{text} Atoll could not confirm the restart." } }
                p { role:"alert","{message}" }
                Details { label:"Technical details", error:true, p { "{proposal.operation}" } }
            }
        },
        Review::Ready(_) => {
            let lines = if let Some(text) = note {
                let mut lines = vec![text];
                if !same {
                    lines.push(
                        "The players or running copies changed. Check the restart again.".into(),
                    );
                }
                if writable && current.players != Some(0) {
                    lines.push("Players may have to reconnect.".into());
                }
                lines
            } else {
                sentences
            };
            rsx! {
                ReviewPanel { proposal,review,connected:enabled,sentences:lines,on_confirm:apply,on_dismiss:on_cancel }
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn the_initial_decision_covers_only_the_same_replacement_and_health_checks() {
    use atoll_types::InstanceId;
    use serde_json::json;

    let group = crate::instances::tests::group(atoll_types::GroupId::generate());
    let request = rollout(NetworkId::generate(), &group, 4, true, false);
    let instance = InstanceId::generate();
    let audience = Audience {
        players: Some(3),
        copies: BTreeSet::from([Lifetime {
            instance,
            generation: 1,
        }]),
    };
    assert_eq!(
        audience.explanation(&group, false)[1],
        "The 3 players on it move over."
    );
    let impact = Impact {
        changes: json!({
            "rollout": {"from":group.revision, "to":4, "status":"running", "strategy":"surge",
                "settings":request.input["settings"], "slots":[{"old":{"instance":instance,"generation":1}}]},
            "plans":[{"group_id":group.id,"blocked":[], "incremental_monthly_cents":0}]
        }),
        ..Default::default()
    };
    let accepts = |plan: &Impact| covered(plan, &request, &audience, false);
    assert!(accepts(&impact));
    let mut changed = impact.clone();
    changed.changes["rollout"]["settings"]["batch"] = json!(2);
    assert!(!accepts(&changed));
    let mut changed = impact.clone();
    changed.changes["rollout"]["slots"][0]["old"]["generation"] = json!(2);
    assert!(!accepts(&changed));
    let mut changed = impact.clone();
    changed.warnings.push("A player cannot move.".into());
    assert!(!accepts(&changed));
    let mut changed = impact.clone();
    changed.affected_players = Some(4);
    assert!(!accepts(&changed));
    let mut changed = impact;
    changed.approvals.push("ops.production".into());
    assert!(!accepts(&changed));
}
