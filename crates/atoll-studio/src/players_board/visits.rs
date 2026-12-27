//! Shared profile summary. Reuse the current page before doing a lookup.
use super::{KnownPlayer, Roster, Session, day, visit_page};
use atoll_types::{ApiError, Timestamp, players::PlayerRef};
use atoll_ui::{Button, ButtonVariant, format_number, page::Ago};
use dioxus::prelude::*;

#[derive(Clone, Copy)]
pub(super) struct CachedVisits(pub Signal<Vec<KnownPlayer>>);

pub(super) fn visit_date(at: Timestamp, today: &str) -> Element {
    let text = crate::staff::history::label(&day(at), today);
    let text = match text.as_str() {
        "Today" | "Yesterday" => text.to_ascii_lowercase(),
        _ => text,
    };
    #[cfg(target_arch = "wasm32")]
    let full =
        String::from(js_sys::Date::new(&js_sys::JsString::from(at.to_string()).into()).to_string());
    #[cfg(not(target_arch = "wasm32"))]
    let full = at.to_string();
    rsx! { time { datetime: at.to_string(), title: full.clone(), aria_label: "{text}, {full}", "{text}" } }
}

fn duration(seconds: u64) -> String {
    if seconds < 3600 {
        return crate::support::age(seconds);
    }
    let hours = seconds / 3600;
    let unit = if hours == 1 { "hour" } else { "hours" };
    format!("{} {unit}", format_number(hours))
}

#[component]
pub(crate) fn VisitInfo(reference: PlayerRef, name: String) -> Element {
    let session = use_context::<Session>();
    let roster = use_context::<Roster>();
    let cached = try_consume_context::<CachedVisits>();
    let allowed = crate::staff::use_allowed("player.list");
    let mut visit = use_resource(use_reactive!(|reference, name| async move {
        if !allowed() {
            return Ok::<_, ApiError>(None);
        }
        if let Some(CachedVisits(cache)) = cached
            && let Some(row) = cache.peek().iter().find(|row| row.reference == reference)
        {
            return Ok(Some(row.clone()));
        }
        // Profiles opened from Chat, Inbox or a deep link need no full scan.
        // Match the exact reference, even if the name was recently reassigned.
        let mut cursor = None;
        loop {
            let page = visit_page(&(session.client)(), &name, 100, cursor).await?;
            if let Some(row) = page
                .items
                .into_iter()
                .find(|row| row.reference == reference)
            {
                return Ok(Some(row));
            }
            let Some(next) = page.next_cursor else {
                return Ok(None);
            };
            cursor = Some(next);
        }
    }));
    let today = day(Timestamp::now());
    let live = roster.entry(reference);
    let has_sessions = crate::staff::offers(&session.catalog.read(), "player.sessions");
    let show_last = live.is_none() && !has_sessions;
    rsx! {
        if let Some(entry) = live.filter(|entry| entry.session.is_none()) {
            p { class: "ui-caption", "Joined this server " Ago { at: entry.online_since.to_string() } }
        }
        match &*visit.read() {
            Some(Ok(Some(row))) if row.reference == reference => rsx! {
                if let Some(first) = row.first_seen {
                    p { class: "ui-caption",
                        if show_last {
                            if row.online { "Online. " }
                            else if let Some(last) = row.last_seen {
                                "Last here " {visit_date(last, &today)} ". "
                            }
                        }
                        "First here " {visit_date(first, &today)} ". "
                        "{format_number(row.visits)}"
                        if row.visits == 1 { " visit" } else { " visits" }
                        if row.seconds > 0 { ", {duration(row.seconds)} connected" }
                    }
                } else if !has_sessions {
                    p { class: "ui-caption", "No visits retained" }
                }
            },
            Some(Err(_)) => rsx! {
                Button { label: "Try loading visits again", variant: ButtonVariant::Ghost, on_press: move |_| visit.restart() }
            },
            _ => rsx! {},
        }
    }
}
