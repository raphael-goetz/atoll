use super::*;
use crate::{Choice, Select};
use std::collections::{BTreeSet, VecDeque};
use std::rc::Rc;

const WINDOW: usize = 5_000;
const PAGE: usize = 100;

/// A written severity is always rendered alongside color.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LogLevel {
    /// Routine information.
    Info,
    /// Degraded service.
    Warning,
    /// Failed operation.
    Error,
}

impl LogLevel {
    fn label(self) -> &'static str {
        match self {
            Self::Info => "Info",
            Self::Warning => "Warning",
            Self::Error => "Error",
        }
    }
}

/// One display-safe, stable row or a bounded gap in the stream.
#[derive(Clone, PartialEq, Eq)]
pub struct LogRecord {
    /// Increasing sequence in this stream, independent of display time.
    pub id: u64,
    /// Used for relative ranges ending at the latest record.
    pub unix_seconds: i64,
    /// Compact localized time, with the zone supplied by the viewer.
    pub time: String,
    /// Full time and date, including zone, for inspection and export review.
    pub timestamp: String,
    /// The line or interruption.
    pub body: LogBody,
}

/// Gaps are retained even when filtering by severity.
#[derive(Clone, PartialEq, Eq)]
pub enum LogBody {
    /// An ordinary transcript line.
    Line {
        /// Severity.
        level: LogLevel,
        /// A producer identifier approved for display.
        source: Transcript,
        /// Preclassified text.
        message: Transcript,
    },
    /// A loss starting at the record timestamp.
    Gap {
        /// End of the missing interval, including time zone.
        through: String,
    },
}

impl LogRecord {
    fn plain_text(&self) -> String {
        match &self.body {
            LogBody::Gap { through } => format!("Missing records · {} – {through}", self.timestamp),
            LogBody::Line {
                level,
                source,
                message,
            } => format!(
                "{}  {}  {}  {}",
                self.timestamp,
                level.label(),
                source.as_str(),
                chat::plain(message.as_str())
            ),
        }
    }
}

/// Bounded, append-only receive window. Supply it as a signal to [LogViewer].
/// Start a fresh window and viewer ID when changing stream or authorization.
/// The owner cancels its network subscription on changes and on unmount.
#[derive(Clone, PartialEq, Eq)]
pub struct LogWindow {
    scope: Scope,
    received: u64,
    records: VecDeque<Rc<LogRecord>>,
}

impl LogWindow {
    /// Bind an empty window to a stream's authorized target.
    pub fn new(scope: Scope) -> Self {
        Self {
            scope,
            received: 0,
            records: VecDeque::new(),
        }
    }

    /// Reject stale/replayed records. Drop the oldest item at capacity.
    pub fn push(&mut self, record: LogRecord) -> bool {
        if self.records.back().is_some_and(|last| last.id >= record.id) {
            return false;
        }
        if self.records.len() == WINDOW {
            self.records.pop_front();
        }
        self.records.push_back(Rc::new(record));
        self.received = self.received.saturating_add(1);
        true
    }

    /// Number of arrivals since a prior snapshot of this stream, including evicted rows.
    pub fn pending_since(&self, frozen: &Self) -> u64 {
        self.received.saturating_sub(frozen.received)
    }
}

/// Owner-provided actions. No export may begin before review and reauthorization.
#[derive(Clone, PartialEq, Eq)]
pub enum LogIntent {
    /// Inspect a particular result without changing the list anchor.
    Details(Scope, Rc<LogRecord>),
    /// Show the exact records, scope and time bounds for confirmation.
    ReviewExport(Scope, Vec<Rc<LogRecord>>),
    /// Request the history page preceding this sequence.
    Earlier(Scope, u64),
}

#[derive(Default, Clone, PartialEq)]
struct Filters {
    level: String,
    source: String,
    seconds: i64,
}

impl Filters {
    fn accepts(&self, record: &LogRecord, latest: i64, query: &str) -> bool {
        if self.seconds > 0 && latest.saturating_sub(record.unix_seconds) > self.seconds {
            return false;
        }
        match &record.body {
            LogBody::Gap { .. } => true,
            LogBody::Line {
                source,
                level,
                message,
            } => {
                (self.level.is_empty() || self.level == level.label())
                    && (self.source.is_empty() || self.source == source.as_str())
                    && (query.is_empty() || chat::plain(message.as_str()).contains(query))
            }
        }
    }
}

#[component]
fn LogLine(id: String, record: Rc<LogRecord>, query: String, current: bool) -> Element {
    match &record.body {
        LogBody::Gap { through } => rsx! {
            p { class: "ui-log-gap", id, "Missing records · {record.timestamp} – {through}" }
        },
        LogBody::Line {
            level,
            source,
            message,
        } => rsx! {
            div { class: "ui-log-line", id, "data-match": "{current}",
                time { title: "{record.timestamp}", "{record.time}" }
                span { class: "ui-log-level", "data-level": level.label(), "{level:?}" }
                span { class: "ui-log-source", "{source.as_str()}" }
                span { class: "ui-log-message", {chat::formatted(message.as_str(), &query)} }
            }
        },
    }
}

/// A scoped log view. Supply a live receive signal for 100 ms browser batches.
/// The initial page is rendered synchronously on both targets. A paused view
/// retains its snapshot even when the receive window rolls over.
#[component]
pub fn LogViewer(
    id: String,
    scope: Scope,
    zone: String,
    feed: ReadSignal<LogWindow>,
    connection: Connection,
    #[props(default)] can_export: bool,
    #[props(default)] has_earlier: bool,
    #[props(default)] start_paused: bool,
    #[props(default)] text_view: bool,
    #[props(default)] initial_query: String,
    on_intent: EventHandler<LogIntent>,
) -> Element {
    let key = format!("{id}:{scope:?}");
    let view = rsx! {
        Stream {
            key: "{key}", id, scope, zone, feed, connection, can_export, has_earlier,
            start_paused, text_view, initial_query, on_intent,
        }
    };
    rsx! { {view} }
}

#[component]
fn Stream(
    id: String,
    scope: Scope,
    zone: String,
    feed: ReadSignal<LogWindow>,
    connection: Connection,
    can_export: bool,
    has_earlier: bool,
    start_paused: bool,
    text_view: bool,
    initial_query: String,
    on_intent: EventHandler<LogIntent>,
) -> Element {
    let mut tools = use_tools(false, &initial_query);
    let mut paused = use_signal(|| start_paused || text_view || !initial_query.is_empty());
    let mut text = use_signal(|| text_view);
    let mut filters = use_signal(Filters::default);
    let mut snapshot = use_signal(|| {
        let input = feed.peek();
        if input.scope == scope {
            input.clone()
        } else {
            LogWindow::new(scope.clone())
        }
    });
    let mut incoming = use_signal(|| 0u64);
    #[cfg(target_arch = "wasm32")]
    use_future(move || async move {
        loop {
            gloo_timers::future::TimeoutFuture::new(100).await;
            let input = feed.peek();
            if input.scope != snapshot.peek().scope {
                continue;
            }
            let count = input.pending_since(&snapshot.peek());
            if !*paused.peek() && count > 0 {
                snapshot.set(input.clone());
            } else if count != *incoming.peek() {
                incoming.set(count);
            }
        }
    });
    let query = (tools.query)();
    let filter = filters.read();
    let visible = snapshot.read();
    let latest = visible.records.back().map_or(0, |row| row.unix_seconds);
    let mut sources = BTreeSet::new();
    // Keep an active selection visible when its last record rolls out.
    if !filter.source.is_empty() {
        sources.insert(filter.source.as_str());
    }
    let mut rows = Vec::new();
    let mut hits = Vec::new();
    for row in &visible.records {
        if let LogBody::Line { source, .. } = &row.body {
            sources.insert(source.as_str());
        }
        if filter.accepts(row, latest, &query) {
            if !query.is_empty() && matches!(row.body, LogBody::Line { .. }) {
                hits.push(rows.len());
            }
            rows.push(row.clone());
        }
    }
    let count = rows.len();
    let found = hits.get(tools.index(hits.len())).copied();
    let result_id = found.map(|i| format!("{id}-row-{}", rows[i].id));
    let pages = count.div_ceil(PAGE).max(1);
    let result_page = found.map_or(0, |index| (count - 1 - index) / PAGE);
    let mut page = use_signal(|| result_page);
    let current = page().min(pages - 1);
    let end = count.saturating_sub(current * PAGE);
    let start = end.saturating_sub(PAGE);
    let slice = &rows[start..end];
    let body_id = format!("{id}-records");
    use_effect(use_reactive(
        (&query, &found, &result_page, &*filter),
        move |(query, _, result_page, _)| {
            if !query.is_empty() {
                paused.set(true);
                page.set(result_page);
            }
        },
    ));
    // Reveal only after the requested page is in the DOM.
    let on_page = found.is_some_and(|index| (start..end).contains(&index));
    use_effect(use_reactive(
        (&result_id, &on_page, &query),
        |(target, on_page, _)| {
            if let (Some(row), true) = (target, on_page) {
                reveal(&row);
            }
        },
    ));
    let plain = slice
        .iter()
        .map(|row| row.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    let jump = move |_| {
        if feed.peek().scope == snapshot.peek().scope {
            snapshot.set(feed.peek().clone());
            incoming.set(0);
            paused.set(false);
            page.set(0);
            text.set(false);
            tools.query.set(String::new());
            tools.cursor.set(0);
        }
    };
    let export = {
        let scope = scope.clone();
        let data = rows.clone();
        move || {
            if can_export && !data.is_empty() {
                paused.set(true);
                on_intent.call(LogIntent::ReviewExport(scope.clone(), data.clone()));
            }
        }
    };
    let selected = found
        .filter(|_| on_page)
        .and_then(|i| rows.get(i))
        .or_else(|| slice.last())
        .cloned();
    let pause = move |_| paused.set(true);
    let (mut commands, feedback) = use_text_actions(tools, hits.len(), plain, "Copy page");
    commands.extend(follow_actions(paused(), pause, jump));
    commands.push(
        ToolbarAction::new("Export", Tertiary, export)
            .icon(Glyph::Download)
            .disabled(!can_export || rows.is_empty()),
    );
    let mut history = vec![
        ToolbarAction::new("Previous", Primary, move || {
            paused.set(true);
            page.set(current + 1);
        })
        .icon_only(Glyph::ChevronRight)
        .id(format!("{id}-previous"))
        .disabled(current + 1 >= pages),
        ToolbarAction::new("Next", Primary, move || {
            paused.set(true);
            page.set(current.saturating_sub(1));
        })
        .icon_only(Glyph::ChevronRight)
        .disabled(current == 0),
        ToolbarAction::new("Text view", Secondary, move || {
            paused.set(true);
            text.toggle();
        })
        .pressed(text()),
    ];
    if has_earlier && let Some(first) = visible.records.front() {
        let scope = scope.clone();
        let before = first.id;
        history.push(ToolbarAction::new(
            "Earlier history",
            Secondary,
            move || {
                paused.set(true);
                on_intent.call(LogIntent::Earlier(scope.clone(), before));
            },
        ));
    }
    if let Some(row) = selected {
        let scope = scope.clone();
        history.push(ToolbarAction::new(
            format!("Details for record {}", row.id),
            Tertiary,
            move || {
                paused.set(true);
                on_intent.call(LogIntent::Details(scope.clone(), row.clone()));
            },
        ));
    }
    rsx! {
        PaneFrame {
            title: "Live logs", label: "Live logs · {scope.target}",
            actions: rsx! {
                ConnectionStatus { connection: connection.clone() }
                span { class: "ui-pane-meta", "{scope.network} · {scope.environment} · {scope.target} · {zone}" }
            },
            div { class: "ui-pane-bar ui-pane-filters",
                Select {
                    id: "{id}-level", label: "Level", value: filter.level.clone(), size: ControlSize::Small,
                    options: std::iter::once(Choice::new("", "All levels"))
                        .chain([LogLevel::Info, LogLevel::Warning, LogLevel::Error].map(|level|
                            Choice::new(level.label(), level.label())))
                        .collect::<Vec<_>>(),
                    on_select: move |value| {
                        filters.write().level = value;
                        tools.cursor.set(0);
                        page.set(0);
                    },
                }
                Select {
                    id: "{id}-source", label: "Source", value: filter.source.clone(), size: ControlSize::Small,
                    options: std::iter::once(Choice::new("", "All sources"))
                        .chain(sources.into_iter().filter(|s| !s.is_empty()).map(|s| Choice::new(s, s)))
                        .collect::<Vec<_>>(),
                    on_select: move |value| {
                        filters.write().source = value;
                        tools.cursor.set(0);
                        page.set(0);
                    },
                }
                Select {
                    id: "{id}-time-range", label: "Time range", value: "{filter.seconds}", size: ControlSize::Small,
                    options: vec![
                        Choice::new("0", "Retained history"),
                        Choice::new("300", "Last 5 minutes"),
                        Choice::new("3600", "Last hour"),
                    ],
                    on_select: move |value: String| {
                        filters.write().seconds = value.parse().unwrap_or_default();
                        tools.cursor.set(0);
                        page.set(0);
                    },
                }
                Toolbar { label: "Log controls", subject: "{scope.target} logs", actions: commands,
                    FindText { tools, count: hits.len() }
                }
                {feedback}
                if !can_export { span { class: "ui-pane-meta", "Export requires separate permission." } }
            }
            Terminal {
                id: body_id, label: "Log records · {zone}", paused: paused(), wrap: (tools.wrap)(),
                incoming: incoming(), on_pause: pause, on_jump: jump,
                if visible.records.is_empty() {
                    if connection.is_connected() { "Waiting for records" } else { "Waiting for connection" }
                } else if rows.is_empty() || (!query.is_empty() && hits.is_empty()) {
                    "No matching records"
                }
                if text() {
                    pre { class: "ui-plain",
                        for (i, row) in slice.iter().enumerate() {
                            span { key: "{row.id}", id: "{id}-row-{row.id}", "data-match": "{found == Some(start+i)}",
                                if i > 0 { "\n" }
                                {highlighted(&row.plain_text(), &query)}
                            }
                        }
                    }
                } else {
                    for (i, row) in slice.iter().enumerate() {
                        LogLine { key: "{row.id}", id: "{id}-row-{row.id}", record: row.clone(),
                            query: query.clone(), current: found == Some(start+i) }
                    }
                }
            }
            footer { class: "ui-pane-foot ui-log-history",
                Toolbar { label: "{scope.target} log history", actions: history,
                    span { class: "ui-pane-meta", "Page {pages - current} of {pages}" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: u64) -> LogRecord {
        LogRecord {
            id,
            unix_seconds: id as i64,
            time: "12:04".into(),
            timestamp: "12:04 UTC".into(),
            body: LogBody::Line {
                source: Transcript::redacted([Fragment::Visible("Lobby")]),
                level: LogLevel::Info,
                message: Transcript::redacted([
                    Fragment::Visible("\u{1b}[3m<tag>"),
                    Fragment::Protected,
                ]),
            },
        }
    }

    #[test]
    fn paused_snapshot_outlives_the_receive_window() {
        let scope = Scope {
            network: "Driftwood".into(),
            environment: "Preview".into(),
            target: "Lobby".into(),
        };
        let mut input = LogWindow::new(scope);
        assert!(input.push(record(1)));
        assert!(!input.push(record(1)));
        let snapshot = input.clone();
        for n in 2..=5_010 {
            assert!(input.push(record(n)));
        }
        assert_eq!(input.records.len(), WINDOW);
        assert_eq!(input.pending_since(&snapshot), 5009);
        assert_eq!(snapshot.records[0].id, 1);
        assert_eq!(input.records[0].id, 11);
    }

    #[test]
    fn search_and_copy_share_redacted_inert_text() {
        let row = record(1);
        assert!(row.plain_text().ends_with("␛[3m<tag>[redacted]"));
        let filters = Filters {
            seconds: 300,
            ..Filters::default()
        };
        assert!(filters.accepts(&row, 301, "[redacted]"));
        assert!(!filters.accepts(&row, 302, ""));
    }

    #[test]
    fn search_and_copy_ignore_color_markers_only_in_server_output() {
        let mut row = record(1);
        row.body = LogBody::Line {
            source: Transcript::redacted([Fragment::Visible("§aSource")]),
            level: LogLevel::Info,
            message: Transcript::redacted([Fragment::Visible("§aLo§bbby§r ready")]),
        };
        assert!(Filters::default().accepts(&row, 1, "Lobby ready"));
        assert!(!Filters::default().accepts(&row, 1, "§a"));
        assert!(row.plain_text().ends_with("§aSource  Lobby ready"));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn initial_search_opens_the_page_that_contains_the_first_hit() {
        let mut dom = VirtualDom::new(|| {
            let scope = Scope {
                network: "Driftwood".into(),
                environment: "Preview".into(),
                target: "Lobby".into(),
            };
            let mut feed = LogWindow::new(scope.clone());
            for id in 1..=101 {
                feed.push(record(id));
            }
            rsx! {
                LogViewer { id: "history", scope, zone: "UTC", feed, initial_query: "redacted",
                    connection: Connection::Connected, on_intent: |_| {} }
            }
        });
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        assert!(html.contains("Page 1 of 2") && html.contains("1 of 101"));
        assert!(html.contains("id=\"history-row-1\"") && html.contains("<mark>redacted</mark>"));
        assert!(!html.contains("id=\"history-row-101\""));
    }
}
