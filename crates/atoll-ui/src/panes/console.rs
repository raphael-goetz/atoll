use super::*;
use crate::{ButtonVariant, Choice, Select};
use std::rc::Rc;

/// Server-reported state of one console request.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CommandState {
    /// Accepted by the client, not yet acknowledged.
    Submitted,
    /// Accepted for delivery. Execution has not been confirmed.
    Queued,
    /// Execution started.
    Running,
    /// Acknowledged success.
    Completed,
    /// Acknowledged failure.
    Failed,
}

impl CommandState {
    fn mark(self) -> (&'static str, Glyph) {
        match self {
            Self::Submitted => ("Submitted", Glyph::Clock),
            Self::Queued => ("Queued", Glyph::Clock),
            Self::Running => ("Running", Glyph::Clock),
            Self::Completed => ("Completed", Glyph::Check),
            Self::Failed => ("Failed", Glyph::Close),
        }
    }
}

/// One authorized history row. The original, unredacted input is never recalled.
#[derive(Clone, PartialEq, Eq)]
pub struct CommandEntry {
    /// Stable, increasing identifier within the session.
    pub id: u64,
    /// Display time, including zone.
    pub timestamp: String,
    /// Echo safe for display and recall.
    pub command: Transcript,
    /// Safe output lines in received order.
    pub output: Vec<Transcript>,
    /// Last confirmed execution state.
    pub state: CommandState,
}

/// Scope-bound console history and draft. Keep one per target and operator session.
#[derive(Clone, PartialEq, Eq)]
pub struct ConsoleSession {
    /// Stable session ID, rotated when identity or grants change.
    pub id: u64,
    /// Original network, environment and instance.
    pub scope: Scope,
    /// Group containing the instance.
    pub group: String,
    /// Original draft, including any pasted line breaks.
    pub draft: String,
    /// Oldest first, limited to this session and target.
    pub history: Vec<CommandEntry>,
}

/// The controller must recheck the session, scope and permission on every intent.
#[derive(Clone, PartialEq, Eq)]
pub struct ConsoleIntent {
    /// Identifies the draft's owning session.
    pub session: u64,
    /// Immutable target.
    pub scope: Scope,
    /// Value of the submitted or edited prompt.
    pub text: String,
    /// Only a permitted, exact single command can request direct execution.
    pub action: ConsoleAction,
}

/// Typed command paths keep review separate from execution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsoleAction {
    /// Update the parent-owned draft.
    Edit,
    /// Submit a safe, exact command once.
    Run,
    /// Open scoped review, including the complete text, before any execution.
    Review,
}

fn action_for(text: &str, allowed: &[String]) -> ConsoleAction {
    if !text.contains(['\n', '\r']) && allowed.iter().any(|command| command == text) {
        ConsoleAction::Run
    } else {
        ConsoleAction::Review
    }
}

#[derive(Default, Clone, PartialEq, Eq)]
struct Recall {
    current: Option<u64>,
    unfinished: String,
    after: Option<u64>,
}

impl Recall {
    fn pause(&mut self, last: Option<u64>, reconnecting: bool) {
        // A dropped connection cuts off old history, but Escape must still
        // be able to restore the draft hidden behind a recalled command.
        if !reconnecting {
            *self = Self::default();
        }
        self.after = last;
    }

    fn navigate(&mut self, history: &[CommandEntry], draft: &str, key: Key) -> Option<String> {
        let eligible = |row: &&CommandEntry| self.after.is_none_or(|id| row.id > id);
        let row = match key {
            Key::ArrowUp => history
                .iter()
                .rev()
                .filter(eligible)
                .find(|row| self.current.is_none_or(|id| row.id < id)),
            Key::ArrowDown if self.current.is_some() => history
                .iter()
                .filter(eligible)
                .find(|row| self.current.is_some_and(|id| row.id > id)),
            Key::Escape if self.current.is_some() => None,
            _ => return None,
        };
        if let Some(row) = row {
            if self.current.is_none() {
                self.unfinished = draft.to_owned();
            }
            self.current = Some(row.id);
            Some(row.command.as_str().to_owned())
        } else if key != Key::ArrowUp {
            self.current = None;
            Some(std::mem::take(&mut self.unfinished))
        } else {
            None
        }
    }
}

/// A scoped console. Key by session ID. Render only an authorized history.
/// Pass only exact, non-disruptive commands in `direct_commands`. All other
/// input opens the owner's review flow. The owner tracks pending requests
/// until their outcome is known, including across disconnections.
#[component]
pub fn ConsolePane(
    id: String,
    session: ConsoleSession,
    active_scope: Option<Scope>,
    connection: Connection,
    #[props(default)] can_run: bool,
    #[props(default)] pending: bool,
    #[props(default)] direct_commands: Vec<String>,
    #[props(default)] start_paused: bool,
    #[props(default)] initial_query: String,
    on_intent: EventHandler<ConsoleIntent>,
) -> Element {
    // A changed identity or target discards frozen output, search and recall.
    let key = format!("{id}:{}:{:?}", session.id, session.scope);
    let view = rsx! {
        ConsoleView {
            key: "{key}", id, session, active_scope, connection, can_run,
            pending, direct_commands, start_paused, initial_query, on_intent,
        }
    };
    // Dioxus reconciles keys within a fragment, not on the scope root.
    rsx! { {view} }
}

fn changed_entries(snapshot: &[CommandEntry], live: &[CommandEntry]) -> u64 {
    live.iter()
        .filter(|row| {
            snapshot
                .binary_search_by_key(&row.id, |old| old.id)
                .map_or(true, |index| &snapshot[index] != *row)
        })
        .count() as u64
}

#[component]
fn ConsoleView(
    id: String,
    session: ConsoleSession,
    active_scope: Option<Scope>,
    connection: Connection,
    can_run: bool,
    pending: bool,
    direct_commands: Vec<String>,
    start_paused: bool,
    initial_query: String,
    on_intent: EventHandler<ConsoleIntent>,
) -> Element {
    let mut tools = use_tools(true, &initial_query);
    let query = (tools.query)();
    let live = Rc::new(session.history);
    let mut frozen =
        use_signal(|| (start_paused || !initial_query.is_empty()).then(|| live.clone()));
    let mut filter = use_signal(String::new);
    let state = filter();
    let paused = frozen.read().is_some();
    let history = frozen().unwrap_or_else(|| live.clone());
    let incoming = if paused {
        changed_entries(&history, &live)
    } else {
        0
    };
    let pause = {
        let live = live.clone();
        move |_| {
            if frozen.peek().is_none() {
                frozen.set(Some(live.clone()));
            }
        }
    };
    let jump = move |_| {
        frozen.set(None);
        tools.query.set(String::new());
        tools.cursor.set(0);
    };
    let mut recall = use_signal(Recall::default);
    let scope = &session.scope;
    let available = active_scope.as_ref() == Some(scope) && connection.is_connected() && can_run;
    let reconnecting = can_run
        && matches!(connection, Connection::Reconnecting { .. })
        && active_scope.as_ref().is_none_or(|active| active == scope);
    let last = live.last().map(|row| row.id);
    use_effect(use_reactive(
        (&available, &last, &reconnecting),
        move |(available, last, reconnecting)| {
            if !available {
                recall.write().pause(last, reconnecting);
            }
        },
    ));
    let mut transcript = String::new();
    let mut matches = Vec::new();
    let rows = history
        .iter()
        .filter(|row| state.is_empty() || state == row.state.mark().0)
        .collect::<Vec<_>>();
    for row in &rows {
        let mut matched = row.timestamp.contains(&query)
            || row.state.mark().0.contains(&query)
            || row.command.as_str().contains(&query);
        transcript.push_str(&format!(
            "{} {:?} > {}\n",
            row.timestamp,
            row.state,
            row.command.as_str()
        ));
        for line in &row.output {
            let output = chat::plain(line.as_str());
            matched |= output.contains(&query);
            transcript.push_str(&output);
            transcript.push('\n');
        }
        if !query.is_empty() && matched {
            matches.push(row.id);
        }
    }
    let found = matches.get(tools.index(matches.len())).copied();
    let result_id = found.map(|n| format!("{id}-command-{n}"));
    let mut pause_search = pause.clone();
    use_effect(use_reactive(
        (&query, &result_id),
        move |(query, result_id)| {
            if !query.is_empty() {
                pause_search(());
            }
            if let Some(row) = result_id {
                reveal(&row);
            }
        },
    ));
    let enabled = available && !pending && !session.draft.trim().is_empty();
    let action = action_for(&session.draft, &direct_commands);
    let send = {
        let scope = scope.clone();
        let session = session.id;
        move |action, text| {
            on_intent.call(ConsoleIntent {
                session,
                scope: scope.clone(),
                text,
                action,
            })
        }
    };
    let submit = {
        let draft = session.draft.clone();
        let send = send.clone();
        move |_| {
            if enabled {
                recall.write().current = None;
                send(action, draft.clone());
            }
        }
    };
    let mut keyboard_submit = submit.clone();
    let edit = send.clone();
    let (mut commands, feedback) =
        use_text_actions(tools, matches.len(), transcript, "Copy history");
    commands.extend(follow_actions(paused, pause.clone(), jump));
    rsx! {
        PaneFrame {
            title: "Console", label: "Console · {scope.target}",
            actions: rsx! {
                ConnectionStatus { connection: connection.clone() }
                span { class: "ui-pane-meta",
                    "{scope.network} · {scope.environment} · {session.group} / {scope.target}" }
            },
            div { class: "ui-pane-bar ui-pane-filters",
                Select {
                    id: "{id}-state", label: "State", size: ControlSize::Small, value: state,
                    options: std::iter::once(Choice::new("", "All states"))
                        .chain([CommandState::Submitted, CommandState::Queued, CommandState::Running, CommandState::Completed, CommandState::Failed]
                            .map(|state| Choice::new(state.mark().0, state.mark().0)))
                        .collect::<Vec<_>>(),
                    on_select: move |value| { filter.set(value); tools.cursor.set(0); }
                }
                Toolbar { label: "Console controls", subject: "{scope.target} console", actions: commands,
                    FindText { tools, count: matches.len() }
                }
                {feedback}
            }
            Terminal {
                id: "{id}-history", label: "Command history", paused, wrap: (tools.wrap)(),
                incoming, on_pause: pause, on_jump: jump,
                if history.is_empty() { "No commands run" }
                else if rows.is_empty() { "No commands in this state" }
                for row in rows {
                    article { class: "ui-console-entry", key: "{row.id}", id: "{id}-command-{row.id}",
                        "data-match": "{found == Some(row.id)}",
                        div {
                            time { {highlighted(&row.timestamp, &query)} }
                            span { class: "ui-log-level", "data-level": row.state.mark().0,
                                Icon { glyph: row.state.mark().1 } {highlighted(row.state.mark().0, &query)} }
                        }
                        pre { class: "ui-plain",
                            span { aria_hidden: "true", class: "ui-command-prefix", "> " }
                            {highlighted(row.command.as_str(), &query)}
                            for line in &row.output { "\n" {chat::formatted(line.as_str(), &query)} }
                        }
                    }
                }
            }
            footer { class: "ui-pane-foot",
                if !can_run {
                    Icon { glyph: Glyph::Lock }
                    "Read only. Running commands requires console access."
                } else {
                    if !available {
                        p { id: "{id}-unavailable", role: "status",
                            "Commands paused. Reconnect and select {scope.target} in {scope.environment} to use this draft." }
                    }
                    label { class: "ui-pane-field ui-console-prompt",
                        span { color: "var(--accent)", aria_hidden: "true", ">" }
                        "Command"
                        textarea {
                            id: "{id}-input",
                            class: "ui-console-draft", rows: "1", spellcheck: "false",
                            value: "{session.draft}", readonly: !available || pending,
                            aria_describedby: (!available).then(|| format!("{id}-unavailable")),
                            oninput: move |event| if available && !pending {
                                recall.write().current = None;
                                edit(ConsoleAction::Edit, event.value());
                            },
                            onkeydown: move |event| {
                                if !available || pending || event.is_composing() || !event.default_action_enabled()
                                    || !event.modifiers().is_empty() { return; }
                                if event.key() == Key::Enter {
                                    event.prevent_default();
                                    if !event.is_auto_repeating() { keyboard_submit(()); }
                                } else if let Some(value) = recall.write().navigate(&live, &session.draft, event.key()) {
                                    event.prevent_default();
                                    event.stop_propagation();
                                    send(ConsoleAction::Edit, value);
                                }
                            },
                            "{session.draft}"
                        }
                    }
                    Button {
                        label: if action == ConsoleAction::Review && !session.draft.is_empty() { "Review commands" } else { "Run" },
                        size: ControlSize::Large, variant: ButtonVariant::Primary, icon: Glyph::Terminal,
                        pending: pending.then(|| "Sending".to_owned()), disabled: !enabled && !pending,
                        on_press: submit,
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_allowlist_never_bypasses_review_for_a_paste() {
        let allowed = vec!["list".into(), "list\nlist".into()];
        assert_eq!(action_for("list", &allowed), ConsoleAction::Run);
        for text in ["stop", "list\nlist", "list\r", "list extra"] {
            assert_eq!(action_for(text, &allowed), ConsoleAction::Review);
        }
    }

    #[test]
    fn recall_preserves_unfinished_text_and_respects_the_session_cutoff() {
        let row = CommandEntry {
            id: 2,
            timestamp: String::new(),
            command: Transcript::redacted([Fragment::Protected]),
            output: vec![],
            state: CommandState::Completed,
        };
        let history = [row];
        let mut recall = Recall::default();
        assert_eq!(
            recall.navigate(&history, "draft", Key::ArrowUp).as_deref(),
            Some("[redacted]")
        );
        let mut revoked = recall.clone();
        revoked.pause(Some(2), false);
        assert!(revoked.navigate(&history, "", Key::Escape).is_none());
        recall.pause(Some(2), true);
        assert_eq!(
            recall.navigate(&history, "", Key::Escape).as_deref(),
            Some("draft")
        );
        assert!(recall.navigate(&history, "new", Key::ArrowUp).is_none());
    }
}
