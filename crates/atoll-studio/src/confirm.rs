//! Shared plan review. The page owns the request and its pending/error state.
//! Only the exact plan that was opened may reach the confirmation callback.
use atoll_types::{NetworkId, Plan, Timestamp};
use atoll_ui::{
    Button, ButtonVariant, Glyph, Icon, Modal, ModalKind, Scope,
    page::{Ago, CopyField, Details},
};
use dioxus::prelude::*;
use std::time::Duration;

// Both instants come from the server. The plan ID is generated when the
// expiry is set, even on installations with a custom plan lifetime. The
// server still checks the exact expiry at apply, including time in transit.
pub(crate) fn lifetime(plan: &Plan) -> Duration {
    let issued = plan.plan_id.into_ulid().timestamp_ms();
    let expires = u64::try_from(plan.expires_at.into_jiff().as_millisecond()).unwrap_or_default();
    Duration::from_millis(expires.saturating_sub(issued))
}

#[derive(Clone, Copy)]
pub(crate) struct ReviewClock {
    lifetime: Duration,
    #[cfg(target_arch = "wasm32")]
    received: f64,
    #[cfg(not(target_arch = "wasm32"))]
    received: std::time::Instant,
    display_until: Timestamp,
}

#[cfg(target_arch = "wasm32")]
fn millis() -> f64 {
    web_sys::window()
        .and_then(|window| window.performance())
        .map_or_else(js_sys::Date::now, |performance| performance.now())
}

impl ReviewClock {
    fn start(plan: &Plan) -> Self {
        let lifetime = lifetime(plan);
        Self {
            lifetime,
            #[cfg(target_arch = "wasm32")]
            received: millis(),
            #[cfg(not(target_arch = "wasm32"))]
            received: std::time::Instant::now(),
            // Only the relative time label uses the browser's wall clock.
            display_until: Timestamp::now()
                .checked_add(lifetime)
                .unwrap_or(plan.expires_at),
        }
    }

    pub(crate) fn remaining(self) -> Duration {
        #[cfg(target_arch = "wasm32")]
        let elapsed = Duration::from_millis((millis() - self.received) as u64);
        #[cfg(not(target_arch = "wasm32"))]
        let elapsed = self.received.elapsed();
        self.lifetime.saturating_sub(elapsed)
    }
}

/// Mount once per immutable review. Check remaining time again on click
/// because a hidden browser tab may suspend the timer.
pub(crate) fn use_review_clock(plan: &Plan) -> (ReviewClock, Signal<bool>) {
    let clock = use_hook(|| ReviewClock::start(plan));
    let mut expired = use_signal(|| clock.remaining().is_zero());
    use_future(move || async move {
        loop {
            let left = clock.remaining();
            if left.is_zero() {
                expired.set(true);
                break;
            }
            let millis = left.as_millis().clamp(1, 60_000) as u32;
            crate::live::wait(millis).await;
        }
    });
    (clock, expired)
}

/// Dioxus compares the server's immutable plan identity, not a reconstruction
/// from the editor's current fields.
#[derive(Clone)]
pub struct ReviewedPlan(Plan);

impl From<Plan> for ReviewedPlan {
    fn from(plan: Plan) -> Self {
        Self(plan)
    }
}

impl PartialEq for ReviewedPlan {
    fn eq(&self, other: &Self) -> bool {
        self.0.plan_id == other.0.plan_id && self.0.digest == other.0.digest
    }
}

fn summary(sentences: Vec<String>, action: &str) -> Vec<String> {
    let mut lines: Vec<_> = sentences
        .into_iter()
        .filter(|s| !s.trim().is_empty())
        .take(5)
        .collect();
    if lines.is_empty() {
        lines.push(format!("{action}."));
    }
    lines
}

fn blocked(plan: &Plan) -> bool {
    plan.impact.changes["blocked"]
        .as_array()
        .is_some_and(|items| !items.is_empty())
}

fn unavailable(plan: &Plan, connected: bool, changed: bool, expired: bool) -> Option<&'static str> {
    if changed {
        Some("The target changed. Close this review and check the new action.")
    } else if expired {
        Some("This review expired. Close it and check the action again.")
    } else if !connected {
        Some("Reconnect before confirming.")
    } else if blocked(plan) {
        Some("This change is blocked. Resolve the problem and try again.")
    } else if plan
        .impact
        .approvals
        .iter()
        .any(|approval| !matches!(approval.as_str(), "Human confirmation" | "ops.production"))
    {
        Some("Studio can’t confirm this approval. Ask an administrator to review the change.")
    } else {
        None
    }
}

fn network_line(
    network: Option<NetworkId>,
    directory: &atoll_ui::ReadState<Vec<crate::networks::Network>>,
) -> Option<String> {
    (network.is_some() && crate::networks::multiple(directory))
        .then(|| format!("On {}", crate::networks::label(network, directory)))
}

/// How the calling page describes the people included in the signed count.
#[derive(Clone, Copy, Default, PartialEq)]
pub enum Players {
    /// State the affected count without assuming where the players are.
    #[default]
    Unspecified,
    /// The review already names the individual player it concerns.
    NamedPlayer,
    /// The count describes players currently on the reviewed server.
    Server,
}

fn player_warning(count: Option<u64>, context: Players) -> Option<String> {
    match (count?, context) {
        (0, _) | (1, Players::NamedPlayer) => None,
        (1, Players::Server) => Some("1 player is on this server.".into()),
        (n, Players::Server) => Some(format!("{n} players are on this server.")),
        (1, _) => Some("This affects 1 player.".into()),
        (n, _) => Some(format!("This affects {n} players.")),
    }
}

/// Whether the person sees the plan before it is applied.
#[derive(Clone, Copy, Default, PartialEq)]
pub enum Ask {
    /// Every action that somebody else notices or that cannot be undone.
    #[default]
    Always,
    /// Apply the plan of this operation at once, unless it says something
    /// that the button did not. See [`ORDINARY`].
    IfNeeded(&'static str),
}

/// What the plan of an operation may say without a question, because the
/// button or the dialog before it already says so.
struct Ordinary {
    operation: &'static str,
    /// How the warnings begin. Numbers and names may follow.
    warnings: &'static [&'static str],
    costs: &'static [&'static str],
}

/// The only list of expected plans. An operation, a warning or a cost that is
/// missing here asks, and so do affected players, approvals, migrations and
/// blocked changes of every operation.
///
/// `game.publish` and `game.launch` reach players. They are here for the
/// update of a game, whose own dialog comes first. Never pass them to
/// [`Ask::IfNeeded`].
const ORDINARY: &[Ordinary] = &[
    Ordinary {
        operation: "game.scaffold",
        warnings: &["The game keeps the build its author pushed."],
        costs: &[],
    },
    Ordinary {
        operation: "game.test",
        warnings: &[],
        costs: &["One server process on this host for a few minutes at most."],
    },
    Ordinary {
        operation: "game.deploy",
        warnings: &[
            "This server will use vanilla items and sounds.",
            "Map lighting loads the whole overworld before play.",
            "A sleeping group starts the new build on demand.",
            "The new server starts beside the old one",
        ],
        costs: &[],
    },
    Ordinary {
        operation: "game.rollback",
        warnings: &["The earlier server starts beside the current one"],
        costs: &[],
    },
    Ordinary {
        operation: "game.publish",
        // The dialog names the entries that do not belong to the game.
        warnings: &["Every entry of the draft is published, not only the game's own."],
        costs: &[],
    },
    Ordinary {
        operation: "game.launch",
        warnings: &["The replacement starts beside the serving arena."],
        costs: &[],
    },
];

/// Whether a plan says anything that its button did not.
pub(crate) fn asks(operation: &str, plan: &Plan) -> bool {
    let Some(ordinary) = ORDINARY.iter().find(|o| o.operation == operation) else {
        return true;
    };
    let impact = &plan.impact;
    let known = |text: &str, list: &[&str]| list.iter().any(|start| text.starts_with(start));
    impact.affected_players.is_some_and(|n| n > 0)
        || !impact.approvals.is_empty()
        || impact.migration.is_some()
        || blocked(plan)
        || impact.warnings.iter().any(|w| !known(w, ordinary.warnings))
        || impact.cost.iter().any(|c| !known(c, ordinary.costs))
}

/// A failure of an action that did not ask, in the place of its dialog.
#[component]
pub fn Failed(
    action: String,
    message: String,
    on_retry: EventHandler<()>,
    on_cancel: EventHandler<()>,
) -> Element {
    rsx! {
        Modal { id: "action-failed", title: "That didn’t work", on_dismiss: on_cancel,
            actions: rsx! {
                Button { id: "action-retry", label: "Try again", variant: ButtonVariant::Game, on_press: on_retry }
            },
            p { strong { "{action}" } }
            p { role: "alert", "{message}" }
        }
    }
}

/// Pass one sentence per entry, based on the returned impact. The operation
/// owner must also disable writes for unmet domain-specific prerequisites.
#[component]
pub fn Confirm(
    #[props(into)] plan: ReviewedPlan,
    action: String,
    scope: Scope,
    #[props(default)] players: Players,
    #[props(default)] ask: Ask,
    explained_warning: Option<String>,
    #[props(default)] sentences: Vec<String>,
    #[props(default = true)] connected: bool,
    #[props(default)] disabled: bool,
    #[props(default)] destructive: bool,
    pending: Option<String>,
    error: Option<String>,
    on_confirm: EventHandler<Plan>,
    on_cancel: EventHandler<()>,
) -> Element {
    let original = use_hook(|| {
        (
            plan.clone(),
            scope.clone(),
            action.clone(),
            summary(sentences, &action),
        )
    });
    let session = try_consume_context::<crate::workspace::Session>();
    let network = original.1.network.parse::<NetworkId>().ok();
    let changed = original.0 != plan
        || original.1 != scope
        || original.2 != action
        || session.is_some_and(|s| network.is_some() && network != s.network);
    let (review, scope, action, lines) = original;
    // Keep the immutable identifier for comparison and copying. A friendly
    // name is only a display value and must never select a different target.
    let destination = session.and_then(|s| network_line(network, &s.networks.read()));
    let name = match (network, session) {
        (Some(_), Some(session)) => crate::networks::label(network, &session.networks.read()),
        (Some(_), None) => "Selected network".to_owned(),
        (None, _) => scope.network.clone(),
    };
    let plan = review.0;
    let busy = pending.is_some();
    let (clock, mut expired) = use_review_clock(&plan);
    let unavailable = unavailable(
        &plan,
        connected && session.is_none_or(|s| s.connected()),
        changed,
        expired() || clock.remaining().is_zero(),
    );
    let ready = !disabled && !busy && unavailable.is_none() && error.is_none();
    let failure = unavailable.is_some() || error.is_some();
    let approved = plan.clone();
    // Decide once. A plan without surprises goes straight to the owner, which
    // shows its progress on the button and its failure with `Failed`.
    let quiet = use_hook(|| {
        let quiet = matches!(ask, Ask::IfNeeded(operation) if !asks(operation, &plan)) && ready;
        if quiet {
            let plan = plan.clone();
            spawn(async move { on_confirm.call(plan) });
        }
        quiet
    });
    if quiet {
        return rsx! {};
    }
    let raw = serde_json::to_string_pretty(&plan)
        .unwrap_or_else(|_| "The details couldn’t be displayed.".into());
    let impact = plan.impact;
    let id = format!("plan-review-{}", dioxus::core::current_scope_id().0);
    let button = format!("{id}-confirm");
    let variant = if destructive {
        ButtonVariant::Destructive
    } else {
        ButtonVariant::Game
    };
    rsx! {
        Modal { id, title: crate::words::term("plan"), kind: ModalKind::Confirmation,
            on_dismiss: on_cancel, pending: busy,
            actions: rsx! {
                Button { id: button, label: action, variant, pending, disabled: !ready,
                    on_press: move |_| {
                        if clock.remaining().is_zero() {
                            expired.set(true);
                        } else if ready {
                            on_confirm.call(approved.clone());
                        }
                    } }
            },
            div { class: "ui-stack",
                if let Some(destination) = destination { p { "{destination}" } }
                if !scope.target.is_empty() { strong { "{scope.target}" } }
                if let Some(message) = unavailable { p { role: "alert", "{message}" } }
                if let Some(message) = error { p { role: "alert", "{message}" } }
                if !changed {
                    for line in lines { p { "{line}" } }
                }
                if let Some(warning) = player_warning(impact.affected_players, players) {
                    p { class: "ui-notice", "data-tone": "warning", role: "status",
                        Icon { glyph: Glyph::Warning } "{warning}"
                    }
                }
                for warning in &impact.warnings {
                    if Some(warning) != explained_warning.as_ref() {
                        p { role: "alert", "{warning}" }
                    }
                }
                if impact.approvals.iter().any(|a| a == "ops.production") {
                    p { "Only somebody with permission to make live changes can confirm this." }
                }
                if let Some(cost) = &impact.cost { p { "{cost}" } }
                if let Some(migration) = &impact.migration { p { "{migration}" } }
                Details { label: "Technical details", error: failure,
                    p { "{name} · {scope.environment}" }
                    if network.is_some() { CopyField { label: "Network ID", value: scope.network } }
                    p { "Review expires " Ago { at: clock.display_until.to_string() } }
                    pre { "{raw}" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_types::{Impact, PlanId};

    fn plan() -> Plan {
        Plan {
            plan_id: PlanId::generate(),
            digest: "review".into(),
            expires_at: Timestamp::now()
                .checked_add(Duration::from_secs(60))
                .unwrap(),
            impact: Impact {
                changes: serde_json::json!({"copies":2}),
                affected_players: Some(3),
                ..Impact::default()
            },
        }
    }

    #[test]
    fn the_review_counts_from_receipt_even_if_the_staff_clock_is_ahead() {
        // A server whose clock is far behind the machine running this test.
        let mut plan = plan();
        plan.plan_id = "plan_00000000000000000000000000".parse().unwrap();
        plan.expires_at = "1970-01-01T00:05:00Z".parse().unwrap();
        let mut clock = ReviewClock::start(&plan);
        assert_eq!(lifetime(&plan), Duration::from_secs(300));
        assert!(!clock.remaining().is_zero());
        clock.received -= Duration::from_secs(300);
        assert!(clock.remaining().is_zero());
        plan.expires_at = "1970-01-01T00:00:00Z".parse().unwrap();
        assert!(ReviewClock::start(&plan).remaining().is_zero());
    }

    #[test]
    fn only_a_plan_that_says_nothing_new_skips_the_question() {
        let mut quiet = plan();
        quiet.impact = Impact {
            affected_players: Some(0),
            ..Impact::default()
        };
        for ordinary in ORDINARY {
            assert!(!asks(ordinary.operation, &quiet));
            for text in ordinary.warnings {
                let mut plan = quiet.clone();
                plan.impact.warnings = vec![format!("{text} More.")];
                assert!(!asks(ordinary.operation, &plan), "{text}");
                // It is ordinary for this operation only.
                assert!(asks("game.test", &plan), "{text}");
            }
        }
        // Everything that nobody listed asks.
        assert!(asks("sanction.issue", &quiet));
        let surprises: [fn(&mut Impact); 6] = [
            |i| i.affected_players = Some(1),
            |i| i.approvals = vec!["ops.production".into()],
            |i| i.warnings = vec!["The bots did not finish this game.".into()],
            |i| i.cost = Some("Three servers.".into()),
            |i| i.migration = Some("Rewrites the table.".into()),
            |i| i.changes = serde_json::json!({"blocked":["No memory"]}),
        ];
        for change in surprises {
            for operation in ["game.scaffold", "game.test", "game.deploy", "game.launch"] {
                let mut plan = quiet.clone();
                change(&mut plan.impact);
                assert!(asks(operation, &plan));
            }
        }
    }

    #[tokio::test]
    async fn an_ordinary_plan_is_applied_once_without_a_dialog() {
        #[component]
        fn Host(surprise: bool, calls: Signal<u32>) -> Element {
            let plan = use_hook(|| {
                let mut plan = plan();
                plan.impact = Impact {
                    warnings: surprise
                        .then(|| "Something else.".to_owned())
                        .into_iter()
                        .collect(),
                    ..Impact::default()
                };
                plan
            });
            rsx! {
                p { "{calls}" }
                Confirm { plan, ask: Ask::IfNeeded("game.test"), action: "Test with bots",
                    scope: Scope { network: "Island".into(), environment: "Dev".into(), target: "Hill".into() },
                    on_confirm: move |_| calls += 1, on_cancel: |_| {} }
            }
        }
        let page = |surprise: bool| {
            let mut dom = VirtualDom::new_with_props(
                |surprise: bool| {
                    let calls = use_signal(|| 0);
                    rsx! { Host { surprise, calls } }
                },
                surprise,
            );
            dom.rebuild_in_place();
            dom
        };
        let mut quiet = page(false);
        assert!(!dioxus::ssr::render(&quiet).contains("What will happen"));
        tokio::time::timeout(Duration::from_secs(8), async {
            while !dioxus::ssr::render(&quiet).contains(">1<") {
                quiet.wait_for_work().await;
                quiet.render_immediate(&mut dioxus::dioxus_core::NoOpMutations);
            }
        })
        .await
        .unwrap();
        assert!(!dioxus::ssr::render(&quiet).contains("What will happen"));
        let asked = dioxus::ssr::render(&page(true));
        assert!(asked.contains("What will happen") && asked.contains("Something else."));
        assert!(asked.contains(">0<"));
    }

    #[test]
    fn a_named_player_needs_no_count_but_other_players_still_do() {
        assert!(player_warning(None, Players::Server).is_none());
        assert!(player_warning(Some(0), Players::Server).is_none());
        assert!(player_warning(Some(1), Players::NamedPlayer).is_none());
        assert_eq!(
            player_warning(Some(2), Players::NamedPlayer).as_deref(),
            Some("This affects 2 players.")
        );
        assert_eq!(
            player_warning(Some(1), Players::Server).as_deref(),
            Some("1 player is on this server.")
        );
        assert_eq!(
            player_warning(Some(7), Players::Server).as_deref(),
            Some("7 players are on this server.")
        );
    }

    #[test]
    fn keeps_target_and_warning_visible_and_full_plan_in_details() {
        let mut dom = VirtualDom::new(|| {
            use_context_provider(|| atoll_ui::page::TechnicalDetails(Signal::new(true)));
            rsx! {
                Confirm { plan: plan(), action: "Restart Harbor", players: Players::Server,
                    scope: Scope { network: "Island".into(), environment: "Live".into(), target: "Harbor".into() },
                    sentences: (1..=6).map(|i| format!("Consequence {i}.")).collect::<Vec<_>>(),
                    on_confirm: |_| {}, on_cancel: |_| {} }
            }
        });
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        let (visible, technical) = html.split_once("<details").unwrap();
        for word in ["What will happen", "Harbor", "3 players", "Consequence 5"] {
            assert!(visible.contains(word), "{word}");
        }
        assert!(visible.contains("3 players are on this server."));
        assert!(!visible.contains("Players are affected"));
        assert!(!visible.contains("copies") && !visible.contains("Consequence 6"));
        assert!(!visible.contains("Island") && !visible.contains("Live"));
        assert!(technical.contains("Island · Live") && technical.contains("copies"));
        assert!(technical.contains("plan_id") && technical.contains("expires_at"));
        assert!(html.contains("Restart Harbor"));
    }

    #[test]
    fn only_a_choice_of_networks_needs_a_destination_line() {
        use crate::networks::Network;
        use atoll_ui::ReadState;
        let selected = Network {
            id: NetworkId::generate(),
            name: "Harbor".into(),
        };
        let other = Network {
            id: NetworkId::generate(),
            name: "Island".into(),
        };
        let id = Some(selected.id);
        assert!(network_line(id, &ReadState::Ready(vec![selected.clone()])).is_none());
        let directory = ReadState::Ready(vec![other, selected]);
        assert_eq!(network_line(id, &directory).as_deref(), Some("On Harbor"));
        assert!(network_line(None, &directory).is_none());
    }

    #[test]
    fn network_identifiers_stay_copyable_inside_technical_details() {
        let network = NetworkId::generate();
        let mut dom = VirtualDom::new_with_props(
            |id: NetworkId| {
                use_context_provider(|| atoll_ui::page::TechnicalDetails(Signal::new(true)));
                rsx! {
                    Confirm { plan: plan(), action: "Start Harbor", scope: Scope {
                        network: id.to_string(), environment: "Live".into(), target: "Harbor".into()
                    }, on_confirm: |_| {}, on_cancel: |_| {} }
                }
            },
            network,
        );
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        let (visible, technical) = html.split_once("<details").unwrap();
        assert!(!visible.contains("Live") && visible.contains("Harbor"));
        assert!(technical.contains("Live"));
        assert!(!visible.contains("Technical details"));
        assert!(!visible.contains(" · Harbor"));
        assert!(!visible.contains(&network.to_string()));
        assert!(technical.contains("Copy Network ID") && technical.contains(&network.to_string()));
    }

    #[test]
    fn a_review_requires_a_current_matching_plan_and_known_approval() {
        let mut plan = plan();
        assert!(unavailable(&plan, true, false, false).is_none());
        assert!(unavailable(&plan, true, false, true).is_some());
        assert!(unavailable(&plan, true, true, false).is_some());
        assert!(unavailable(&plan, false, false, false).is_some());
        plan.impact.approvals = vec!["Human confirmation".into(), "ops.production".into()];
        assert!(unavailable(&plan, true, false, false).is_none());
        plan.impact.approvals.push("unknown".into());
        assert!(unavailable(&plan, true, false, false).is_some());
    }

    #[test]
    fn blocked_projections_cannot_be_confirmed() {
        let mut dom = VirtualDom::new(|| {
            let mut plan = plan();
            plan.impact.changes = serde_json::json!({"blocked":["Insufficient capacity"]});
            assert!(blocked(&plan));
            rsx! {
                Confirm { plan, action: "Start Harbor", scope: Scope {
                    network: "Island".into(), environment: "Live".into(), target: "Harbor".into()
                }, on_confirm: |_| {}, on_cancel: |_| {} }
            }
        });
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        assert!(html.contains("change is blocked") && html.contains("disabled"));
    }
}
