//! A server that does not start: why in plain words, and the two next steps.
use atoll_types::{ErrorCode, Impact, NetworkId, Plan};
use atoll_ui::{Alert, AlertTone, Button, ButtonVariant, Scope};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{Proposal, Replica, failure, summary::GroupRow};
use crate::{Route, control::Phase, workspace::Session};

const START: &str = "group.reconcile";

/// The codes come from the machine. A sentence is already written for
/// people, and an unknown code stays in the technical details.
pub(super) fn reason(code: &str) -> Option<String> {
    let text = match code {
        "port_busy" => "Another program already uses its port.",
        "artifact_unavailable" => "Some of its files could not be fetched.",
        "artifact_corrupt" => "Some of its files are damaged.",
        "staging_failed" | "content_staging_failed" | "log_setup_failed" | "link_setup_failed" => {
            "Its files could not be put in place. The disk may be full."
        }
        "invalid_configuration" | "invalid_manifest" => "Its settings are not valid.",
        "protocol_mismatch" | "incompatible_runtime" | "distro_mismatch" => {
            "Its version does not fit the Atoll on this machine."
        }
        "content_rejected" | "content_forbidden" | "content_unavailable" => {
            "Its content could not be loaded."
        }
        "secret_unavailable"
        | "secret_access_denied"
        | "secret_rotated"
        | "secret_handoff_failed" => "A password or key it needs could not be read.",
        "spawn_failed" => "The machine could not run its program.",
        "startup_timeout" => "It took too long to start.",
        "startup_failed" => "It gave up while starting.",
        "health_timeout" => "It stopped answering.",
        "engine_failed" | "process_exit" => "Its program ended unexpectedly.",
        "save_failed" => "It could not save its world.",
        "limits_failed" | "isolation_failed" => {
            "The machine could not limit what it may use, so it was not started."
        }
        "registration_failed" | "monitor_lost" | "monitor_error" => "The machine lost track of it.",
        sentence if sentence.contains(' ') => sentence,
        _ => return None,
    };
    Some(text.to_owned())
}

/// The failed copy of the current version with the latest news.
fn culprit(row: &GroupRow) -> Option<&Replica> {
    row.replicas
        .iter()
        .filter(|r| r.base.phase == Phase::Failed && r.revision == row.group.revision)
        .max_by_key(|r| r.transitions.last().map(|step| step.at))
}

fn explanation(row: &GroupRow) -> (&'static str, String) {
    let copy = culprit(row);
    let last = copy.and_then(|copy| copy.transitions.last());
    let served = copy.zip(last).is_some_and(|(copy, last)| {
        copy.transitions.iter().any(|step| {
            step.generation == last.generation
                && matches!(step.phase, Phase::Ready | Phase::Allocated)
        })
    });
    let title = if served {
        "This server stopped by itself."
    } else {
        "This server did not start."
    };
    let why = last
        .and_then(|step| reason(&step.reason))
        .unwrap_or_else(|| "Its console may say why.".into());
    (title, why)
}

fn refusal(impact: &Impact) -> Option<String> {
    let Some(first) = impact.changes["blocked"].as_array()?.first() else {
        return (impact.changes["actions"] == json!([])).then(|| "No copies need starting.".into());
    };
    Some(
        first
            .as_str()
            .unwrap_or("There is no room for it.")
            .to_owned(),
    )
}

/// Pressing the button already said yes to exactly this: servers of this
/// group start. Anything more goes through the ordinary review.
fn only_starts(impact: &Impact) -> bool {
    impact.approvals.is_empty()
        && impact.affected_players.unwrap_or_default() == 0
        && impact.changes["actions"]
            .as_array()
            .is_some_and(|all| !all.is_empty() && all.iter().all(|step| step["action"] == "start"))
}

#[derive(Clone)]
enum Attempt {
    Idle,
    Busy,
    // Keep the plan after a lost answer. Sending it again cannot start twice.
    Failed(Option<Box<Plan>>, String),
}

#[component]
pub(super) fn DidNotStart(
    network: NetworkId,
    row: GroupRow,
    scope: Scope,
    startable: bool,
    console: bool,
    connected: bool,
    on_review: EventHandler<Proposal>,
    on_started: EventHandler<()>,
) -> Element {
    let session = use_context::<Session>();
    let client = session.client;
    let feedback = try_consume_context::<crate::actions::Feedback>();
    let mut attempt = use_signal(|| Attempt::Idle);
    let group = row.group.id;
    let name = row.group.name.clone();
    let start = use_callback(move |()| {
        let kept = match &*attempt.peek() {
            Attempt::Busy => return,
            Attempt::Failed(plan, _) => plan.clone(),
            Attempt::Idle => None,
        };
        let proposal = Proposal {
            title: format!("Start {name} again"),
            operation: START,
            input: json!({"network_id":network,"group_id":group}),
            scope: scope.clone(),
            destructive: false,
        };
        let name = name.clone();
        attempt.set(Attempt::Busy);
        spawn(async move {
            let input = &proposal.input;
            let plan = match kept {
                Some(plan) => plan,
                None => match client().plan(START, input).await {
                    Ok(plan) => Box::new(plan),
                    Err(error) => {
                        attempt.set(Attempt::Failed(None, failure(&error)));
                        return;
                    }
                },
            };
            if let Some(why) = refusal(&plan.impact) {
                attempt.set(Attempt::Failed(None, why));
                return;
            }
            if !only_starts(&plan.impact) {
                attempt.set(Attempt::Idle);
                on_review.call(proposal);
                return;
            }
            let answer = client()
                .confirm(&plan.digest)
                .apply::<Value>(START, input, plan.plan_id, None)
                .await;
            match answer {
                Ok(_) => {
                    if let Some(feedback) = feedback {
                        feedback.here(format!("{name} is starting again."));
                    }
                    attempt.set(Attempt::Idle);
                    // This button leaves the page with the failure.
                    crate::maps::focus("ui-page-title");
                    on_started.call(());
                }
                Err(error)
                    if matches!(error.code, ErrorCode::Unavailable | ErrorCode::Internal) =>
                {
                    attempt.set(Attempt::Failed(
                        Some(plan),
                        "Atoll did not answer. Try again, it will not start twice.".into(),
                    ));
                }
                Err(error) => attempt.set(Attempt::Failed(None, failure(&error))),
            }
        });
    });
    let (title, why) = explanation(&row);
    let failed = culprit(&row).map(|copy| copy.base.id);
    let state = attempt();
    let busy = matches!(state, Attempt::Busy);
    rsx! {
        Alert { tone:AlertTone::Danger, title, body:why,
            actions:rsx! {
                if startable {
                    Button { id:"server-start-again", label:if busy { "Starting…" } else { "Start it again" },
                        variant:ButtonVariant::Primary, disabled:!connected || busy, on_press:move |_| start.call(()) }
                }
                if console && let Some(copy) = failed {
                    Button { label:"See its console", shell_link:true,
                        href:Route::instance(Some(network),group,copy,Some("console"),None,None).to_string() }
                }
            }
        }
        if let Attempt::Failed(_, message) = state { p { role:"alert", "Not started. {message}" } }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn codes_become_sentences_and_unknown_ones_are_not_shown() {
        assert_eq!(
            reason("startup_timeout").unwrap(),
            "It took too long to start."
        );
        let sentence = "Cannot start template 'lobby' because secret 'key' is missing.";
        assert_eq!(reason(sentence).unwrap(), sentence);
        assert_eq!(reason("future_code"), None);
    }

    #[test]
    fn only_a_plan_that_starts_servers_skips_the_review() {
        let mut impact = Impact {
            changes: json!({"actions":[{"action":"start"}],"blocked":[]}),
            ..Default::default()
        };
        assert!(only_starts(&impact) && refusal(&impact).is_none());
        impact.approvals.push("ops.production".into());
        assert!(!only_starts(&impact));
        impact.approvals.clear();
        impact.changes["actions"] = json!([]);
        assert!(!only_starts(&impact));
        assert_eq!(
            refusal(&impact).as_deref(),
            Some("No copies need starting.")
        );
        impact.changes["actions"] = json!([{"action":"start"},{"action":"drain"}]);
        assert!(!only_starts(&impact));
        impact.changes["blocked"] = json!(["256 MiB of memory left"]);
        assert_eq!(refusal(&impact).unwrap(), "256 MiB of memory left");
        assert!(!only_starts(&Impact::default()));
    }
}
