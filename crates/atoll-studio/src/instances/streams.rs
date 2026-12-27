//! Log streaming (CL-044, PL-034) and the live console (CL-045) share a
//! single read of the copy's bounded log files. A paused stream
//! stops polling and keeps its cursor, so resuming continues at the same byte.

use atoll_client::Client;
use atoll_types::{
    ApiError, ErrorCode, GroupId, InstanceId, NetworkId, Plan, Timestamp,
    instances::{
        ConsoleCommand, ConsoleReceipt, InstanceLogs, LogCursor, LogFilter, LogLevel, LogPage,
        LogStream as Stream, console_command,
    },
};
use atoll_ui::{
    Alert, AlertTone, Button, ButtonVariant, Choice, CommandEntry, CommandState, Connection,
    ConsoleAction, ConsoleIntent, ConsolePane, ConsoleSession, ControlSize, Fragment, Glyph,
    LogBody, LogIntent, LogRecord, Modal, ModalKind, Scope, Select, TextField, Transcript,
    format_number, page::Trouble,
};
use dioxus::prelude::*;

use super::{Proposal, Replica, Review, ReviewPanel, Same, failure};
use crate::live;

mod log;
pub(super) use log::Lines;
use log::ServerLog;

/// Lines per request. A page with `more` set is followed immediately.
const PAGE: u32 = 200;
/// Largest download built from the loaded range.
const DOWNLOAD_BYTES: usize = 512 * 1024;
/// Output lines kept with one console command.
const OUTPUT_LINES: usize = 200;
/// Bound the session transcript as well as each command's output.
const HISTORY: usize = 25;
const SEND: &str = "instance.console.send";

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
    pub last_success: Option<Timestamp>,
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

// The cursor is a byte offset. When the producer does not supply an event
// time, identify the local receipt time explicitly in the entry details.
fn stamp() -> (i64, String, String) {
    #[cfg(target_arch = "wasm32")]
    {
        let now = js_sys::Date::new_0();
        (
            (now.get_time() / 1000.0) as i64,
            format!(
                "{:02}:{:02}:{:02}",
                now.get_hours(),
                now.get_minutes(),
                now.get_seconds()
            ),
            String::from(now.to_string()),
        )
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let now = atoll_types::Timestamp::now().into_jiff();
        (
            now.as_second(),
            now.strftime("%H:%M:%S").to_string(),
            now.to_string(),
        )
    }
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

// A timestamp alone might be part of the message. Recognize a tracing
// prefix only as a unit. Never split the body at an arbitrary colon.
fn tracing_line(text: &str) -> Option<(Timestamp, LogLevel, &str)> {
    let (time, rest) = text.split_once(char::is_whitespace)?;
    let (severity, body) = rest.trim_start().split_once(char::is_whitespace)?;
    let level = match severity {
        "TRACE" => LogLevel::Trace,
        "DEBUG" => LogLevel::Debug,
        "INFO" => LogLevel::Info,
        "WARN" | "WARNING" => LogLevel::Warn,
        "ERROR" => LogLevel::Error,
        _ => return None,
    };
    let body = body.trim_start();
    let message = match body.split_once(": ") {
        Some((target, message))
            if target.split("::").all(|part| {
                !part.is_empty() && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
            }) =>
        {
            message.trim_start()
        }
        _ => body,
    };
    (!message.is_empty()).then_some((time.parse().ok()?, level, message))
}

#[test]
fn ordinary_output_keeps_its_prefix_and_colons() {
    for line in [
        "INFO chat: hello",
        "2026-12-27T18:42:01Z Joined: two players",
        "12:04 INFO not tracing",
        "2026-12-27T18:42:01Z INFO module: ",
    ] {
        assert!(tracing_line(line).is_none());
    }
    let (_, level, text) =
        tracing_line("2026-12-27T18:42:01.310Z  WARN server::world: Île: waiting").unwrap();
    assert_eq!(level, LogLevel::Warn);
    assert_eq!(text, "Île: waiting");
}

/// Append one page to the receive window and advance the cursor.
pub(super) fn absorb(position: &mut Position, window: &mut Lines, page: &LogPage) {
    let (seconds, time, full) = stamp();
    if page.gap && position.cursor.is_some() {
        position.received += 1;
        window.push(
            LogRecord {
                id: position.received,
                unix_seconds: seconds,
                time: time.clone(),
                timestamp: format!("Received {full}"),
                body: LogBody::Gap {
                    through: "the oldest retained line".into(),
                },
            },
            0,
        );
    }
    position.gap |= page.gap;
    position.redacted |= page.redacted;
    for line in &page.lines {
        position.received += 1;
        let message = plain_line(&line.text);
        let parsed = tracing_line(message.as_str());
        let severity = parsed.map(|(_, level, _)| level).or(line.level);
        let source = match (line.stream, severity) {
            (Stream::Stdout, Some(l @ (LogLevel::Trace | LogLevel::Debug))) => {
                format!("stdout · {}", l.as_str())
            }
            (Stream::Stdout, _) => "stdout".into(),
            (Stream::Stderr, _) => "stderr".into(),
        };
        let (unix_seconds, time, timestamp, skip) = match parsed {
            Some((at, _, body)) => (
                at.into_jiff().as_second(),
                super::history::clock(at),
                format!("{at} (received {full})"),
                message.as_str().len() - body.len(),
            ),
            None => (seconds, time.clone(), format!("Received {full}"), 0),
        };
        window.push(
            LogRecord {
                id: position.received,
                unix_seconds,
                time,
                timestamp,
                body: LogBody::Line {
                    level: level(severity),
                    source: Transcript::redacted([Fragment::Visible(&source)]),
                    message,
                },
            },
            skip,
        );
    }
    position.cursor = Some(page.next);
    position.last_success = Some(Timestamp::now());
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
    let page = client
        .read::<LogPage>("instance.logs", &input)
        .await?
        .output;
    if page.generation != generation {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            "This server restarted. Open the console again.",
        ));
    }
    Ok(page)
}

fn discard_output(code: ErrorCode) -> bool {
    matches!(
        code,
        ErrorCode::Unauthorized | ErrorCode::Forbidden | ErrorCode::NotFound | ErrorCode::Conflict
    )
}

#[component]
fn Poller(
    client: Signal<Client>,
    target: (NetworkId, GroupId, InstanceId, u64),
    min_level: Option<LogLevel>,
    contains: String,
    position: Signal<Position>,
    on_page: EventHandler<LogPage>,
    on_lost: EventHandler<String>,
) -> Element {
    let mut position = position;
    use_future(move || {
        let contains = contains.clone();
        async move {
            loop {
                live::wait_until_visible().await;
                if position.peek().follow == Follow::Paused {
                    live::wait(500).await;
                    continue;
                }
                let after = position.peek().cursor;
                let filter = LogFilter {
                    after,
                    limit: Some(PAGE),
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
                        if discard_output(error.code) {
                            on_lost.call(message);
                            return;
                        }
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
        div { class: "ui-row",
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
fn LogStream(
    client: Signal<Client>,
    target: (NetworkId, GroupId, InstanceId, u64),
    scope: Scope,
    session: Signal<ConsoleSession>,
    on_lost: EventHandler<String>,
) -> Element {
    let mut session = session;
    let mut feed = use_signal(Lines::default);
    let mut position = use_signal(Position::default);
    let mut min_level = use_signal(|| None::<LogLevel>);
    let mut contains = use_signal(String::new);
    let mut draft = use_signal(String::new);
    let mut epoch = use_signal(|| 0u64);
    let mut retry = use_signal(|| 0u64);
    let mut export = use_signal(|| None::<(String, usize)>);
    let mut details = use_signal(|| None::<std::rc::Rc<LogRecord>>);
    let mut restart = move || {
        feed.set(Lines::default());
        position.set(Position::default());
        epoch += 1;
    };
    let mut apply_filter = restart;
    let level_value = min_level().map_or("", LogLevel::as_str);
    let invalid = LogFilter {
        contains: Some(draft()),
        ..LogFilter::default()
    }
    .validate()
    .err()
    .map(str::to_owned);
    let limited = min_level().is_some() || !contains().is_empty();
    rsx! {
        for attempt in [retry()] {
            Poller { key: "{epoch}-{attempt}", client, target, min_level: min_level(), contains: contains(), position, on_lost,
                on_page: move |page: LogPage| {
                    // The first page is a tail of earlier output, never a reply.
                    if position.peek().cursor.is_some() && !page.lines.is_empty() {
                        attach(&mut session.write(), &page);
                    }
                    absorb(&mut position.write(), &mut feed.write(), &page);
                } }
        }
        if let Follow::Reconnecting(message) = &position.read().follow {
            if let Some(at)=position.read().last_success {
                live::RefreshNotice {last_success:at,on_retry:move |_|retry+=1}
            } else {
                Trouble { title: "Can’t load the log", body: message.clone(), on_retry: move |_| retry += 1 }
            }
        }
        if position.read().gap {
            p { role: "status", "Some earlier lines are no longer available." }
        }
        for revision in [epoch()] {
            ServerLog { key: "{revision}", scope: scope.clone(), feed, limited, paused:position.read().follow == Follow::Paused,
                on_intent: move |intent| match intent {
                    LogIntent::ReviewExport(_, records) => export.set(Some(export_text(&records))),
                    LogIntent::Details(_, record) => details.set(Some(record)),
                    LogIntent::Earlier(..) => {}
                },
                p { "Limit which lines the server sends to the log and command history." }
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
                    Button { label: "Apply filter", icon: Glyph::Search, disabled: invalid.is_some() || draft() == contains(),
                        on_press: move |_| { contains.set(draft()); apply_filter(); } }
                }
            }
        }
        if let Some(record) = details() {
            Modal { id: "instance-log-details", title: "Log entry", on_dismiss: move |_| details.set(None),
                p { "{record.timestamp}" }
                match &record.body {
                    LogBody::Gap { through } => rsx! { p { "Earlier lines are missing through {through}." } },
                    LogBody::Line { source, message, level } => rsx! {
                        p { "{level:?} · {source.as_str()}" }
                        pre { class: "ui-plain", "{message.as_str()}" }
                    }
                }
            }
        }
        if let Some((text, count)) = export() {
            LogExport { client, target, name: scope.target, text, count, on_lost,
                on_dismiss: move |_| export.set(None) }
        }
    }
}

/// A frozen page can outlive a permission. Check the same copy again before
/// constructing a link to the exact redacted range selected for download.
#[component]
fn LogExport(
    client: Signal<Client>,
    target: (NetworkId, GroupId, InstanceId, u64),
    name: String,
    text: String,
    count: usize,
    on_lost: EventHandler<String>,
    on_dismiss: EventHandler<()>,
) -> Element {
    let mut allowed = use_resource(move || async move {
        let filter = LogFilter {
            limit: Some(1),
            ..LogFilter::default()
        };
        match fetch(&client(), target, filter).await {
            Ok(_) => Ok(()),
            Err(error) => {
                let message = failure(&error);
                if discard_output(error.code) {
                    on_lost.call(message.clone());
                }
                Err(message)
            }
        }
    });
    let check = allowed.read().clone();
    let (_, _, instance_id, generation) = target;
    rsx! {
        Modal { id: "instance-log-export", title: "Download log range", kind: ModalKind::Confirmation, on_dismiss,
            actions: rsx! {
                if matches!(&check, Some(Ok(()))) {
                    a { class: "ui-button", "data-variant": "primary", href: data_url(&text),
                        download: "instance-{instance_id}-generation-{generation}.log", "Download {format_number(count)} lines" }
                }
            },
            p { "Download the newest {format_number(count)} selected lines from {name}, up to 512 KiB. Private values stay masked." }
            match check {
                None => rsx! { p { role: "status", "Checking access…" } },
                Some(Err(message)) => rsx! {
                    Trouble { title: "Couldn’t check access", body: message, on_retry: move |_| allowed.restart() }
                },
                Some(Ok(())) => rsx! {},
            }
        }
    }
}

/// Exact, read-only commands that run without a separate review.
pub(crate) const DIRECT: [&str; 4] = ["list", "tps", "help", "version"];

/// Drop the entire scoped view, including paused snapshots, history and
/// download dialogs, if the log reader loses access during a request.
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
    let mut lost = use_signal(|| None::<String>);
    if let Some(message) = lost() {
        return rsx! {
            Trouble { title: "Console unavailable", body: message, on_retry: move |_| lost.set(None) }
        };
    }
    let target = (network, group_id, replica.base.id, replica.generation);
    let key = format!("{target:?}-{can_run}-{scope:?}");
    let view = rsx! {
        SessionView { key: "{key}", client, target, group, scope, can_run,
            running: replica.running(), stopped: replica.base.phase.terminal(),
            connected, on_lost: move |message| lost.set(Some(message)) }
    };
    rsx! { {view} }
}

fn remember(session: &mut ConsoleSession, command: &str) -> u64 {
    let id = session.history.last().map_or(1, |row| row.id + 1);
    if session.history.len() >= HISTORY {
        session.history.remove(0);
    }
    session.history.push(CommandEntry {
        id,
        timestamp: stamp().1,
        command: Transcript::redacted([Fragment::Visible(command)]),
        output: vec![],
        state: CommandState::Submitted,
    });
    session.draft.clear();
    id
}

fn command_for(target: (NetworkId, GroupId, InstanceId, u64), command: String) -> ConsoleCommand {
    let (network_id, group_id, instance_id, generation) = target;
    ConsoleCommand {
        network_id,
        group_id,
        instance_id,
        generation,
        command,
    }
}

/// Only the exact four read-only commands bypass interactive review. For all
/// other commands the approving click must carry the plan already on screen.
async fn deliver(
    client: Client,
    input: ConsoleCommand,
    reviewed: Option<Plan>,
) -> Result<ConsoleReceipt, ApiError> {
    let plan = match reviewed {
        Some(plan) => plan,
        None if DIRECT.contains(&input.command.as_str()) => client.plan(SEND, &input).await?,
        None => {
            return Err(ApiError::new(
                ErrorCode::InvalidInput,
                "Review this command before sending it.",
            ));
        }
    };
    Ok(client
        .confirm(&plan.digest)
        .apply::<ConsoleReceipt>(SEND, &input, plan.plan_id, None)
        .await?
        .output)
}

#[component]
fn SessionView(
    client: Signal<Client>,
    target: (NetworkId, GroupId, InstanceId, u64),
    group: String,
    scope: Scope,
    can_run: bool,
    running: bool,
    stopped: bool,
    connected: bool,
    on_lost: EventHandler<String>,
) -> Element {
    let mut session = use_signal(|| ConsoleSession {
        id: target.3,
        scope: scope.clone(),
        group: group.clone(),
        draft: String::new(),
        history: vec![],
    });
    let mut pending = use_signal(|| false);
    let mut review = use_signal(|| None::<String>);
    let mut error = use_signal(|| None::<String>);
    let mut history = use_signal(|| false);
    let available = running && connected && can_run && session.read().scope == scope;
    let submit = use_callback(move |(command, reviewed): (String, Option<Plan>)| {
        if !available || *pending.peek() {
            return;
        }
        pending.set(true);
        review.set(None);
        error.set(None);
        let id = remember(&mut session.write(), &command);
        spawn(async move {
            let result = deliver(client(), command_for(target, command), reviewed).await;
            let mut state = session.write();
            if let Some(entry) = state.history.iter_mut().find(|row| row.id == id) {
                let message = match result {
                    Ok(receipt) => {
                        entry.state = CommandState::Completed;
                        format!("Queued for delivery as command {}", receipt.sequence)
                    }
                    Err(problem) => {
                        // Delivery can succeed even when its receipt is lost.
                        // Do not encourage sending the same command twice.
                        let message = if matches!(
                            problem.code,
                            ErrorCode::Unavailable | ErrorCode::Internal
                        ) {
                            "Atoll couldn’t confirm delivery. Check the log before sending the command again.".to_owned()
                        } else {
                            entry.state = CommandState::Failed;
                            failure(&problem)
                        };
                        error.set(Some(message.clone()));
                        message
                    }
                };
                entry
                    .output
                    .push(Transcript::redacted([Fragment::Visible(&message)]));
            }
            pending.set(false);
        });
    });
    let connection = if connected {
        Connection::Connected
    } else {
        Connection::Reconnecting {
            last_updated: live::now(),
        }
    };
    let active = available.then(|| scope.clone());
    let sent = session
        .read()
        .history
        .last()
        .is_some_and(|entry| entry.state == CommandState::Completed);
    let command_scope = scope.clone();
    rsx! {
        div { class: "server-console",
            LogStream { client, target, scope: scope.clone(), session, on_lost }
            if stopped {
                p { class: "ui-caption", "This server is stopped. You can still read its saved log." }
            } else if !running {
                p { class: "ui-caption", "You can send commands once the server is ready." }
            } else if !can_run {
                p { class: "ui-caption", "Read only. Running commands requires console access." }
            } else {
                if let Some(message) = error() {
                    Alert { tone: AlertTone::Danger, title: "Check the command", body: message }
                }
                div { class: "server-commands", "data-history": "{history}",
                    ConsolePane { id: "instance-console", session: session(), active_scope: active, connection, can_run,
                        pending: pending(), direct_commands: DIRECT.map(String::from).to_vec(),
                        on_intent: move |intent: ConsoleIntent| {
                            if !available || *pending.peek() || review.peek().is_some()
                                || intent.session != target.3 || intent.scope != command_scope {
                                return;
                            }
                            if intent.action == ConsoleAction::Edit {
                                session.write().draft = intent.text;
                                error.set(None);
                                return;
                            }
                            if intent.text != session.peek().draft {
                                return;
                            }
                            match console_command(&intent.text) {
                                Err(problem) => error.set(Some(problem.to_string())),
                                Ok(line) if intent.action == ConsoleAction::Run && DIRECT.contains(&intent.text.as_str()) => {
                                    submit.call((line.to_owned(), None));
                                }
                                Ok(line) => review.set(Some(line.to_owned())),
                            }
                        } }
                }
                div { class: "ui-row",
                    if !session.read().history.is_empty() {
                        Button { label: if history() { "Hide command history" } else { "Show command history" },
                            variant: ButtonVariant::Quiet, pressed: history(), on_press: move |_| history.toggle() }
                    }
                    if sent && error().is_none() {
                        span { class: "ui-caption", role: "status", "Command queued. Watch the log for the reply." }
                    }
                }
                if let Some(command) = review() {
                    CommandReview { client, scope, target, command: command.clone(), connected: available,
                        on_dismiss: move |_| review.set(None),
                        on_confirm: move |plan| submit.call((command.clone(), Some(plan))) }
                }
            }
        }
    }
}

#[component]
fn CommandReview(
    client: Signal<Client>,
    scope: Scope,
    target: (NetworkId, GroupId, InstanceId, u64),
    command: String,
    connected: bool,
    on_confirm: EventHandler<Plan>,
    on_dismiss: EventHandler<()>,
) -> Element {
    let input = command_for(target, command.clone());
    let proposal = Proposal {
        title: format!("Run command on {}", scope.target),
        operation: SEND,
        input: serde_json::json!(&input),
        scope,
        destructive: true,
    };
    let mut review = use_signal(|| Review::Planning);
    use_future(move || {
        let input = input.clone();
        async move {
            review.set(match client().plan(SEND, &input).await {
                Ok(plan) => Review::Ready(Same(plan)),
                Err(problem) => Review::Failed {
                    plan: None,
                    message: failure(&problem),
                },
            });
        }
    });
    rsx! {
        ReviewPanel { proposal, review: review(), connected, on_confirm, on_dismiss,
            sentences:vec!["Atoll will record this action and send the following command. You can’t take it back.".into(),command]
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

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn disruptive_commands_cannot_be_submitted_without_a_reviewed_plan() {
        let client = Client::new("http://127.0.0.1:9").unwrap();
        let target = (
            NetworkId::generate(),
            GroupId::generate(),
            InstanceId::generate(),
            5,
        );
        for line in ["stop", "list extra", "help\nstop", "/list"] {
            let result = deliver(client.clone(), command_for(target, line.to_owned()), None).await;
            assert_eq!(result.unwrap_err().code, ErrorCode::InvalidInput);
        }
    }

    #[test]
    fn permission_loss_clears_the_log_but_a_temporary_failure_keeps_the_position() {
        for code in [
            ErrorCode::Unauthorized,
            ErrorCode::Forbidden,
            ErrorCode::NotFound,
            ErrorCode::Conflict,
        ] {
            assert!(discard_output(code));
        }
        for code in [ErrorCode::RateLimited, ErrorCode::Unavailable] {
            assert!(!discard_output(code));
        }
    }

    #[test]
    fn past_commands_are_bounded_and_keep_their_order_as_old_rows_expire() {
        let mut session = ConsoleSession {
            id: 2,
            scope: Scope {
                network: "Island".into(),
                environment: "Test".into(),
                target: "Lobby 1".into(),
            },
            group: "Lobby".into(),
            draft: "list".into(),
            history: vec![],
        };
        for turn in 1..=HISTORY + 2 {
            assert_eq!(remember(&mut session, &format!("say {turn}")), turn as u64);
        }
        assert!(session.draft.is_empty());
        assert_eq!(session.history.len(), HISTORY);
        assert_eq!(session.history[0].command.as_str(), "say 3");
        assert_eq!(session.history.last().unwrap().id, (HISTORY + 2) as u64);
    }
}
