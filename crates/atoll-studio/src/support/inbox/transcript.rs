//! A private thread has only two kinds of authors. The player's name opens
//! the same panel as the inbox list. Staff senders and deliveries are text.
use std::collections::BTreeMap;

use atoll_types::{Timestamp, players::PlayerRef};
use atoll_ui::{Avatar, AvatarSize, Button, ButtonVariant, ControlSize, Glyph};
use dioxus::prelude::*;

use super::{Account, Author, Line, PlayerName, Reached, accounts, focus, time};
use crate::staff::history::{day, label};

const LOG: &str = "support-log";

#[cfg(target_arch = "wasm32")]
fn element(id: &str) -> Option<web_sys::Element> {
    web_sys::window()?.document()?.get_element_by_id(id)
}

fn latest() {
    #[cfg(target_arch = "wasm32")]
    if let Some(view) = element(LOG) {
        view.set_scroll_top(view.scroll_height());
    }
}

#[cfg(target_arch = "wasm32")]
fn offset(view: &web_sys::Element, seq: u64) -> Option<f64> {
    let row = element(&format!("{LOG}-msg-{seq}"))?;
    Some(
        row.get_bounding_client_rect().top() - view.get_bounding_client_rect().top()
            + f64::from(view.scroll_top()),
    )
}

// Keep the first visible message in place across an older page, even if a
// new message arrives in the same update. Only follow while at the bottom.
fn use_position(first: Option<u64>, last: Option<u64>, paused: Signal<bool>) {
    #[cfg(target_arch = "wasm32")]
    let mut anchor = use_signal(|| None::<(u64, f64)>);
    use_effect(use_reactive((&first, &last), move |(_first, _)| {
        if !*paused.peek() {
            latest();
        }
        #[cfg(target_arch = "wasm32")]
        if let Some(view) = element(LOG) {
            if *paused.peek()
                && let Some((seq, before)) = *anchor.peek()
                && _first != Some(seq)
                && let Some(after) = offset(&view, seq)
            {
                view.set_scroll_top(
                    view.scroll_top()
                        .saturating_add((after - before).round() as i32),
                );
            }
            anchor.set(_first.and_then(|seq| Some((seq, offset(&view, seq)?))));
        }
    }));
}

fn above_latest(top: f64, height: i32, total: i32) -> bool {
    top + f64::from(height) + 1.0 < f64::from(total)
}

pub(super) fn author(line: &Line, accounts: &[Account], player: &str) -> String {
    match &line.from {
        Author::Player => player.into(),
        Author::Staff(id) => accounts::name(accounts, id),
    }
}

/// Whether an answer of the team reached the player. What the player wrote
/// has obviously arrived.
pub(super) fn delivery(line: &Line) -> Option<&'static str> {
    matches!(line.from, Author::Staff(_)).then_some(match line.delivery {
        Reached::Queued => "Queued",
        Reached::Delivered => "Delivered",
        Reached::Read => "Read",
    })
}

#[component]
pub(super) fn Transcript(
    lines: Signal<BTreeMap<u64, Line>>,
    player: String,
    reference: PlayerRef,
    accounts: Vec<Account>,
    loading: bool,
    on_load_older: Option<EventHandler<()>>,
) -> Element {
    let mut paused = use_signal(|| false);
    let records = lines.read();
    use_position(
        records.keys().next().copied(),
        records.keys().next_back().copied(),
        paused,
    );
    let today = day(Timestamp::now());
    let mut previous = String::new();
    let rows = records.values().map(|line| {
        let current = day(line.at);
        let separator = (current != previous).then(|| label(&current, &today));
        previous = current;
        let sender = author(line, &accounts, &player);
        rsx! {
            div { key: "{line.seq}",
                if let Some(date) = separator {
                    div { class: "ui-thread-day ui-caption", role: "separator", aria_label: "{date}", "{date}" }
                }
                article { id: "{LOG}-msg-{line.seq}", class: "ui-message", aria_label: "Message from {sender}",
                    div { class: "ui-message-avatar", Avatar { name: sender.clone(), decorative: true, size: AvatarSize::Small } }
                    div { class: "ui-stack ui-message-content",
                        header { class: "ui-row",
                            if line.from == Author::Player {
                                PlayerName { reference }
                            } else {
                                strong { "{sender}" }
                                span { class: "ui-caption", "Staff" }
                            }
                            time { class: "ui-message-time", datetime: "{line.at}", "{time(line.at)}" }
                        }
                        p { dir: "auto", "{line.body}" }
                        if let Some(text) = delivery(line) { span { class: "ui-caption", "{text}" } }
                    }
                }
            }
        }
    });
    let resize = move |_| {
        if !*paused.peek() {
            latest();
        }
    };
    rsx! {
        div { class: "ui-thread ui-stack",
            if let Some(load) = on_load_older {
                div { class: "ui-row ui-thread-history",
                    Button { label: "Load older", size: ControlSize::Small, icon: Glyph::ArrowUp, controls: LOG,
                        pending: loading.then(|| "Loading history".to_owned()),
                        on_press: move |_| {
                            paused.set(true);
                            load.call(());
                        } }
                }
            }
            div { id: LOG, class: "ui-thread-log", role: "log", tabindex: "0",
                aria_label: "Conversation with {player}", aria_live: if paused() { "off" } else { "polite" },
                aria_relevant: "additions", aria_atomic: "false", aria_busy: loading,
                onscroll: move |event| {
                    let above = above_latest(event.scroll_top(), event.client_height(), event.scroll_height());
                    if above != *paused.peek() { paused.set(above); }
                },
                onresize: resize,
                div { onresize: resize, {rows} }
            }
            if paused() {
                div { class: "ui-row ui-thread-tools",
                    Button { label: "Jump to latest", icon: Glyph::ArrowDown, controls: LOG,
                        variant: ButtonVariant::Secondary,
                        on_press: move |_| {
                            paused.set(false);
                            focus(LOG);
                            latest();
                        } }
                }
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn following_stops_only_while_reading_earlier_lines() {
        assert!(!above_latest(0.0, 200, 125));
        assert!(!above_latest(249.5, 200, 450));
        assert!(above_latest(125.0, 200, 450));
        assert!(!above_latest(250.0, 200, 450));
    }
}
