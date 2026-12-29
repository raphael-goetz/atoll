use std::collections::BTreeMap;

use super::*;

#[derive(Deserialize)]
struct Offer {
    packs: Vec<Download>,
}

#[derive(Deserialize)]
struct Download {
    name: String,
    url: String,
    size: u64,
}

#[derive(Deserialize, PartialEq)]
struct Sessions {
    attached: bool,
    rows: Vec<Response>,
}

#[derive(Deserialize, PartialEq)]
struct Response {
    session: String,
    push: String,
    phase: String,
    outcome: String,
    updated: atoll_types::Timestamp,
}

impl Response {
    fn mood(&self) -> Mood {
        match self.outcome.as_str() {
            "Loaded" => Mood::Good,
            "Offered" | "Accepted" | "Downloaded" => Mood::Idle,
            "Withdrawn" | "Declined" | "Discarded" => Mood::Attention,
            _ => Mood::Bad,
        }
    }

    fn phase(&self) -> &str {
        match self.phase.as_str() {
            "Configuration" => "When joining",
            "Play" => "While playing",
            other => other,
        }
    }

    fn outcome(&self) -> &str {
        match self.outcome.as_str() {
            "Offered" => "Waiting for a reply",
            "Invalid URL" => "Broken download link",
            "Application failed" => "Couldn’t load the pack",
            "Withdrawn" => "Offer withdrawn",
            other => other,
        }
    }
}

impl Sessions {
    // The proxy records individual pushes, including retries and optional
    // layers. Never turn a layer's success into a claim about a whole player.
    fn summary(&self) -> String {
        let mut loaded = 0;
        let mut waiting = 0;
        let mut other = 0;
        for row in &self.rows {
            match row.mood() {
                Mood::Good => loaded += 1,
                Mood::Idle => waiting += 1,
                _ => other += 1,
            }
        }
        let mut text = format!("{loaded} loaded");
        if waiting > 0 {
            text.push_str(&format!(", {waiting} waiting"));
        }
        if other > 0 {
            text.push_str(&format!(", {other} didn’t load"));
        }
        text
    }

    // Names are deliberately absent from the proxy report. Number the
    // connections within this window so different replies can be related.
    fn numbered(&self, all: bool) -> Vec<(usize, &Response)> {
        let mut numbers = BTreeMap::new();
        let mut result = Vec::new();
        for row in self.rows.iter().rev() {
            let next = numbers.len() + 1;
            let number = *numbers.entry(&row.session).or_insert(next);
            result.push((number, row));
        }
        result.reverse();
        if !all {
            result.truncate(8);
        }
        result
    }

    fn records(&self, all: bool) -> Element {
        rsx! {
            if self.attached && !self.rows.is_empty() {
                ul { class: "k-pack-history", aria_label: "Connection records",
                    for (number, item) in self.numbered(all) {
                        li { key: "{item.session}/{item.push}",
                            p { "Connection {number} · {item.phase}, {item.outcome}" }
                            CopyField { label: "Connection", value: item.session.clone(), compact: true }
                            CopyField { label: "Offer", value: item.push.clone(), compact: true }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn Applications(log: Rc<Sessions>, mut show_all: Signal<bool>) -> Element {
    rsx! {
        if !log.attached {
            p { "No player reports are available from the proxy." }
        } else if log.rows.is_empty() {
            p { "No recent offers for this version." }
        } else {
            strong { "Files · {log.summary()}" }
            Details { label: "Connection reports", remember: "content.pack-reports",
                p { class: "k-pack-note", "Each report covers one file. Player names stay private." }
                ul { class: "k-pack-history",
                    for (number, item) in log.numbered(show_all()) {
                        li { key: "{item.session}/{item.push}",
                            div { class: "k-pack-info",
                                strong { "Connection {number}" }
                                StateText { mood: item.mood(), text: item.outcome() }
                                span { class: "k-pack-note", "{item.phase()}" }
                                Ago { at: item.updated.to_string() }
                            }
                        }
                    }
                }
                if log.rows.len() > 8 {
                    div { class: "ui-row",
                        Button { label: if show_all() { "Show fewer reports".to_owned() } else { format!("Show all {} reports",log.rows.len()) },
                            size: ControlSize::Small, on_press: move |_| show_all.toggle() }
                    }
                }
            }
        }
    }
}

#[component]
pub(super) fn Delivery(source: Source, data: Rc<Check>, target: String) -> Element {
    let cms = use_context::<Cms>();
    let input = json!({"release":source.id,"target":target});
    let show_all = use_signal(|| false);
    let args = input.clone();
    let can_read = crate::content::use_allowed(cms.session.catalog, &["pack.sessions"]);
    let enabled = target == JAVA && can_read();
    let (snapshot, mut sessions) = use_check(use_reactive((&enabled,), move |(enabled,)| {
        let args = args.clone();
        async move {
            if !enabled {
                return Ok(None);
            }
            (cms.session.client)()
                .read::<Sessions>("pack.sessions", &args)
                .await
                .map(|r| Some(Rc::new(r.output)))
                .map_err(|e| read_error(cms, e))
        }
    }));
    let responses = snapshot.read();
    let connections = rsx! {
        if enabled && let Some(Some(log)) = &responses.value && log.attached {
            p { "The proxy keeps the latest 512 offers across all versions until it restarts." }
            {log.records(show_all())}
        }
    };
    rsx! {
        if enabled {
            section { class: "k-stack k-pack-section",
                div { class: "k-pack-result",
                    h2 { "Player downloads" }
                    Button { label: "Refresh reports", size: ControlSize::Small, icon: Glyph::Retry,
                        loading: sessions.state().cloned() == UseResourceState::Pending,
                        on_press: move |_| sessions.restart() }
                }
                if let Some(at)=responses.stale_since() { RefreshNotice {last_success:at,on_retry:move |_|sessions.restart()} }
                match (&responses.value,&responses.error) {
                    (Some(Some(log)),_) => rsx! { Applications { log: log.clone(), show_all } },
                    (_,Some(error)) => rsx! {
                        Trouble { title: "Couldn’t load player reports", body: error.message.clone(),
                            on_retry: move |_| sessions.restart() }
                    },
                    _ => rsx! { Waiting { what: "player reports" } },
                }
            }
        }
        crate::content::OnDemand { id:"pack-links", label:"Download links",
            DownloadLinks { input }
        }
        {report::technical(&data, &source, connections)}
    }
}

#[component]
fn DownloadLinks(input: Value) -> Element {
    let cms = use_context::<Cms>();
    let mut delivery = use_resource(move || {
        let input = input.clone();
        async move {
            (cms.session.client)()
                .read::<Offer>("pack.delivery", &input)
                .await
                .map(|r| r.output)
                .map_err(|e| failure(cms, e))
        }
    });
    rsx! {
        match delivery.read().as_ref() {
            None => rsx! { Waiting { what: "download links" } },
            Some(Err(message)) => rsx! {
                Trouble { title: "Couldn’t load download links", body: message.clone(),
                    on_retry: move |_| delivery.restart() }
            },
            Some(Ok(info)) => rsx! {
                div { class: "k-stack",
                    p { "Anyone with a link can download that file." }
                    for layer in &info.packs {
                        div { class: "k-stack",
                            strong { "{layer.name} · {report::size(layer.size)}" }
                            CopyField { label: "Download link", value: layer.url.clone(), compact: true }
                        }
                    }
                }
            },
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    fn response(id: &str, state: &str, push: &str) -> Response {
        Response {
            session: id.into(),
            push: push.into(),
            outcome: state.into(),
            phase: "Configuration".into(),
            updated: atoll_types::Timestamp::now(),
        }
    }

    #[test]
    fn application_rows_show_real_outcomes_and_distinguish_disconnected_sources() {
        #[component]
        fn Preview(log: Rc<Sessions>) -> Element {
            let show_all = use_signal(|| false);
            rsx! { Applications { log, show_all } }
        }
        let render = |log| dioxus::ssr::render_element(rsx! {Preview{log:Rc::new(log)}});
        let empty = render(Sessions {
            attached: false,
            rows: Vec::new(),
        });
        assert!(empty.contains("No player reports are available"));
        let attached = render(Sessions {
            attached: true,
            rows: Vec::new(),
        });
        assert!(attached.contains("No recent offers"));
        let log = Sessions {
            attached: true,
            rows: vec![
                response("one", "Loaded", "shared"),
                response("two", "Declined", "shared"),
            ],
        };
        let records = dioxus::ssr::render_element(log.records(false));
        assert!(records.contains("shared"));
        let html = render(log);
        assert!(!html.contains("shared"));
        for cue in [
            "Loaded",
            "Declined",
            "Connection 1",
            "Connection 2",
            "When joining",
        ] {
            assert!(html.contains(cue), "{html}");
        }
    }

    #[test]
    fn loading_a_layer_is_distinct_from_accepting_or_downloading_one() {
        let log = Sessions {
            attached: true,
            rows: vec![
                response("one", "Downloaded", "top"),
                response("one", "Loaded", "base"),
                response("two", "Accepted", "base"),
                response("three", "Application failed", "base"),
            ],
        };
        assert_eq!(log.summary(), "1 loaded, 2 waiting, 1 didn’t load");
        let labels: Vec<_> = log.numbered(false).into_iter().map(|(n, _)| n).collect();
        assert_eq!(labels, [3, 3, 2, 1]);
    }
}
