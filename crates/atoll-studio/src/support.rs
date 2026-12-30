//! Support conversations, moderation reports and their shared waiting counts.
pub(crate) mod accounts;
pub(crate) mod assist;
pub(crate) mod inbox;
pub(crate) mod staff;
pub(crate) mod timeline;

pub(crate) use assist::AssistSettings;
pub(crate) use inbox::new_key;
pub(crate) use staff::StaffDirectory;

use atoll_types::{ApiError, ErrorCode};
use atoll_ui::{Button, ButtonVariant, format_number, page::Details};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::json;

use crate::{
    Route,
    instances::read,
    live::{Kept, RefreshNotice, reads::Delay, use_kept},
    staff::{Desk, Tab, offers},
    workspace::Session,
};

// Both Settings sections must work with just a session and no route props.
const _: [fn() -> Element; 2] = [StaffDirectory, AssistSettings];

pub(crate) const SUMMARY: &str = "moderation.support.summary";

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub(crate) struct Summary {
    open: u64,
    claimed: u64,
    resolved: u64,
    high_priority: u64,
    oldest_unresolved_seconds: u64,
    median_unresolved_seconds: u64,
    median_resolution_seconds: u64,
    no_action: u64,
    sanctioned: u64,
    appeals_pending: u64,
    oldest_appeal_seconds: u64,
    appeals_upheld: u64,
    appeals_reduced: u64,
    appeals_lifted: u64,
    #[serde(default)]
    conversations: Conversations,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
struct Conversations {
    unassigned: u64,
    assigned: u64,
    ended: u64,
    oldest_waiting_seconds: u64,
    median_first_reply_seconds: u64,
    p90_first_reply_seconds: u64,
    median_resolution_seconds: u64,
    p90_resolution_seconds: u64,
}

impl Summary {
    fn unanswered(&self) -> u64 {
        self.open.saturating_add(self.conversations.unassigned)
    }

    // Filing an appeal reopens its case. Never count that case twice.
    fn waiting(&self) -> u32 {
        u32::try_from(self.open.saturating_add(self.claimed)).unwrap_or(u32::MAX)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Workload {
    pub changes: Signal<u64>,
    /// Counts what somebody did in this window. `changes` counts the regular
    /// refreshes and the messages of players too.
    pub own: Memo<u64>,
    quiet: Signal<u64>,
    pub tickets_delay: Delay,
    pub tickets: Resource<Result<Vec<inbox::Ticket>, ApiError>>,
    summary: Signal<Kept<Summary>>,
    retry_summary: Callback<()>,
}

impl Workload {
    /// Read the open work again. What is closed stays as it was read.
    pub(crate) fn refresh(mut self) {
        self.quiet += 1;
        self.changes += 1;
    }

    pub(crate) fn summary_notice(self) -> Element {
        rsx! {
            if let Some(at) = self.summary.read().stale_since() {
                RefreshNotice { last_success: at, on_retry: self.retry_summary }
            }
        }
    }

    pub(crate) fn counts(self) -> (u32, u32) {
        let support = self
            .tickets
            .read()
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .map_or(0, |list| {
                list.iter().filter(|t| t.waiting_since.is_some()).count() as u32
            });
        let reports = self
            .summary
            .read()
            .value
            .as_ref()
            .map_or(0, Summary::waiting);
        (support, reports)
    }
}

#[derive(Clone, Copy)]
struct SharedSummary {
    changes: Signal<u64>,
    summary: Signal<Kept<Summary>>,
    retry_summary: Callback<()>,
}

/// One subscription to the summary serves both the sidebar and the Inbox.
/// The first heartbeat completes the sign-in read. The badge already
/// loaded on mount, so only subsequent heartbeats need another read.
pub(crate) fn use_waiting(session: Session, heartbeat: Signal<crate::live::Heartbeat>) -> u64 {
    let changes = use_signal(|| 0u64);
    let tick = use_memo(move || heartbeat.read().count.saturating_sub(1));
    let allowed =
        use_memo(move || session.network.is_some() && offers(&session.catalog.read(), SUMMARY));
    let (summary, retry_summary) = use_kept(move || async move {
        changes();
        tick();
        if !allowed() {
            return Ok(Summary::default());
        }
        crate::live::wait_until_visible().await;
        read(&(session.client)(), SUMMARY, &json!({})).await
    });
    use_context_provider(|| SharedSummary {
        changes,
        summary,
        retry_summary,
    });
    if allowed() {
        summary.read().value.as_ref().map_or(0, Summary::unanswered)
    } else {
        0
    }
}

/// Changes after each reply, decision or new message Studio knows about.
pub(crate) fn use_inbox_version() -> Memo<(u64, Option<Summary>)> {
    let shared = use_context::<SharedSummary>();
    use_memo(move || ((shared.changes)(), shared.summary.read().value.clone()))
}

pub(crate) async fn prefetch(session: Session) {
    if offers(&session.catalog.peek(), inbox::LIST) {
        inbox::ticket_read(session, "open")
            .warm(async move { inbox::tickets(&(session.client)(), "open").await })
            .await;
    }
}

pub(crate) fn use_workload() -> Workload {
    accounts::share();
    let session = use_context::<Session>();
    let client = session.client;
    let SharedSummary {
        changes,
        summary,
        retry_summary,
    } = use_context();
    let start = use_hook(|| *changes.peek());
    let quiet = use_signal(move || start);
    let own = use_memo(move || changes().saturating_sub(quiet()));
    let allowed = use_memo(move || offers(&session.catalog.read(), inbox::LIST));
    let (tickets, tickets_delay) = crate::live::reads::use_display(
        move || inbox::ticket_read(session, "open"),
        move || {
            changes();
            let allowed = allowed();
            async move {
                if !allowed {
                    return Ok(vec![]);
                }
                crate::live::wait_until_visible().await;
                inbox::tickets(&client(), "open").await
            }
        },
    );
    let workload = use_context_provider(|| Workload {
        changes,
        own,
        quiet,
        tickets,
        tickets_delay,
        summary,
        retry_summary,
    });
    // Live Inbox events and staff actions still update immediately. Poll
    // the open desk independently for changes with no event subscription.
    use_future(move || async move {
        loop {
            crate::live::wait(60_000).await;
            crate::live::wait_until_visible().await;
            workload.refresh();
        }
    });
    workload
}

// The router owns the tab. Only opaque, URL-safe selections live here.
pub(crate) fn parameter(address: &str, name: &str) -> Option<String> {
    address
        .split('#')
        .next()?
        .split_once('?')?
        .1
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(key, value)| *key == name && !value.is_empty())
        .map(|(_, value)| value.to_owned())
}

pub(crate) fn title(_: &Route) -> &'static str {
    "Players"
}

pub(crate) fn available(catalog: &[atoll_types::OperationDescriptor]) -> bool {
    offers(catalog, inbox::LIST) || offers(catalog, timeline::LIST)
}

pub(crate) fn navigation(
    network: Option<atoll_types::NetworkId>,
    catalog: &[atoll_types::OperationDescriptor],
    links: &mut Vec<atoll_ui::Destination>,
) {
    if let Some(network) = network
        && available(catalog)
    {
        links.push(atoll_ui::Destination {
            name: "Inbox".into(),
            href: Tab::Inbox.href(network),
            icon: atoll_ui::Glyph::Shield,
            count: None,
        });
    }
}

/// Both inbox addresses keep the selection in the URL. Older Discord links
/// point to /support?case= and can name either a report or a conversation.
#[component]
pub(crate) fn Support(network: Option<String>, case: Option<String>) -> Element {
    let address = router().full_route_string();
    let initial = parameter(&address, "ticket")
        .or(case)
        .or_else(|| parameter(&address, "case"));
    if initial.as_deref().is_some_and(|id| id.starts_with("pref_")) {
        return rsx! { crate::players_board::PlayerStats { network } };
    }
    rsx! { Desk { tab: Tab::Inbox, inbox::Inbox { initial } } }
}

#[component]
fn InboxFigures() -> Element {
    let workload = use_context::<Workload>();
    let roster = use_context::<crate::staff::Roster>();
    let session = use_context::<Session>();
    let summary = workload.summary.read();
    if roster.selected().is_some()
        || !offers(&session.catalog.read(), SUMMARY)
        || summary.error.as_ref().is_some_and(|error| {
            matches!(error.code, ErrorCode::Unauthorized | ErrorCode::Forbidden)
        })
        || (summary
            .value
            .as_ref()
            .is_none_or(|s| *s == Summary::default())
            && summary.error.is_none())
    {
        return rsx! {};
    }
    rsx! { Details { label: "Technical details", Figures {} } }
}

#[component]
fn Figures() -> Element {
    let workload = use_context::<Workload>();
    let session = use_context::<Session>();
    let current = workload.summary.read();
    match (&current.value, &current.error) {
        (Some(s), _) => rsx! {
            if offers(&session.catalog.read(), inbox::LIST) { {figures(s, false)} }
            if offers(&session.catalog.read(), timeline::LIST) { {figures(s, true)} }
        },
        (None, Some(error)) if error.code != ErrorCode::Forbidden => rsx! {
            Button { label: "Try loading figures again", variant: ButtonVariant::Ghost,
                on_press: workload.retry_summary }
        },
        _ => rsx! {},
    }
}

fn figures(s: &Summary, reports: bool) -> Element {
    let mut rows = Vec::new();
    if reports {
        let unresolved = s.open.saturating_add(s.claimed);
        let decided = s.appeals_upheld + s.appeals_reduced + s.appeals_lifted;
        if unresolved > 0 || s.resolved > 0 {
            rows.push((
                "Open reports",
                format!(
                    "{} ({} open, {} taken)",
                    format_number(unresolved),
                    format_number(s.open),
                    format_number(s.claimed)
                ),
            ));
            rows.push(("High priority", format_number(s.high_priority)));
            if unresolved > 0 {
                rows.push(("Oldest unresolved", age(s.oldest_unresolved_seconds)));
                rows.push(("Median age", age(s.median_unresolved_seconds)));
            }
            if s.resolved > 0 {
                rows.push(("Closed", format_number(s.resolved)));
                rows.push(("Median time to close", age(s.median_resolution_seconds)));
                rows.push(("Closed without a consequence", format_number(s.no_action)));
                rows.push((
                    "Closed with a kick, mute, ban or warning",
                    format_number(s.sanctioned),
                ));
            }
        }
        if s.appeals_pending > 0 {
            rows.push(("Pending appeals", format_number(s.appeals_pending)));
            rows.push(("Oldest appeal", age(s.oldest_appeal_seconds)));
        }
        if decided > 0 {
            rows.push(("Appeals decided", format_number(decided)));
            rows.push(("Nothing changed", format_number(s.appeals_upheld)));
            rows.push(("Shortened", format_number(s.appeals_reduced)));
            rows.push(("Taken back", format_number(s.appeals_lifted)));
        }
    } else {
        let c = &s.conversations;
        if c.assigned + c.unassigned + c.ended > 0 {
            rows.push((
                "Open conversations",
                format!(
                    "{} assigned · {} without an owner",
                    c.assigned, c.unassigned
                ),
            ));
            rows.push(("Resolved or closed", format_number(c.ended)));
        }
        for (label, seconds) in [
            ("Longest wait", c.oldest_waiting_seconds),
            ("Median first reply", c.median_first_reply_seconds),
            (
                "90% received a first reply within",
                c.p90_first_reply_seconds,
            ),
            ("Median time to resolve", c.median_resolution_seconds),
            ("90% resolved within", c.p90_resolution_seconds),
        ] {
            if seconds > 0 {
                rows.push((label, age(seconds)));
            }
        }
    }
    if rows.is_empty() {
        return rsx! {};
    }
    let heading = if reports {
        "Reports and appeals"
    } else {
        "Conversations"
    };
    rsx! {
        section {
            h3 { "{heading}" }
            dl { class: "players-figures",
                for (title, value) in rows { div { dt { "{title}" } dd { "{value}" } } }
            }
        }
    }
}

pub(crate) fn age(seconds: u64) -> String {
    let (n, unit) = match seconds {
        0..=59 => (seconds, "second"),
        60..=3599 => (seconds / 60, "minute"),
        3600..=86399 => (seconds / 3600, "hour"),
        _ => (seconds / 86400, "day"),
    };
    format!(
        "{} {unit}{}",
        format_number(n),
        if n == 1 { "" } else { "s" }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inbox_figures_separate_reports_and_omit_empty_measurements() {
        let mut s = Summary::default();
        for reports in [false, true] {
            assert!(!dioxus::ssr::render_element(figures(&s, reports)).contains("<dl"));
        }
        s.open = 3;
        s.claimed = 2;
        s.resolved = 5;
        s.sanctioned = 4;
        s.oldest_unresolved_seconds = 3_600;
        s.appeals_pending = 2;
        s.appeals_lifted = 1;
        s.oldest_appeal_seconds = 86_400;
        s.conversations.assigned = 1;
        s.conversations.unassigned = 2;
        assert_eq!(s.unanswered(), 5);
        s.conversations.median_first_reply_seconds = 300;
        assert_eq!(s.waiting(), 5);
        let reports = dioxus::ssr::render_element(figures(&s, true));
        for part in [
            "Open reports",
            "5 (3 open, 2 taken)",
            "Oldest unresolved",
            "1 hour",
            "Closed with a kick, mute, ban or warning",
            "1 day",
            "Taken back",
        ] {
            assert!(reports.contains(part), "{reports}");
        }
        assert!(!reports.contains("Open conversations"));
        let inbox = dioxus::ssr::render_element(figures(&s, false));
        assert!(inbox.contains("5 minutes") && inbox.contains("1 assigned"));
        assert!(!inbox.contains("Longest wait") && !inbox.contains("Open reports"));
    }
}
