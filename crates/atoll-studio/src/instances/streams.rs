//! Log streaming (CL-044, PL-034) and the live console (CL-045). Both follow
//! the instance's bounded log files through `instance.logs`. A paused stream
//! stops polling and keeps its cursor, so resuming continues at the same byte.

use atoll_client::Client;
use atoll_types::{
    ErrorCode, GroupId, InstanceId, NetworkId,
    instances::{
        ConsoleCommand, ConsoleReceipt, InstanceLogs, LogCursor, LogFilter, LogLevel, LogPage,
        LogStream as Stream, console_command,
    },
};
use atoll_ui::{
    Alert, AlertTone, Button, ButtonVariant, Choice, CommandEntry, CommandState, Connection,
    ConsoleAction, ConsoleIntent, ConsolePane, ConsoleSession, ControlSize, Fragment, Glyph,
    LogBody, LogIntent, LogRecord, LogViewer, LogWindow, Modal, ModalKind, Scope, Select,
    TextField, Transcript, format_number,
};
use dioxus::prelude::*;

use super::{Replica, failure};
use crate::live;

/// Lines per request. A page with `more` set is followed immediately.
const PAGE: u32 = 200;
/// Largest download built from the loaded range.
const DOWNLOAD_BYTES: usize = 512 * 1024;
/// Output lines kept with one console command.
const OUTPUT_LINES: usize = 200;

/// What the stream is doing, announced politely without per-line updates.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum Follow {
    #[default]
    Starting,
    Following,
    Paused,
    Reconnecting(String),
}

impl Follow {
    pub(crate) fn announcement(&self, lines: u64, gap: bool) -> String {
        let base = match self {
            Self::Starting => "Loading the newest lines.".to_owned(),
            Self::Following => format!(
                "Following new output. {} lines loaded.",
                format_number(lines)
            ),
            Self::Paused => format!(
                "Paused. Your position is kept after {} lines. Resume to continue from there.",
                format_number(lines)
            ),
            Self::Reconnecting(message) => format!("Reconnecting. {message}"),
        };
        if gap {
            format!("{base} Earlier output expired before the oldest line shown.")
        } else {
            base
        }
    }
}

/// Cursor and counters for one stream.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Position {
    pub cursor: Option<LogCursor>,
    pub received: u64,
    pub gap: bool,
    pub redacted: bool,
    pub follow: Follow,
}

fn level(level: Option<LogLevel>) -> atoll_ui::LogLevel {
    match level {
        Some(LogLevel::Error) => atoll_ui::LogLevel::Error,
        Some(LogLevel::Warn) => atoll_ui::LogLevel::Warning,
        _ => atoll_ui::LogLevel::Info,
    }
}

fn stamp() -> (i64, String) {
    #[cfg(target_arch = "wasm32")]
    let seconds = (js_sys::Date::now() / 1000.0) as i64;
    #[cfg(not(target_arch = "wasm32"))]
    let seconds = 0;
    (seconds, live::now())
}

// Tracing can emit ANSI colors even on a captured pipe. Strip only complete
// SGR sequences. The shared transcript still exposes all other control bytes.
// This happens after filtering and redaction, without changing file offsets.
fn plain_line(text: &str) -> Transcript {
    let mut plain = String::new();
    let mut copied = 0;
    for (index, marker) in text.match_indices(['\x1b', '\u{9b}']) {
        let start = &text[index + marker.len()..];
        let parameters = if marker == "\x1b" {
            let Some(rest) = start.strip_prefix('[') else {
                continue;
            };
            rest
        } else {
            start
        };
        let suffix =
            parameters.trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, ';' | ':'));
        if let Some(after) = suffix.strip_prefix('m') {
            plain.push_str(&text[copied..index]);
            copied = text.len() - after.len();
        }
    }
    if copied == 0 {
        return Transcript::redacted([Fragment::Visible(text)]);
    }
    plain.push_str(&text[copied..]);
    Transcript::redacted([Fragment::Visible(&plain)])
}

#[test]
fn live_logs_hide_ansi_styles_and_preserve_untrusted_control_markers() {
    assert_eq!(
        plain_line(
            "\x1b[2m09:41\x1b[0m \x1b[32mINFO\x1b[m \u{9b}38;5;64mÎle [2m] [redacted]\x1b[0m"
        )
        .as_str(),
        "09:41 INFO Île [2m] [redacted]"
    );
    assert_eq!(plain_line("raw\x1b[2J\r\x1b[31").as_str(), "raw␛[2J␍␛[31");
}

/// Append one page to the receive window and advance the cursor.
pub(crate) fn absorb(position: &mut Position, window: &mut LogWindow, page: &LogPage) {
    let (seconds, time) = stamp();
    if page.gap && position.cursor.is_some() {
        position.received += 1;
        window.push(LogRecord {
            id: position.received,
            unix_seconds: seconds,
            time: time.clone(),
            timestamp: format!("received {time}"),
            body: LogBody::Gap {
                through: "the oldest retained line".into(),
            },
        });
    }
    position.gap |= page.gap;
    position.redacted |= page.redacted;
    for line in &page.lines {
        position.received += 1;
        let source = match (line.stream, line.level) {
            (Stream::Stdout, Some(l @ (LogLevel::Trace | LogLevel::Debug))) => {
                format!("stdout · {}", l.as_str())
            }
            (Stream::Stdout, _) => "stdout".into(),
            (Stream::Stderr, _) => "stderr".into(),
        };
        window.push(LogRecord {
            id: position.received,
            unix_seconds: seconds,
            time: time.clone(),
            timestamp: format!("received {time}"),
            body: LogBody::Line {
                level: level(line.level),
                source: Transcript::redacted([Fragment::Visible(&source)]),
                message: plain_line(&line.text),
            },
        });
    }
    position.cursor = Some(page.next);
}

/// Percent-encode text for a `data:` download link.
pub(crate) fn data_url(text: &str) -> String {
    let mut url = String::from("data:text/plain;charset=utf-8,");
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            url.push(byte as char);
        } else {
            url.push_str(&format!("%{byte:02X}"));
        }
    }
    url
}

/// The loaded range as plain text, newest lines kept within the size bound.
pub(crate) fn export_text(records: &[std::rc::Rc<LogRecord>]) -> (String, usize) {
    let mut lines: Vec<String> = Vec::new();
    let mut size = 0;
    for record in records.iter().rev() {
        let line = match &record.body {
            LogBody::Gap { .. } => "[earlier output expired]".to_owned(),
            LogBody::Line {
                source, message, ..
            } => format!("{}\t{}", source.as_str(), message.as_str()),
        };
        if size + line.len() + 1 > DOWNLOAD_BYTES {
            break;
        }
        size += line.len() + 1;
        lines.push(line);
    }
    lines.reverse();
    let count = lines.len();
    (lines.join("\n"), count)
}

async fn fetch(
    client: &Client,
    target: (NetworkId, GroupId, InstanceId, u64),
    filter: LogFilter,
) -> Result<LogPage, atoll_types::ApiError> {
    let (network_id, group_id, instance_id, generation) = target;
    let input = InstanceLogs {
        network_id,
        group_id,
        instance_id,
        generation: Some(generation),
        filter,
    };
    Ok(client
        .read::<LogPage>("instance.logs", &input)
        .await?
        .output)
}

#[component]
fn Poller(
    client: Signal<Client>,
    target: (NetworkId, GroupId, InstanceId, u64),
    min_level: Option<LogLevel>,
    contains: String,
    position: Signal<Position>,
    tail: u32,
    on_page: EventHandler<LogPage>,
) -> Element {
    let mut position = position;
    use_future(move || {
        let contains = contains.clone();
        async move {
            loop {
                if position.peek().follow == Follow::Paused {
                    live::wait(500).await;
                    continue;
                }
                let after = position.peek().cursor;
                let filter = LogFilter {
                    after,
                    limit: Some(if after.is_some() { PAGE } else { tail }),
                    min_level,
                    contains: (!contains.is_empty()).then(|| contains.clone()),
                };
                match fetch(&client(), target, filter).await {
                    Ok(page) => {
                        let more = page.more;
                        // A pause during the request keeps the earlier cursor.
                        if position.peek().follow != Follow::Paused {
                            on_page.call(page);
                            let mut state = position.write();
                            state.follow = Follow::Following;
                        }
                        if !more {
                            live::wait(2_000).await;
                        }
                    }
                    Err(error) => {
                        let message = failure(&error);
                        if position.peek().follow != Follow::Paused {
                            position.write().follow = Follow::Reconnecting(message);
                        }
                        let delay = if error.code == ErrorCode::RateLimited {
                            10_000
                        } else {
                            5_000
                        };
                        live::wait(delay).await;
                    }
                }
            }
        }
    });
    rsx! {}
}

/// Stream controls and the polite status region.
#[component]
pub(crate) fn StreamBar(
    id: String,
    position: Position,
    on_toggle: EventHandler<()>,
    children: Element,
) -> Element {
    let paused = position.follow == Follow::Paused;
    rsx! {
        div { class: "ui-row studio-freshness",
            span { id: "{id}-status", class: "ui-caption", role: "status", aria_live: "polite", aria_atomic: "true",
                {position.follow.announcement(position.received, position.gap)} }
            Button { label: if paused { "Resume stream" } else { "Pause stream" },
                icon: if paused { Glyph::Play } else { Glyph::Pause }, pressed: paused,
                described_by: "{id}-status", on_press: move |_| on_toggle.call(()) }
            {children}
        }
        if position.redacted {
            p { class: "ui-caption", "Credentials and personal data in this output are masked." }
        }
    }
}

/// `instance.logs` tail and follow with severity and text filters.
#[component]
pub(crate) fn LogStream(
    client: Signal<Client>,
    network: NetworkId,
    group_id: GroupId,
    instance_id: InstanceId,
    generation: u64,
    scope: Scope,
) -> Element {
    let window_scope = scope.clone();
    let mut feed = use_signal(|| LogWindow::new(window_scope.clone()));
    let mut position = use_signal(Position::default);
    let mut min_level = use_signal(|| None::<LogLevel>);
    let mut contains = use_signal(String::new);
    let mut draft = use_signal(String::new);
    let mut epoch = use_signal(|| 0u64);
    let mut export = use_signal(|| None::<(String, usize)>);
    let restart_scope = scope.clone();
    let mut restart = move || {
        feed.set(LogWindow::new(restart_scope.clone()));
        position.set(Position::default());
        epoch += 1;
    };
    let mut apply_filter = restart.clone();
    let level_value = min_level().map_or("", LogLevel::as_str).to_owned();
    let invalid = LogFilter {
        contains: Some(draft()),
        ..LogFilter::default()
    }
    .validate()
    .err()
    .map(str::to_owned);
    let connection = match &position.read().follow {
        Follow::Reconnecting(_) => Connection::Reconnecting {
            last_updated: live::now(),
        },
        _ => Connection::Connected,
    };
    let target = (network, group_id, instance_id, generation);
    rsx! {
        Poller { key: "{epoch}", client, target, min_level: min_level(), contains: contains(), position, tail: PAGE,
            on_page: move |page: LogPage| absorb(&mut position.write(), &mut feed.write(), &page) }
        div { class: "ui-stack",
            StreamBar { id: "instance-logs", position: position(),
                on_toggle: move |_| {
                    let mut state = position.write();
                    state.follow = if state.follow == Follow::Paused { Follow::Starting } else { Follow::Paused };
                },
                Select { id: "instance-logs-level", label: "Minimum level", size: ControlSize::Small, value: level_value,
                    options: vec![
                        Choice::new("", "All levels"), Choice::new("debug", "Debug"), Choice::new("info", "Info"),
                        Choice::new("warn", "Warning"), Choice::new("error", "Error"),
                    ],
                    on_select: move |value: String| {
                        min_level.set(match value.as_str() {
                            "debug" => Some(LogLevel::Debug),
                            "info" => Some(LogLevel::Info),
                            "warn" => Some(LogLevel::Warn),
                            "error" => Some(LogLevel::Error),
                            _ => None,
                        });
                        restart();
                    } }
                TextField { id: "instance-logs-contains", label: "Contains", size: ControlSize::Small, value: draft(),
                    error: invalid.clone(), max_length: atoll_types::instances::MAX_LOG_FILTER,
                    on_edit: move |value| draft.set(value) }
                Button { label: "Apply filter", icon: Glyph::Search, disabled: invalid.is_some(),
                    on_press: move |_| { contains.set(draft()); apply_filter(); } }
            }
            LogViewer { id: "instance-log-view", scope: scope.clone(), zone: "UTC", feed, connection, can_export: true,
                on_intent: move |intent| if let LogIntent::ReviewExport(_, records) = intent {
                    export.set(Some(export_text(&records)));
                } }
        }
        if let Some((text, count)) = export() {
            Modal { id: "instance-log-export", title: "Download log range", kind: ModalKind::Confirmation,
                on_dismiss: move |_| export.set(None),
                actions: rsx! {
                    a { class: "ui-button", "data-variant": "primary", href: data_url(&text),
                        download: "instance-{instance_id}-generation-{generation}.log", "Download {format_number(count)} lines" }
                },
                div { class: "ui-stack",
                    p { "The file holds the loaded lines of {scope.target}, newest {format_number(count)} lines, at most 512 KiB, after redaction." }
                }
            }
        }
    }
}

/// Exact, read-only commands that run without a separate review.
pub(crate) const DIRECT: [&str; 4] = ["list", "tps", "help", "version"];

/// The server console: commands through `instance.console.send`, output from
/// standard output lines that arrive after each command.
#[component]
pub(crate) fn ConsoleView(
    client: Signal<Client>,
    network: NetworkId,
    group_id: GroupId,
    replica: Replica,
    group: String,
    scope: Scope,
    can_run: bool,
    connected: bool,
) -> Element {
    let instance_id = replica.base.id;
    let generation = replica.generation;
    let running = replica.running();
    let session_scope = scope.clone();
    let mut session = use_signal(|| ConsoleSession {
        id: 1,
        scope: session_scope.clone(),
        group: group.clone(),
        draft: String::new(),
        history: vec![],
    });
    let mut pending = use_signal(|| false);
    let mut review = use_signal(|| None::<String>);
    let mut error = use_signal(|| None::<String>);
    let mut position = use_signal(Position::default);
    let submit = move |text: String| {
        let command = match console_command(&text) {
            Ok(command) => command.to_owned(),
            Err(problem) => {
                error.set(Some(problem.to_string()));
                return;
            }
        };
        error.set(None);
        pending.set(true);
        let id = {
            let mut state = session.write();
            let id = state.history.last().map_or(1, |row| row.id + 1);
            state.history.push(CommandEntry {
                id,
                timestamp: live::now(),
                command: Transcript::redacted([Fragment::Visible(&command)]),
                output: vec![],
                state: CommandState::Submitted,
            });
            state.draft.clear();
            id
        };
        spawn(async move {
            let input = ConsoleCommand {
                network_id: network,
                group_id,
                instance_id,
                generation,
                command,
            };
            let client = client();
            let result = async {
                let plan = client.plan("instance.console.send", &input).await?;
                client
                    .confirm(&plan.digest)
                    .apply::<ConsoleReceipt>("instance.console.send", &input, plan.plan_id, None)
                    .await
            }
            .await;
            let mut state = session.write();
            if let Some(entry) = state.history.iter_mut().find(|row| row.id == id) {
                match result {
                    Ok(receipt) => {
                        entry.state = CommandState::Completed;
                        entry
                            .output
                            .push(Transcript::redacted([Fragment::Visible(&format!(
                                "Queued for delivery as command {}",
                                receipt.output.sequence
                            ))]));
                    }
                    Err(problem) => {
                        entry.state = CommandState::Failed;
                        entry
                            .output
                            .push(Transcript::redacted([Fragment::Visible(&failure(
                                &problem,
                            ))]));
                    }
                }
            }
            pending.set(false);
        });
    };
    let mut run = submit;
    let mut confirm = submit;
    let connection = if connected {
        Connection::Connected
    } else {
        Connection::Reconnecting {
            last_updated: live::now(),
        }
    };
    let active = (running && connected).then(|| scope.clone());
    let target = (network, group_id, instance_id, generation);
    rsx! {
        if can_run && running {
            Poller { client, target, min_level: None, contains: String::new(), position, tail: 1,
                on_page: move |page: LogPage| {
                    let first = position.peek().cursor.is_none();
                    position.write().cursor = Some(page.next);
                    // The first page only finds the end of the log.
                    if !first {
                        attach(&mut session.write(), &page);
                    }
                } }
        }
        div { class: "ui-stack",
            if !running {
                Alert { tone: AlertTone::Info, title: "Instance not running",
                    body: "Commands can be sent only while this generation is ready or serving." }
            }
            if let Some(message) = error() {
                Alert { tone: AlertTone::Danger, title: "Command not sent", body: message }
            }
            ConsolePane { id: "instance-console", session: session(), active_scope: active, connection, can_run,
                pending: pending(), direct_commands: DIRECT.map(String::from).to_vec(),
                on_intent: move |intent: ConsoleIntent| match intent.action {
                    ConsoleAction::Edit => session.write().draft = intent.text,
                    ConsoleAction::Run => run(intent.text),
                    ConsoleAction::Review => review.set(Some(intent.text)),
                } }
        }
        if let Some(text) = review() {
            Modal { id: "instance-console-review", title: "Run this command?", kind: ModalKind::Confirmation,
                on_dismiss: move |_| review.set(None),
                actions: rsx! {
                    Button { label: "Run command", variant: ButtonVariant::Primary, disabled: !connected,
                        on_press: { let text = text.clone(); move |_| { review.set(None); confirm(text.clone()); } } }
                },
                div { class: "ui-stack",
                    atoll_ui::KeyValue { items: vec![
                        ("Network".into(), scope.network.clone()),
                        ("Environment".into(), scope.environment.clone()),
                        ("Instance".into(), scope.target.clone()),
                    ] }
                    pre { class: "ui-plain", "{text}" }
                    p { class: "ui-caption", "The command is audited. Output appears with the command and in the log stream." }
                }
            }
        }
    }
}

/// Move new standard output lines into the newest command's output.
pub(crate) fn attach(session: &mut ConsoleSession, page: &LogPage) {
    let Some(last) = session.history.last_mut() else {
        return;
    };
    for line in page.lines.iter().filter(|l| l.stream == Stream::Stdout) {
        if last.output.len() >= OUTPUT_LINES {
            break;
        }
        last.output.push(plain_line(&line.text));
    }
}
