use crate::{
    Button, ButtonVariant, Glyph, TextArea, Toolbar, ToolbarAction, ToolbarPriority, focus_id,
};
use dioxus::prelude::*;

/// A short chip label and its plain-text insertion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuickReply {
    /// Short action name.
    pub label: String,
    /// Appended to the draft for review before sending.
    pub text: String,
}

/// A server-confirmed restriction on the current sender.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SenderMute {
    /// Player-facing explanation.
    pub reason: String,
    /// Localized end time including zone, or a phrase such as “staff lift the mute”.
    pub until: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ComposerKey {
    Native,
    Block,
    Send,
}

// Keep the browser's selection, newline, undo and IME behavior intact.
fn composer_key(
    key: &Key,
    modifiers: Modifiers,
    composing: bool,
    repeat: bool,
    can_send: bool,
) -> ComposerKey {
    if *key != Key::Enter || !modifiers.is_empty() || composing {
        ComposerKey::Native
    } else if repeat || !can_send {
        ComposerKey::Block
    } else {
        ComposerKey::Send
    }
}

fn append_reply(draft: &str, text: &str) -> String {
    let line = if draft.is_empty() || draft.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    format!("{draft}{line}{text}")
}

fn fits(text: &str, limit: usize) -> bool {
    text.encode_utf16().count() <= limit
}

/// Controlled draft with native multiline editing and send-on-Enter. Keep the
/// draft and attachments per ticket, and clear them only after acknowledgement.
/// The limit uses the same UTF-16 units as the browser and [`TextArea`].
#[component]
pub fn Composer(
    id: String,
    value: String,
    on_edit: EventHandler<String>,
    on_send: EventHandler<String>,
    #[props(default = 2000)] limit: usize,
    #[props(default)] quick_replies: Vec<QuickReply>,
    attachments: Option<Element>,
    #[props(default)] has_attachments: bool,
    muted: Option<SenderMute>,
    disabled_reason: Option<String>,
    #[props(default)] pending: bool,
    error: Option<String>,
) -> Element {
    let reason = muted
        .map(|mute| format!("Muted until {}. {}", mute.until, mute.reason))
        .or(disabled_reason);
    let disabled = reason.is_some();
    let blocked = disabled || pending;
    let valid = fits(&value, limit);
    let can_send = !blocked && valid && (has_attachments || !value.trim().is_empty());
    let error =
        error.or_else(|| (!valid).then(|| format!("Shorten the message to {limit} characters.")));
    let hint = reason.unwrap_or_else(|| "Enter sends. Shift+Enter adds a line.".into());
    let send = {
        let draft = value.clone();
        move |()| {
            if can_send {
                on_send.call(draft.clone());
            }
        }
    };
    let key_send = send.clone();
    let replies = quick_replies
        .into_iter()
        .enumerate()
        .map(|(index, reply)| {
            let next = append_reply(&value, &reply.text);
            let full = !fits(&next, limit);
            let target = id.clone();
            ToolbarAction::new(reply.label, ToolbarPriority::for_index(index), move || {
                on_edit.call(next.clone());
                focus_id(&target);
            })
            .disabled(blocked || full)
            .described_by(if full {
                format!("{id}-count")
            } else {
                format!("{id}-hint")
            })
        })
        .collect::<Vec<_>>();
    rsx! {
        div { class: "ui-composer ui-stack", role: "group", aria_label: "Reply",
            if !replies.is_empty() {
                Toolbar { label: "Quick replies", actions: replies }
            }
            div {
                onkeydown: move |event| {
                    if !event.default_action_enabled() { return; }
                    match composer_key(&event.key(), event.modifiers(), event.is_composing(),
                        event.is_auto_repeating(), can_send) {
                        ComposerKey::Native => return,
                        ComposerKey::Block => (),
                        ComposerKey::Send => key_send(()),
                    }
                    event.prevent_default();
                    event.stop_propagation();
                },
                TextArea {
                    id: id.clone(), label: "Message", value, rows: 2, max_length: limit,
                    on_edit, disabled, read_only: pending, hint, error,
                    placeholder: "Write a reply…",
                }
            }
            div { class: "ui-row ui-composer-tools",
                if let Some(slot) = attachments {
                    fieldset { class: "ui-row", aria_label: "Attachments", disabled: blocked,
                        inert: blocked, {slot}
                    }
                }
                Button {
                    id: "{id}-send", label: "Send", variant: ButtonVariant::Primary, icon: Glyph::ArrowRight,
                    disabled: !pending && !can_send, pending: pending.then(|| "Sending".to_owned()),
                    described_by: "{id}-hint", on_press: send,
                }
            }
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-composer { gap:var(--space-3); padding:var(--space-4); background:var(--card); border:var(--stroke-hairline) solid var(--card-edge) }
.ui-composer .ui-text-area textarea,.ui-composer .ui-text-area[data-mirror]::after { max-block-size:12rem; overflow-y:auto }
.ui-composer-tools fieldset { margin:0; padding:0; border:0 }
.ui-composer-tools > .ui-btn { margin-inline-start:auto }
.ui-composer:has(textarea:disabled) .ui-field-help { color:var(--warning) }
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_first_plain_enter_sends_an_available_draft() {
        let enter = |mods, ime, repeat, send| composer_key(&Key::Enter, mods, ime, repeat, send);
        let plain = Modifiers::empty();
        assert_eq!(enter(plain, false, false, true), ComposerKey::Send);
        for mods in [
            Modifiers::SHIFT,
            Modifiers::CONTROL,
            Modifiers::ALT,
            Modifiers::META,
        ] {
            assert_eq!(enter(mods, false, false, true), ComposerKey::Native);
        }
        assert_eq!(enter(plain, true, false, true), ComposerKey::Native);
        assert_eq!(enter(plain, false, true, true), ComposerKey::Block);
        assert_eq!(enter(plain, false, false, false), ComposerKey::Block);
        assert_eq!(
            composer_key(&Key::Tab, plain, false, false, true),
            ComposerKey::Native
        );
    }

    #[test]
    fn snippets_keep_the_original_and_obey_the_native_limit() {
        assert_eq!(append_reply("", "Ready"), "Ready");
        assert_eq!(append_reply("One", "Two"), "One\nTwo");
        assert_eq!(append_reply("One\n", "Two"), "One\nTwo");
        assert!(fits("🌊", 2));
        assert!(!fits("🌊", 1));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn quick_reply_toolbar_retains_hint_and_limit_descriptions() {
        let html = crate::comms::render(|| {
            rsx! {
                Composer { id: "draft", value: "", limit: 3, on_edit: |_| {}, on_send: |_| {},
                    quick_replies: vec![
                        QuickReply { label: "Confirm".into(), text: "Yes".into() },
                        QuickReply { label: "Thank".into(), text: "Thanks".into() },
                    ],
                }
            }
        });
        assert!(html.contains("role=\"toolbar\" aria-label=\"Quick replies\""));
        assert!(html.contains("aria-label=\"More for Quick replies\""));
        let (_, actions) = html.split_once("data-priority=\"primary\"").unwrap();
        let (first, rest) = actions.split_once("data-priority=\"secondary\"").unwrap();
        assert!(first.contains("aria-describedby=\"draft-hint\""));
        let second = rest.split_once("</button>").unwrap().0;
        assert!(second.contains("aria-describedby=\"draft-count\"") && second.contains("disabled"));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn muted_sender_gets_a_reason_end_time_and_disabled_tools() {
        let html = crate::comms::render(|| {
            rsx! {
                Composer { id: "reply", value: "Draft", limit: 50, on_edit: |_| {}, on_send: |_| {},
                    muted: SenderMute { reason: "Repeated messages".into(), until: "15:00 UTC".into() },
                    attachments: rsx! { Button { label: "Attach", icon: Glyph::Plus, icon_only: true } },
                    quick_replies: vec![QuickReply { label: "Thanks".into(), text: "Thanks!".into() }]
                }
            }
        });
        for part in [
            "Muted until 15:00 UTC. Repeated messages",
            "data-mirror=\"Draft\"",
            "maxlength=\"50\"",
            "aria-describedby=\"reply-hint reply-count\"",
            "5 / 50 characters",
            "aria-label=\"Attach\"",
            " inert",
        ] {
            assert!(html.contains(part), "{part} missing in {html}");
        }
        assert!(
            html.split("<textarea ")
                .nth(1)
                .unwrap()
                .split('>')
                .next()
                .unwrap()
                .contains("disabled")
        );
        assert!(
            html.matches("disabled=true").count() >= 3
                || html.matches("disabled=\"true\"").count() >= 3
        );
    }
}
