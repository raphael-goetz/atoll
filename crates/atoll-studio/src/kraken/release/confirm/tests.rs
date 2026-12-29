#![cfg(test)]

use super::*;
use atoll_types::{Impact, PlanId};

fn promotion() -> Review {
    let target = Environment {
        name: "production".into(),
        generation: 4,
        active: Some("previous".into()),
        settings_version: 2,
        settings: Settings {
            target: "standard".into(),
            capabilities: vec!["blocks".into()],
            review: Policy {
                required_approvals: 1,
                exclude_author: true,
            },
        },
    };
    Review {
        request: Request {
            network: "coral".into(),
            origin: "staging".into(),
            target,
            action: Action::Promote {
                release: "pinned-release".into(),
                digest: "pinned-digest".into(),
            },
        },
        serial: 2,
        plan: Plan {
            plan_id: PlanId::generate(),
            digest: "confirmation-digest".into(),
            expires_at: "2100-01-01T00:00:00Z".parse().unwrap(),
            impact: Impact {
                changes: json!({"kind":{"promotion":"pinned-release"},"proposal":{
                    "environment":"production","parent":"previous","generation":5,
                    "digest":"pinned-digest","settings_version":2
                },"entries":{"added":3,"updated":4,"removed":1}}),
                approvals: vec!["ops.production".into()],
                ..Impact::default()
            },
        },
    }
}

#[test]
fn promotion_binds_scope_exact_snapshot_head_and_settings() {
    let mut review = promotion();
    assert!(review.request.matches(&review.plan));
    let mut receipt =
        json!({"environment":"production","draft_id":"locked", "candidate":"approved-snapshot"});
    assert!(review.confirms(&receipt));
    receipt["environment"] = json!("staging");
    assert!(!review.confirms(&receipt));
    assert!(review.current(&review.request, 2));
    assert!(!review.current(&review.request, 3));
    let mut active = review.request.clone();
    active.target.name = "dev".into();
    assert!(!review.current(&active, 2));
    let mut changed_source = review.plan.clone();
    changed_source.impact.changes["kind"]["promotion"] = json!("different-release");
    assert!(!review.request.matches(&changed_source));
    let mut active = review.request.clone();
    active.origin = "dev".into();
    assert!(!review.current(&active, 2));
    let mut active = review.request.clone();
    active.network = "other".into();
    assert!(!review.current(&active, 2));
    for field in [
        "environment",
        "generation",
        "settings_version",
        "parent",
        "digest",
    ] {
        let mut plan = review.plan.clone();
        plan.impact.changes["proposal"][field] = json!("changed");
        assert!(!review.request.matches(&plan));
    }
    assert_eq!(
        review.request.action.input(&review.request.target.name),
        json!({"release_id":"pinned-release","environment":"production"})
    );
    review.plan.plan_id = "plan_00000000000000000000000000".parse().unwrap();
    review.plan.expires_at = "1970-01-01T00:05:00Z".parse().unwrap();
    assert!(review.current(&review.request, 2));
    review.plan.expires_at = "1970-01-01T00:00:00Z".parse().unwrap();
    assert!(!review.current(&review.request, 2));
}

fn dialog(request: &Request, plan: &Plan) -> String {
    let mut dom = VirtualDom::new(|| {
        let (request, plan) = use_context::<(Request, Plan)>();
        rsx! {
            PlanDialog { plan: plan.clone(), action: request.action.label(&request.target.name),
                scope: request.scope(&plan), sentences: request.effects(&plan),
                on_confirm: |_| {}, on_cancel: |_| {} }
        }
    })
    .with_root_context((request.clone(), plan.clone()));
    dom.rebuild_in_place();
    dioxus::ssr::render(&dom)
}

#[test]
fn confirmation_displays_scope_policy_and_effect_before_submission() {
    let review = promotion();
    let html = dialog(&review.request, &review.plan);
    assert!(!html.contains(&format!("{} · Staging", review.request.network)));
    for text in [
        "Cancel",
        "Prepare for Live",
        "Version 5",
        "1 independent approval",
        "permission to make live changes",
        "Players keep the current version",
        "3 added",
    ] {
        assert!(html.contains(text), "{text} missing from {html}");
    }
}

#[test]
fn restores_and_guards_preserve_selected_pins_and_threshold() {
    let mut request = promotion().request;
    let mut action = Action::Restore {
        release: "older".into(),
        digest: "old-snapshot".into(),
        entries: None,
    };
    assert_eq!(action.input("dev"), json!({"release_id":"older"}));
    if let Action::Restore { entries, .. } = &mut action {
        *entries = Some(BTreeSet::from(["reef".to_owned()]));
    }
    assert_eq!(
        action.input("dev"),
        json!({"release_id":"older","entries":["reef"]})
    );
    request.action = Action::Schedule {
        candidate: "candidate".into(),
        schedule: Schedule {
            generation: 5,
            groups: vec!["canary".into()],
            reject_at: 2,
            start_at: Some("2035-03-16T00:00:00Z".parse().unwrap()),
        },
    };
    let input = request.action.input(&request.target.name);
    assert_eq!(
        input,
        json!({"environment":"production","candidate":"candidate","plan":{
            "generation":5,"groups":["canary"],"reject_at":2,"start_at":"2035-03-16T00:00:00Z"
        }})
    );
    let mut plan = promotion().plan;
    plan.impact.changes = json!({"environment":"production","generation":4,
        "candidate":"candidate","plan":input["plan"],"baseline":"previous"});
    assert!(request.matches(&plan));
    plan.impact.changes["baseline"] = json!("different");
    assert!(!request.matches(&plan));
}

#[test]
fn guarded_release_binds_the_exact_candidate_and_displays_the_recovery_scope() {
    fn request() -> Request {
        let mut req = promotion().request;
        req.action = Action::Publish {
            draft: "candidate-draft".into(),
            candidate: "candidate-digest".into(),
            gate: Gate {
                generation: 4,
                candidate: Some("candidate-digest".into()),
                baseline: Some("previous".into()),
                restored: None,
                completes_at: None,
                completed: None,
                expired: Vec::new(),
                rejections: 0,
                halted: false,
                plan: Some(Schedule {
                    generation: 5,
                    groups: vec!["early-access".into()],
                    reject_at: 3,
                    start_at: None,
                }),
            },
        };
        req
    }
    let req = request();
    let mut plan = promotion().plan;
    plan.impact.changes = json!({
        "draft_id":"candidate-draft","candidate":"candidate-digest",
        "publish":plan.impact.changes["proposal"]
    });
    assert!(req.matches(&plan));
    let html = dialog(&req, &plan);
    plan.impact.changes["candidate"] = json!("new-digest");
    assert!(!req.matches(&plan));
    for expected in ["Version 5", "early-access", "after 3 rejections"] {
        assert!(html.contains(expected), "{expected} missing from {html}");
    }
}

#[test]
fn change_totals_omit_zeroes_without_losing_removals_or_renames() {
    assert_eq!(
        change_counts(&json!({"added":1,"updated":0,"removed":0})),
        "1 added"
    );
    assert_eq!(
        change_counts(&json!({"added":0,"changed":3,"removed":1})),
        "3 changed, 1 removed"
    );
    assert_eq!(
        change_counts(&json!({"added":0,"updated":0,"removed":0})),
        "No entries changed"
    );
}

#[test]
fn an_expired_guard_is_dropped_only_by_a_labelled_decision() {
    let publish = |expired: &[&str]| Action::Publish {
        draft: "draft".into(),
        candidate: "candidate".into(),
        gate: Gate {
            generation: 4,
            plan: None,
            candidate: None,
            baseline: None,
            rejections: 0,
            halted: false,
            restored: None,
            completes_at: None,
            completed: None,
            expired: expired.iter().map(|id| (*id).to_owned()).collect(),
        },
    };
    let ordinary = publish(&["another"]);
    assert_eq!(
        ordinary.input("dev"),
        json!({"draft_id":"draft","candidate":"candidate"})
    );
    let dropped = publish(&["draft"]);
    assert_eq!(dropped.input("dev")["drop_guard"], true);
    assert_eq!(
        dropped.label("dev"),
        "Publish to Development without a trial"
    );
}

#[test]
fn a_finish_sends_the_effect_of_its_button() {
    let gate: Gate = serde_json::from_value(json!({
        "generation":2, "plan":null, "candidate":null, "baseline":null,
        "rejections":0, "halted":false, "restored":null
    }))
    .unwrap();
    let action = Action::Finish {
        generation: 2,
        label: "Withdraw release",
        effect: "withdraw",
        gate,
    };
    assert_eq!(
        action.input("dev"),
        json!({"environment":"dev","generation":2,"effect":"withdraw"})
    );
    assert!(
        action
            .description()
            .join(" ")
            .contains("withdraws the scheduled version")
    );
}

#[test]
fn a_policy_change_binds_the_reviewed_settings_version() {
    let mut review = promotion();
    let policy = Policy {
        required_approvals: 2,
        exclude_author: true,
    };
    review.request.action = Action::Policy {
        version: 2,
        review: policy.clone(),
    };
    assert_eq!(
        review.request.action.input("production"),
        json!({"environment":"production","expected_version":2,
            "required_approvals":2,"exclude_author":true})
    );
    review.plan.impact.changes = json!({"environment":"production","after":policy});
    assert!(review.request.matches(&review.plan));
    let receipt = json!({"name":"production","settings":{"review":policy}});
    assert!(review.confirms(&receipt));
    review.plan.impact.changes["after"]["required_approvals"] = json!(0);
    assert!(!review.request.matches(&review.plan));
}
