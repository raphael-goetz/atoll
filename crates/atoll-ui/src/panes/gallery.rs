use super::*;

fn visible(text: &str) -> Transcript {
    Transcript::redacted([Fragment::Visible(text)])
}

fn scope() -> Scope {
    Scope {
        network: "Driftwood".into(),
        environment: "Preview".into(),
        target: "lobby-3".into(),
    }
}

fn history(draft: &str) -> ConsoleSession {
    let history = [
        (
            "list",
            "§a64§r players online in §bDriftwood",
            CommandState::Completed,
        ),
        (
            "map check",
            "§cChoose a map revision.",
            CommandState::Failed,
        ),
        ("pack verify", "Checking §6lobby.zip", CommandState::Running),
        (
            "status",
            "Waiting for acknowledgement",
            CommandState::Submitted,
        ),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (command, output, state))| CommandEntry {
        id: i as u64,
        timestamp: format!("08:4{i} UTC"),
        command: visible(command),
        output: vec![visible(output)],
        state,
    })
    .collect();
    ConsoleSession {
        id: 1,
        scope: scope(),
        group: "Lobby".into(),
        draft: draft.into(),
        history,
    }
}

fn feed() -> LogWindow {
    let mut feed = LogWindow::new(scope());
    for (i, (level, source, message)) in [
        (LogLevel::Info, "Lobby", "Loading §bDriftwood"),
        (
            LogLevel::Warning,
            "Map sync",
            "Retrying map sync in §e5 seconds",
        ),
        (LogLevel::Error, "Map sync", "§cRevision 5§r unavailable"),
        (LogLevel::Info, "Lobby", "Lobby §aonline§r with revision 4"),
    ]
    .into_iter()
    .enumerate()
    {
        let time = format!("08:41:0{i}");
        feed.push(LogRecord {
            id: i as u64,
            unix_seconds: i as i64,
            timestamp: format!("20 Dec 2026 {time} UTC"),
            time,
            body: LogBody::Line {
                level,
                source: visible(source),
                message: visible(message),
            },
        });
    }
    feed.push(LogRecord {
        id: 4,
        unix_seconds: 4,
        time: "08:41:04".into(),
        timestamp: "20 Dec 2026 08:41:04 UTC".into(),
        body: LogBody::Gap {
            through: "20 Dec 2026 08:41:09 UTC".into(),
        },
    });
    feed
}

/// Static pane specimens, including empty, disconnected and review states.
#[component]
pub fn PanesGallery() -> Element {
    let offline = Connection::Offline {
        last_updated: "08:41 UTC".into(),
    };
    let reconnecting = Connection::Reconnecting {
        last_updated: "08:41 UTC".into(),
    };
    let sample = "# Lobby defaults\nname = \"Driftwood\"\ncapacity = 64\nopen = true";
    rsx! {
        div { class: "ui-stack ui-pane-examples",
            div { class: "ui-row",
                span { class: "ui-preview-hover",
                    Button { label: "Hover", size: ControlSize::Small, on_press: |_| {} }
                }
                span { class: "ui-preview-focus",
                    Button { label: "Focus", size: ControlSize::Small, on_press: |_| {} }
                }
                span { class: "ui-preview-press",
                    Button { label: "Active", size: ControlSize::Small, on_press: |_| {} }
                }
                Button { label: "Disabled", size: ControlSize::Small, disabled: true, on_press: |_| {} }
                Button { label: "Reload", size: ControlSize::Small, pending: "Loading", on_press: |_| {} }
            }
            PaneFrame {
                title: "Work panes",
                commands: vec![
                    ToolbarAction::new("Save draft", Primary, || {}).variant(crate::ButtonVariant::Primary),
                    ToolbarAction::new("Copy", Secondary, || {}).icon(Glyph::Copy),
                    ToolbarAction::new("Wrap", Secondary, || {}).pressed(true),
                    ToolbarAction::new("Export", Tertiary, || {}).disabled(true),
                ],
                PaneSplit {
                    id: "sample-split", label: "Lobby configuration", initial_percent: 55,
                    primary: rsx! {
                        CodeBlock { filename: "lobby.toml", language: "TOML", code: sample,
                            highlight_lines: vec![3usize, 4] }
                    },
                    secondary: rsx! {
                        CodeBlock { language: "Rust", code: "fn open(capacity: usize) -> bool {{\n  capacity > 0\n}}" }
                    },
                }
            }
            CodeBlock { filename: "install.sh", code: "atoll up", highlight_lines: vec![1usize] }
            CodeBlock { language: "Text", code: "One long line stays inside the sample, even when the preview shrinks to the width of a phone. Scroll this line to read the end." }
            CodeBlock { code: "" }
            CodePane { id: "sample-config", name: "lobby.toml", language: "TOML", value: sample, on_intent: |_| {} }
            CodePane { id: "draft-config", name: "capacity.toml", language: "TOML",
                value: "min = 2\nmax = 1", editable: true, unsaved: true,
                diagnostic: Diagnostic { line: 2, column: 7, length: 1, message: "Set maximum to at least 2.".into() },
                on_intent: |_| {} }
            CodePane { id: "empty-config", name: "new.toml", language: "TOML", value: "",
                editable: true, saving: true, on_intent: |_| {} }
            ConsolePane { id: "sample-console", session: history("list"), active_scope: scope(), can_run: true,
                direct_commands: vec!["list".into()], connection: Connection::Connected, on_intent: |_| {} }
            ConsolePane { id: "paused-console", session: history(""), active_scope: scope(), can_run: true,
                start_paused: true, initial_query: "players online", connection: Connection::Connected, on_intent: |_| {} }
            ConsolePane { id: "empty-console", session: ConsoleSession { history: vec![], ..history("") },
                active_scope: scope(), can_run: true, connection: Connection::Connected, on_intent: |_| {} }
            ConsolePane { id: "read-console", session: history(""), connection: offline, on_intent: |_| {} }
            ConsolePane { id: "pending-console", session: history("status"), can_run: true, pending: true,
                connection: reconnecting.clone(), active_scope: scope(), on_intent: |_| {} }
            ConsolePane { id: "review-console", session: history("status\nlist"), can_run: true,
                connection: Connection::Connected, active_scope: scope(), on_intent: |_| {} }
            LogViewer { id: "live-logs", scope: scope(), zone: "UTC", feed: feed(),
                connection: Connection::Connected, has_earlier: true, can_export: true, on_intent: |_| {} }
            LogViewer { id: "paused-logs", scope: scope(), zone: "UTC", feed: feed(),
                connection: reconnecting, start_paused: true, initial_query: "Lobby", on_intent: |_| {} }
            LogViewer { id: "text-logs", scope: scope(), zone: "UTC", feed: feed(),
                connection: Connection::Connected, text_view: true, on_intent: |_| {} }
            PaneSplit {
                id: "sample-stack", label: "Filtered logs", stacked: true, initial_percent: 50,
                primary: rsx! {
                    LogViewer { id: "unmatched-logs", scope: scope(), zone: "UTC", feed: feed(),
                        connection: Connection::Connected, initial_query: "inventory", on_intent: |_| {} }
                },
                secondary: rsx! {
                    LogViewer { id: "empty-logs", scope: scope(), zone: "UTC", feed: LogWindow::new(scope()),
                        connection: Connection::Connected, on_intent: |_| {} }
                }
            }
        }
    }
}
