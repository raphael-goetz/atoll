//! Compact view of the current copy's authorized log. Keep the masked line
//! intact for inspection and export, even when the row omits its prefix.
use std::{
    collections::{BTreeSet, VecDeque},
    rc::Rc,
};

use atoll_ui::{
    Button, ButtonVariant, Choice, ControlSize, Glyph, LogBody, LogIntent, LogLevel, LogRecord,
    PaneFrame, Scope, Select, use_copy,
};
use dioxus::prelude::*;

const RETAIN: usize = 5_000;
const PAGE: usize = 100;

#[derive(Clone, PartialEq)]
struct Entry {
    record: Rc<LogRecord>,
    // UTF-8 byte boundary found before storing the row.
    skip: usize,
}

impl Entry {
    fn plain(&self) -> String {
        let stamp = &self.record.timestamp;
        match &self.record.body {
            LogBody::Gap { through } => format!("{stamp}  Missing records through {through}"),
            LogBody::Line {
                source,
                level,
                message,
            } => format!(
                "{stamp}  {level:?}  {}  {}",
                source.as_str(),
                message.as_str()
            ),
        }
    }

    fn matches(&self, filter: &Filters, latest: i64) -> bool {
        match &self.record.body {
            // A gap is never a search result, but remains visible.
            LogBody::Gap { .. } => true,
            LogBody::Line {
                level,
                source,
                message,
            } => {
                (filter.seconds == 0
                    || latest.saturating_sub(self.record.unix_seconds) <= filter.seconds)
                    && (filter.level.is_empty() || filter.level == severity(*level))
                    && (filter.source.is_empty() || filter.source == source.as_str())
                    && message.as_str().contains(&filter.query)
            }
        }
    }
}

fn severity(level: LogLevel) -> &'static str {
    match level {
        LogLevel::Info => "Info",
        LogLevel::Warning => "Warning",
        LogLevel::Error => "Error",
    }
}

// The parent keys the session by network, server, copy, generation and
// grants. Freezing the view pins only this bounded window, never raw bytes.
#[derive(Clone, Default, PartialEq)]
pub(in crate::instances) struct Lines(VecDeque<Entry>);

impl Lines {
    pub(super) fn push(&mut self, record: LogRecord, skip: usize) {
        if self
            .0
            .back()
            .is_some_and(|last| last.record.id >= record.id)
        {
            return;
        }
        if self.0.len() == RETAIN {
            self.0.pop_front();
        }
        self.0.push_back(Entry {
            record: Rc::new(record),
            skip,
        });
    }

    fn latest(&self) -> u64 {
        self.0.back().map_or(0, |row| row.record.id)
    }
}

#[derive(Default, PartialEq)]
struct Filters {
    level: String,
    source: String,
    seconds: i64,
    query: String,
}

fn highlight(text: &str, query: &str) -> Element {
    if query.is_empty() || !text.contains(query) {
        return rsx! { "{text}" };
    }
    rsx! {
        for (i, part) in text.split(query).enumerate() {
            if i != 0 { mark { "{query}" } }
            "{part}"
        }
    }
}

/// Which panes need to cut this message: a "wide" one is long everywhere, a
/// "narrow" one only on a phone. The whole text stays in the page, so the
/// search, a selection and Copy never lose the end.
fn long(message: &str) -> Option<&'static str> {
    let lines = message.trim_end().lines().count();
    let length = message.chars().count();
    if lines > 3 || length > 300 {
        Some("wide")
    } else if length > 110 {
        Some("narrow")
    } else {
        None
    }
}

#[component]
fn Line(
    entry: Entry,
    query: String,
    current: bool,
    plain: bool,
    on_open: EventHandler<Rc<LogRecord>>,
) -> Element {
    let record = &entry.record;
    let inspect = record.clone();
    let mut whole = use_signal(|| false);
    let message = match &record.body {
        LogBody::Line { message, .. } => &message.as_str()[entry.skip..],
        LogBody::Gap { .. } => "",
    };
    // A hit must be visible, wherever it stands in the message.
    let found = !query.is_empty() && message.contains(&query);
    let plain = plain || (entry.skip > 0 && !query.is_empty() && !found);
    let long = long(message).filter(|_| !plain && !found);
    rsx! {
        button { r#type:"button", class:"server-log-line", id:"server-log-line-{record.id}",
            "data-match":"{current}", "data-long":long.filter(|_| !whole()), aria_haspopup:"dialog", title:"{record.timestamp}",
            onclick:move |_| on_open.call(inspect.clone()),
            if plain {
                span { class:"server-log-plain", {highlight(&entry.plain(), &query)} }
            } else {
                time { "{record.time}" }
                match &record.body {
                    LogBody::Gap { through } => rsx! { span { "Missing records through {through}." } },
                    LogBody::Line { level, message, .. } => rsx! {
                        span {
                            if *level != LogLevel::Info {
                                strong { "data-level":severity(*level), "{severity(*level)} " }
                            }
                            {highlight(&message.as_str()[entry.skip..], &query)}
                        }
                    }
                }
            }
        }
        if let Some(long) = long {
            button { r#type:"button", class:"server-log-more", id:"server-log-more-{record.id}", "data-long":long,
                aria_expanded:"{whole}", aria_controls:"server-log-line-{record.id}",
                onclick:move |_| whole.toggle(),
                if whole() { "Show less" } else { "Show all" }
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
fn scroll_to(hit: Option<u64>) {
    let Some(document) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    let Some(view) = document.get_element_by_id("server-log-lines") else {
        return;
    };
    if let Some(id) = hit {
        if let Some(row) = document.get_element_by_id(&format!("server-log-line-{id}")) {
            let target = row.query_selector("mark").ok().flatten().unwrap_or(row);
            let bounds = target.get_bounding_client_rect();
            let frame = view.get_bounding_client_rect();
            view.set_scroll_top(
                view.scroll_top() + (bounds.top() - frame.top()) as i32 - view.client_height() / 3,
            );
            if bounds.left() < frame.left() || bounds.right() > frame.right() {
                view.set_scroll_left(view.scroll_left() + (bounds.left() - frame.left()) as i32);
            }
        }
    } else {
        view.set_scroll_top(view.scroll_height());
    }
}

#[component]
pub(super) fn ServerLog(
    scope: Scope,
    feed: ReadSignal<Lines>,
    limited: bool,
    paused: bool,
    on_intent: EventHandler<LogIntent>,
    children: Element,
) -> Element {
    let mut expanded = use_signal(|| false);
    let mut filters = use_signal(Filters::default);
    let mut frozen = use_signal(|| None::<Lines>);
    let mut plain = use_signal(|| false);
    let mut wrap = use_signal(|| true);
    let mut page = use_signal(|| 0_usize);
    let mut cursor = use_signal(|| 0_usize);
    let mut previous_top = use_signal(|| 0.0);
    let mut announce = use_signal(String::new);
    let mut freeze = move || {
        if frozen.peek().is_none() {
            frozen.set(Some(feed.peek().clone()));
        }
    };
    let filter = filters.read();
    let buffer = feed.read();
    let pinned = frozen.read();
    let lines = pinned.as_ref().unwrap_or(&buffer);
    let incoming = buffer.latest().saturating_sub(lines.latest());
    let latest = lines
        .0
        .iter()
        .map(|r| r.record.unix_seconds)
        .max()
        .unwrap_or(0);
    let mut sources = BTreeSet::new();
    if !filter.source.is_empty() {
        sources.insert(filter.source.as_str());
    }
    let mut hits = Vec::new();
    let mut rows = Vec::new();
    for row in &lines.0 {
        if let LogBody::Line { source, .. } = &row.record.body {
            sources.insert(source.as_str());
        }
        if row.matches(&filter, latest) {
            if !filter.query.is_empty() && matches!(row.record.body, LogBody::Line { .. }) {
                hits.push(rows.len());
            }
            rows.push(row);
        }
    }
    let count = hits.len();
    let index = cursor().min(count.saturating_sub(1));
    let current = hits.get(index).copied();
    let pages = rows.len().div_ceil(PAGE).max(1);
    let selected = page().min(pages - 1);
    let end = rows.len().saturating_sub(selected * PAGE);
    let start = end.saturating_sub(PAGE);
    let visible = &rows[start..end];
    let hit = current
        .filter(|i| (start..end).contains(i))
        .map(|i| rows[i].record.id);
    let frozen_view = pinned.is_some();
    #[cfg(target_arch = "wasm32")]
    use_effect(use_reactive(
        (&hit, &frozen_view, &lines.latest(), &filter.query, &wrap()),
        move |(hit, pinned, _, _, _)| {
            if !pinned || hit.is_some() {
                scroll_to(hit);
            }
        },
    ));
    let mut reset = move || {
        cursor.set(0);
        page.set(0);
    };
    let mut step = move |back: bool| {
        if count > 0 {
            let next = if back { index + count - 1 } else { index + 1 };
            cursor.set(next % count);
        }
    };
    let length = rows.len();
    use_effect(use_reactive((&current, &length), move |(current, len)| {
        if let Some(i) = current {
            page.set((len - 1 - i) / PAGE);
        }
    }));
    let inspect = use_callback({
        let scope = scope.clone();
        move |record| on_intent.call(LogIntent::Details(scope.clone(), record))
    });
    let download = if expanded() {
        rows.iter().map(|r| r.record.clone()).collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let (copy, feedback) = use_copy(if expanded() {
        visible
            .iter()
            .map(|row| row.plain())
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        String::new()
    });
    let active =
        limited || !filter.level.is_empty() || !filter.source.is_empty() || filter.seconds != 0;
    rsx! {
        div { class:"server-log", "data-filter":"{expanded}",
            PaneFrame { title:"Log", label:"Log for {scope.target}",
                div { class:"ui-row server-log-find",
                    label { class:"ui-pane-field",
                        "Find"
                        input { id:"server-log-find", r#type:"search",value:"{filter.query}",
                            oninput:move |event| {
                                let query = event.value();
                                if !query.is_empty() { freeze(); }
                                filters.write().query = query;
                                reset();
                            },
                            onkeydown:move |event| {
                                if event.key() == Key::Enter && !event.is_composing() && event.default_action_enabled() {
                                    event.prevent_default();
                                    step(event.modifiers().contains(Modifiers::SHIFT));
                                }
                            }
                        }
                    }
                    if !filter.query.is_empty() {
                        span { role:"status", class:"ui-caption",
                            if count == 0 { "No matches" } else { "{index + 1} of {count}" }
                        }
                        for (label,glyph,back) in [("Find previous",Glyph::ChevronUp,true),("Find next",Glyph::ChevronDown,false)] {
                            Button { label, icon:glyph, icon_only:true, disabled:count==0, size:ControlSize::Small,
                                on_press:move |_| step(back) }
                        }
                    }
                    Button { id:"server-log-filter", label: if paused {"Filter (paused)"} else if active {"Filter (on)"} else {"Filter"},
                        expanded:expanded(), controls:expanded().then(||"server-log-options".to_owned()), on_press:move |_|expanded.toggle() }
                }
                if expanded() {
                    div { id:"server-log-options",class:"server-log-options",
                        div { class:"ui-row",
                            Select { id:"server-log-level",label:"Level",size:ControlSize::Small,value:filter.level.clone(),
                                options:vec![Choice::new("","All levels"),Choice::new("Info","Info"),
                                    Choice::new("Warning","Warning"),Choice::new("Error","Error")],
                                on_select:move |value|{ filters.write().level=value;reset(); } }
                            Select { id:"server-log-source",label:"Source",size:ControlSize::Small,value:filter.source.clone(),
                                options:std::iter::once(Choice::new("","All sources")).chain(sources.into_iter().map(|s|Choice::new(s,s))).collect::<Vec<_>>(),
                                on_select:move |value|{ filters.write().source=value;reset(); } }
                            Select { id:"server-log-time",label:"Time range",size:ControlSize::Small,value:"{filter.seconds}",
                                options:vec![Choice::new("0","Retained history"),Choice::new("300","Last 5 minutes"),Choice::new("3600","Last hour")],
                                on_select:move |value:String|{ filters.write().seconds=value.parse().unwrap_or_default();reset(); } }
                        }
                        div { class:"ui-row",
                            if !frozen_view { Button { label:"Pause view",icon:Glyph::Pause,on_press:move |_|freeze() } }
                            Button { label:"Wrap",pressed:wrap(),on_press:move |_|wrap.toggle() }
                            Button { label:"Text view",pressed:plain(),on_press:move |_|{freeze();plain.toggle();} }
                            Button { label:"Copy page",disabled:visible.is_empty(),on_press:copy }
                            span { role:"status","{feedback}" }
                            if let Some(entry) = current.filter(|_|hit.is_some()).map(|i|rows[i]).or_else(||visible.last().copied()) {
                                {
                                    let record = entry.record.clone();
                                    rsx! { Button { label:"Details",on_press:move |_|inspect.call(record.clone()) } }
                                }
                            }
                            Button { label:"Export",disabled:download.is_empty(),
                                on_press:move |_| {freeze();on_intent.call(LogIntent::ReviewExport(scope.clone(),download.clone()));} }
                        }
                        {children}
                    }
                }
                div { id:"server-log-lines",class:"ui-pane-body server-log-lines", role:"log", tabindex:"0",
                    aria_label:"Server log in local time", aria_live:if frozen_view {"off"} else {"polite"},
                    "data-wrap":"{wrap}", onselectstart:move |_|freeze(),
                    onscroll:move |event| {
                        let top = event.scroll_top();
                        let bottom = top + f64::from(event.client_height());
                        if !frozen_view && top < *previous_top.peek() && bottom+1.0 < f64::from(event.scroll_height()) {
                            freeze();
                        }
                        previous_top.set(top);
                    },
                    if lines.0.is_empty() { span { class:"ui-caption","Waiting for output." } }
                    else if rows.is_empty() && filter.query.is_empty() { "No lines match this filter." }
                    for entry in visible {
                        Line { key:"{entry.record.id}",entry:(**entry).clone(),query:filter.query.clone(),
                            current:hit == Some(entry.record.id),plain:plain(),on_open:inspect }
                    }
                }
                if pages > 1 || frozen_view {
                    div { class:"ui-row server-log-nav",
                        if pages > 1 {
                            Button { label:"Previous",disabled:selected+1>=pages,on_press:move |_|{freeze();page.set(selected+1);} }
                            span { class:"ui-caption","Page {pages - selected} of {pages}" }
                            Button { label:"Next",disabled:selected==0,on_press:move |_|page.set(selected.saturating_sub(1)) }
                        }
                        if frozen_view {
                            span { class:"ui-caption","Paused · {incoming} new" }
                            Button { id:"server-log-follow",label:"Jump to latest",variant:ButtonVariant::Link,on_press:move |_| {
                                frozen.set(None); plain.set(false);filters.write().query.clear();reset();
                                announce.set(String::new());
                            } }
                            if expanded() {
                                Button { label:"Announce count",on_press:move |_|announce.set(format!("{incoming} new records")) }
                                span { class:"ui-sr-only",role:"status","{announce}" }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::super::{Position, absorb, export_text};
    use super::*;
    use crate::route_tests::interact;
    use atoll_types::instances::{LogCursor, LogLine, LogPage, LogStream};

    fn add(feed: &mut Lines, text: &str, gap: bool) {
        let mut position = Position {
            cursor: Some(LogCursor::default()),
            received: feed.latest(),
            ..Position::default()
        };
        absorb(
            &mut position,
            feed,
            &LogPage {
                generation: 2,
                gap,
                redacted: true,
                more: false,
                next: LogCursor::default(),
                lines: vec![LogLine {
                    stream: LogStream::Stdout,
                    offset: 0,
                    level: None,
                    text: text.into(),
                }],
            },
        );
    }

    fn demo() -> Element {
        let mut feed = use_signal(|| {
            let mut lines = Lines::default();
            add(
                &mut lines,
                "2026-12-27T18:42:01.006Z  INFO server: Ready",
                false,
            );
            add(
                &mut lines,
                "2026-12-27T18:43:01Z WARN server::tick: Slow [redacted]",
                false,
            );
            add(
                &mut lines,
                "2026-12-27T18:43:02Z ERROR server: No space",
                false,
            );
            add(
                &mut lines,
                &format!("Applied server settings settings={}", "x".repeat(1024)),
                false,
            );
            lines
        });
        let mut detail = use_signal(String::new);
        rsx! {
            ServerLog { feed, scope:Scope{network:"test".into(),environment:"preview".into(),target:"Lobby".into()},
                limited:false,paused:false,on_intent:move |intent| {
                    if let LogIntent::Details(_,record) = intent {
                        detail.set(export_text(&[record]).0);
                    }
                },
                "Stream settings"
            }
            output { "{detail}" }
            button {id:"append",onclick:move |_|add(&mut feed.write(),"Another line",false),"Receive"}
        }
    }

    #[test]
    fn compact_log_opens_the_original_safe_line_and_keeps_search_stable() {
        let mut dom = VirtualDom::new(demo);
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        for label in [
            "Find",
            "Filter",
            "Ready",
            "Warning",
            "Slow [redacted]",
            "Error",
            "No space",
        ] {
            assert!(html.contains(label), "{label}: {html}");
        }
        assert_eq!(html.matches("<time").count(), 4);
        assert!(html.contains("data-wrap=\"true\""));
        assert!(html.contains("</time><span>Applied server settings settings="));
        assert!(html.contains("</time><span><strong"));
        assert!(html.contains(&"x".repeat(1024)));
        for extra in [
            "Page 1 of 1",
            "stdout",
            "server::tick",
            "Live logs",
            "Info",
            "Stream settings",
            "All sources",
        ] {
            assert!(!html.contains(extra), "{extra}: {html}");
        }
        // Only the settings dump is cut, and one press shows all of it.
        assert_eq!(html.matches("Show all").count(), 1);
        assert_eq!(html.matches("data-long=\"wide\"").count(), 2);
        interact(&mut dom, "server-log-more-4", None);
        let whole = dioxus::ssr::render(&dom);
        assert!(whole.contains("Show less") && whole.matches("data-long=\"wide\"").count() == 1);
        interact(&mut dom, "server-log-more-4", None);
        // A search must show its hit, also behind the cut.
        interact(&mut dom, "server-log-find", Some("server::tick"));
        let target = dioxus::ssr::render(&dom);
        assert!(target.contains("1 of 1") && target.contains("<mark>server::tick</mark>"));
        interact(&mut dom, "server-log-find", Some("settings="));
        assert!(!dioxus::ssr::render(&dom).contains("data-long"));
        interact(&mut dom, "server-log-find", Some(""));
        interact(&mut dom, "server-log-follow", None);
        interact(&mut dom, "server-log-line-2", None);
        assert!(dioxus::ssr::render(&dom).contains("WARN server::tick: Slow [redacted]"));
        interact(&mut dom, "server-log-filter", None);
        let options = dioxus::ssr::render(&dom);
        for cue in [
            "Level",
            "Source",
            "Time range",
            "Wrap",
            "Details",
            "Text view",
            "Copy page",
            "Export",
            "Stream settings",
        ] {
            assert!(options.contains(cue), "{cue}: {options}");
        }
        interact(&mut dom, "server-log-find", Some("Slow"));
        interact(&mut dom, "append", None);
        let result = dioxus::ssr::render(&dom);
        assert!(result.contains("1 new") && !result.contains("No space"));
        assert!(result.contains("<mark>Slow</mark>"));
        interact(&mut dom, "server-log-follow", None);
        let latest = dioxus::ssr::render(&dom);
        assert!(latest.contains("Another line") && latest.contains("No space"));
    }

    #[test]
    fn a_message_is_cut_by_its_lines_or_its_length() {
        assert_eq!(long("Ready"), None);
        assert_eq!(long("one\ntwo\nthree\n"), None);
        assert_eq!(long("one\ntwo\nthree\nfour"), Some("wide"));
        assert_eq!(long(&"x".repeat(200)), Some("narrow"));
        assert_eq!(long(&"x".repeat(301)), Some("wide"));
    }

    #[test]
    fn filters_keep_gaps_and_use_event_times_instead_of_poll_time() {
        let mut lines = Lines::default();
        add(
            &mut lines,
            "2026-12-27T18:42:01Z ERROR server: First",
            false,
        );
        add(
            &mut lines,
            "2026-12-27T19:42:01Z ERROR server: Second",
            true,
        );
        let latest = lines.0[2].record.unix_seconds;
        let mut filter = Filters {
            level: "Error".into(),
            seconds: 300,
            ..Filters::default()
        };
        assert!(!lines.0[0].matches(&filter, latest));
        assert!(lines.0[2].matches(&filter, latest));
        filter.source = "stderr".into();
        assert!(!lines.0[2].matches(&filter, latest));
        assert!(lines.0[1].matches(&filter, latest));
    }
}
