//! Receipts live with the network session. Only an acknowledged outcome may
//! enqueue one, never clicking a button, navigating or submitting a plan.
use atoll_ui::{
    ShellNavigation, ThemePreference, Toast, ToastIntent, ToastKind, ToastQueue, ToastStack,
};
use dioxus::prelude::*;

use crate::{Route, theme, workspace::Session};

#[derive(Clone, PartialEq)]
enum FollowUp {
    Open(String),
    Here,
    UndoTheme(ThemePreference),
    Copy,
}

#[derive(Default)]
struct Messages {
    queue: ToastQueue,
    next: u64,
    targets: Vec<(u64, FollowUp)>,
}

impl Messages {
    fn show(&mut self, kind: ToastKind, summary: String, detail: Option<String>, target: FollowUp) {
        let action = match target {
            FollowUp::Open(_) => Some("Open".into()),
            FollowUp::UndoTheme(_) => Some("Undo".into()),
            FollowUp::Copy | FollowUp::Here => None,
        };
        // One current result per subject. Undoing a theme must restore the
        // immediate predecessor, including after several rapid changes.
        self.targets.retain(|(id, previous)| {
            let replaced = previous == &target
                || matches!(
                    (previous, &target),
                    (FollowUp::UndoTheme(_), FollowUp::UndoTheme(_))
                );
            if replaced {
                self.queue.dismiss(*id);
            }
            !replaced
        });
        self.next = self.next.wrapping_add(1);
        let id = self.next;
        self.queue.push(Toast {
            id,
            kind,
            summary,
            detail,
            action,
        });
        self.targets.push((id, target));
    }

    fn take(&mut self, id: u64) -> Option<FollowUp> {
        self.queue.dismiss(id);
        let index = self.targets.iter().position(|(key, _)| *key == id)?;
        Some(self.targets.remove(index).1)
    }
}

/// A session-owned channel for completed actions. Links return through the
/// same navigation guard as the sidebar.
#[derive(Clone, Copy)]
pub struct Feedback(Signal<Messages>);

pub(crate) fn provide_feedback() {
    use_context_provider(|| Feedback(Signal::new(Messages::default())));
}

impl Feedback {
    /// The result is already visible at the current destination.
    pub(crate) fn here(mut self, summary: impl Into<String>) {
        self.0
            .write()
            .show(ToastKind::Success, summary.into(), None, FollowUp::Here);
    }

    /// Call after the server acknowledges a change. Use a short description
    /// and the resource's Studio address in the current network.
    pub fn saved(mut self, summary: impl Into<String>, href: impl ToString) {
        self.0.write().show(
            ToastKind::Success,
            summary.into(),
            None,
            FollowUp::Open(href.to_string()),
        );
    }

    /// Something that ran on its own ended early or needs an answer there.
    pub(crate) fn attention(mut self, summary: impl Into<String>, href: impl ToString) {
        self.0.write().show(
            ToastKind::Warning,
            summary.into(),
            None,
            FollowUp::Open(href.to_string()),
        );
    }

    pub(crate) fn theme(mut self, previous: ThemePreference, next: ThemePreference) {
        let message = match next {
            ThemePreference::Dark => "Switched to the dark theme.",
            ThemePreference::Light => "Switched to the light theme.",
            ThemePreference::System => "Studio now follows your system theme.",
        };
        self.0.write().show(
            ToastKind::Success,
            message.into(),
            None,
            FollowUp::UndoTheme(previous),
        );
    }

    pub(crate) fn copied(mut self, message: &str) {
        if message == "Copied" {
            self.0.write().show(
                ToastKind::Copy,
                "Join address copied.".into(),
                None,
                FollowUp::Copy,
            );
        } else {
            self.0.write().show(
                ToastKind::Error,
                "Couldn’t copy the join address.".into(),
                Some(message.into()),
                FollowUp::Copy,
            );
        }
    }
}

#[component]
pub(crate) fn Receipts() -> Element {
    let Feedback(mut messages) = use_context::<Feedback>();
    let ShellNavigation(navigate) = use_context::<ShellNavigation>();
    let preference = use_context::<Signal<ThemePreference>>();
    let session = use_context::<Session>();
    let queue = messages.read().queue.clone();
    rsx! { ToastStack { queue, on_intent: move |intent| match intent {
        ToastIntent::Dismiss(id) => { messages.write().take(id); }
        ToastIntent::Act(id) => {
            let target = messages.write().take(id);
            match target {
                Some(FollowUp::Open(path)) if path.parse::<Route>()
                    .is_ok_and(|route| route.network().is_ok_and(|id| id == session.network)) => navigate.call(path),
                Some(FollowUp::UndoTheme(previous)) => theme::apply(preference, previous),
                _ => {}
            }
        }
    } } }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_receipts_keep_both_destinations() {
        let mut messages = Messages::default();
        for path in ["one", "two"] {
            messages.show(
                ToastKind::Success,
                "Staff note saved.".into(),
                None,
                FollowUp::Open(path.into()),
            );
        }
        for path in ["one", "two"] {
            let id = messages.queue.visible().next().unwrap().id;
            assert!(matches!(messages.take(id), Some(FollowUp::Open(p)) if p == path));
        }
        assert!(messages.targets.is_empty());
    }

    #[test]
    fn only_the_last_theme_change_can_be_undone_and_only_once() {
        let mut messages = Messages::default();
        for previous in [ThemePreference::System, ThemePreference::Dark] {
            messages.show(
                ToastKind::Success,
                "Theme changed".into(),
                None,
                FollowUp::UndoTheme(previous),
            );
        }
        assert_eq!(messages.queue.visible().count(), 1);
        assert!(messages.take(1).is_none());
        assert!(matches!(
            messages.take(2),
            Some(FollowUp::UndoTheme(ThemePreference::Dark))
        ));
        assert!(messages.take(2).is_none());
        assert!(messages.queue.visible().next().is_none());
    }
}
