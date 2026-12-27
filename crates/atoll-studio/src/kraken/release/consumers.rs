use super::*;

#[derive(Clone, Deserialize, PartialEq)]
struct Server {
    group: String,
    generation: u64,
    live: bool,
    replacement_reason: Option<String>,
}

#[derive(Clone, Deserialize, PartialEq)]
struct Consumer {
    consumer: String,
    desired: u64,
    downloaded: Option<u64>,
    staged: Option<u64>,
    active: Option<u64>,
    #[serde(default)]
    active_release: Option<String>,
    rejected: Option<u64>,
    reason: Option<String>,
    blocked_reason: Option<String>,
    server: Option<Server>,
}

impl Consumer {
    fn status(&self) -> (Status, &'static str) {
        if self.blocked_reason.is_some() {
            (Status::Failed, "Blocked")
        } else if self.active == Some(self.desired) {
            (Status::Healthy, "Active")
        } else if self.rejected == Some(self.desired) {
            (Status::Failed, "Rejected")
        } else if self.staged == Some(self.desired) {
            (Status::Syncing, "Staged")
        } else if self.downloaded == Some(self.desired) {
            (Status::Syncing, "Downloaded")
        } else {
            (Status::Starting, "Waiting")
        }
    }

    fn row(&self, name: Option<&str>) -> Element {
        let (status, label) = self.status();
        rsx! {
            article { key: "{self.consumer}", class: "kr-stack",
                div { class: "ui-row k-heading",
                    strong { {name.unwrap_or_else(||self.server.as_ref().map_or("Proxy or app", |s|s.group.as_str()))} }
                    if status == Status::Failed {
                        StatusPill { status, label }
                    } else if status != Status::Healthy {
                        span { class: "kr-subtle", "{label}" }
                    }
                }
                if let Some(server) = &self.server {
                    if server.live { p { class: "kr-subtle", "Updated without restarting" } }
                    if let Some(reason) = &server.replacement_reason {
                        p { strong { "Server replacement" } " · {reason}" }
                    }
                }
                if let Some(active) = self.active {
                    p { class: "kr-subtle", "Using version {active}" }
                }
                if let Some(reason) = &self.blocked_reason {
                    p { class: "ui-field-error", "{reason}" }
                }
                if let Some(rejected) = self.rejected {
                    p { class: if status == Status::Failed { "ui-field-error" } else { "ui-field-help" },
                        "Version {rejected} was rejected. "
                        {self.reason.as_deref().unwrap_or("Reason unavailable")}
                    }
                }
            }
        }
    }

    fn steps(&self) -> Element {
        let phases = [
            ("Desired", Some(self.desired)),
            ("Downloaded", self.downloaded),
            ("Staged", self.staged),
            ("Active", self.active),
        ];
        rsx! {
            div { class: "kr-stack", key: "{self.consumer}",
                CopyField { label: "Connection", value: self.consumer.clone(), compact: true }
                if let Some(server) = &self.server {
                    p { "Server generation {server.generation}" }
                }
                dl { class: "k-phases",
                    for (phase, generation) in phases {
                        div { key: "{phase}",
                            dt { class: "kr-subtle", "{phase}" }
                            dd { {generation.map_or_else(|| "No report".into(), |g| g.to_string())} }
                        }
                    }
                }
                if let Some(release) = &self.active_release {
                    CopyField { label: "Running version", value: release.clone(), compact: true }
                }
            }
        }
    }
}

fn activation(rows: &[Consumer]) -> Element {
    let active = rows
        .iter()
        .filter(|row| row.active == Some(row.desired))
        .count();
    rsx! {
        if !rows.is_empty() {
            Progress { label: "Servers and apps up to date", variant: ProgressVariant::Pixel,
                value: active as f64, max: rows.len() as f64 }
        }
    }
}

/// Keep each set of acknowledgements bound to the exact environment and
/// avoid replacing the last good reading when a poll fails.
#[component]
pub(crate) fn Consumers(environment: String, #[props(default)] before: bool) -> Element {
    let cms = use_context::<Cms>();
    let mut expanded = use_signal(|| false);
    rsx! {
        if cms.can("consumer.list") {
            if before {
                Button { label: "Versions in use now", variant: ButtonVariant::Quiet,
                    expanded: expanded(), on_press: move |_| expanded.toggle() }
            }
            if !before || expanded() {
                Delivery { key: "{environment}", environment, before }
            }
        }
    }
}

#[component]
fn Delivery(environment: String, before: bool) -> Element {
    let cms = use_context::<Cms>();
    let mut error = use_signal(String::new);
    let mut snapshot = use_signal(|| None::<(Timestamp, Vec<Consumer>)>);
    let mut limit = use_signal(|| 25usize);
    let mut expanded = use_signal(|| before);
    let name = environment.clone();
    let mut polling = use_future(move || {
        let input = json!({"environment": name});
        async move {
            loop {
                let rows = cms
                    .pages("consumer.list", input.clone())
                    .await
                    .and_then(|values| values.into_iter().map(decode).collect());
                match rows {
                    Ok(rows) => {
                        snapshot.set(Some((Timestamp::now(), rows)));
                        error.set(String::new());
                    }
                    Err(e) => {
                        let denied =
                            matches!(e.code, ErrorCode::Unauthorized | ErrorCode::Forbidden);
                        if denied {
                            snapshot.set(None);
                        }
                        error.set(e.message);
                        if denied {
                            return;
                        }
                    }
                }
                if !*expanded.peek() {
                    return;
                }
                crate::live::interval().await;
                if !*expanded.peek() {
                    return;
                }
            }
        }
    });
    // Only the visible game servers need friendly names. Polling a new
    // acknowledgement does not reload the same directory.
    let displayed = use_memo(move || {
        let show = expanded();
        snapshot
            .read()
            .iter()
            .flat_map(|(_, rows)| rows)
            .filter_map(|row| {
                let server = row.server.as_ref()?;
                (show || row.status().0 == Status::Failed)
                    .then(|| (row.consumer.clone(), server.generation))
            })
            .collect::<Vec<_>>()
    });
    let directory = use_resource(move || async move {
        if displayed().is_empty()
            || !["group.list", "instance.list"]
                .iter()
                .all(|name| cms.session.catalog.read().iter().any(|op| &op.name == name))
        {
            return None;
        }
        match crate::content::servers::Directory::load(cms.session, cms.network, false).await {
            Ok(directory) => Some(directory),
            Err(error) => {
                if error.code == ErrorCode::Unauthorized {
                    cms.session.expired.call(());
                }
                None
            }
        }
    });
    let labels = directory.read();
    let row_view = |row: &Consumer| {
        let name = labels
            .as_ref()
            .and_then(Option::as_ref)
            .and_then(|directory| {
                let generation = row.server.as_ref()?.generation;
                directory
                    .running
                    .iter()
                    .find(|(_, instance)| {
                        instance["id"] == row.consumer && instance["generation"] == generation
                    })
                    .map(|(name, _)| name.as_str())
            });
        row.row(name)
    };
    let technical =
        try_consume_context::<atoll_ui::page::TechnicalDetails>().is_some_and(|show| (show.0)());
    let view = snapshot.read();
    rsx! {
        if !error.read().is_empty() {
            div { class: "ui-row",
                p { role: "alert", class: "ui-field-error", "Could not check delivery. {error}" }
                if let Some((updated, _)) = view.as_ref() {
                    span { "Last checked " Ago { at: updated.to_string() } }
                }
                Button { label: "Try again", on_press: move |_| polling.restart() }
            }
        }
        if let Some((_, rows)) = view.as_ref() {
            if !before {
                Button { id: "kr-delivery", label: "Servers using this version", variant: ButtonVariant::Quiet,
                    expanded: expanded(), on_press: move |_| {
                        expanded.toggle();
                        if expanded() { polling.restart(); }
                    } }
            }
            if expanded() {
                div { class: "kr-stack",
                    if rows.is_empty() {
                        p { class: "kr-subtle", "No delivery reports yet" }
                    } else {
                        {activation(rows)}
                        for row in rows.iter().take(limit()) {
                            {row_view(row)}
                        }
                        if limit() < rows.len() {
                            Button { label: "Show more", on_press: move |_| limit += 25 }
                        }
                        if technical {
                            Details { label: "Delivery steps",
                                for row in rows.iter().take(limit()) { {row.steps()} }
                            }
                        }
                    }
                }
            } else {
                for row in rows.iter().filter(|row| row.status().0 == Status::Failed) {
                    {row_view(row)}
                }
            }
        } else if error.read().is_empty() {
            p { role: "status", "Checking delivery…" }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn rejection_keeps_the_last_active_generation_and_distinguishes_missing_evidence() {
        let mut dom = VirtualDom::new(|| {
            let consumer = Consumer {
                consumer: "edge-3".into(),
                desired: 13,
                downloaded: Some(13),
                staged: None,
                active: Some(12),
                active_release: Some("rel-twelve".into()),
                rejected: Some(13),
                reason: Some("Missing <binding>".into()),
                blocked_reason: None,
                server: None,
            };
            rsx! { {consumer.row(None)} {consumer.steps()} }
        });
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        for label in [
            "edge-3",
            "Desired",
            "Downloaded",
            "Staged",
            "Active",
            "Rejected",
            "12",
            "13",
            "No report",
            "rel-twelve",
            "Missing &#60;binding&#62;",
        ] {
            assert!(html.contains(label), "{label}");
        }
    }

    #[test]
    fn server_replacement_explains_the_reason_beside_the_process_generation() {
        let mut dom = VirtualDom::new(|| {
            let consumer: Consumer = serde_json::from_value(json!({
                "consumer":"world-1", "active":7, "desired":8,
                "server":{
                    "group":"survival", "generation":3, "live":false,
                    "replacement_reason":"A custom block changed."
                }
            }))
            .unwrap();
            rsx! { {consumer.row(None)} {consumer.steps()} }
        });
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        for label in [
            "survival",
            "Server generation 3",
            "Server replacement",
            "A custom block changed.",
        ] {
            assert!(html.contains(label), "{html}");
        }
        assert!(!html.contains("Live update"));
    }

    #[test]
    fn a_failed_build_shows_why_the_server_still_runs_the_old_generation() {
        let mut dom = VirtualDom::new(|| {
            let consumer: Consumer = serde_json::from_value(json!({
                "consumer":"world-1", "active":7, "desired":8, "active_release":"previous",
                "blocked_reason":"The item model is missing.",
                "server":{"group":"survival", "generation":3, "live":false}
            }))
            .unwrap();
            consumer.row(None)
        });
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        for label in ["Blocked", "The item model is missing.", "Using version 7"] {
            assert!(html.contains(label), "{html}");
        }
        for hidden in ["was rejected", "world-1", "previous", "Server generation"] {
            assert!(!html.contains(hidden), "{html}");
        }
    }

    #[test]
    fn activation_counts_each_consumer_against_its_own_target() {
        let html = dioxus::ssr::render_element(activation(&[
            Consumer {
                consumer: "edge-1".into(),
                desired: 13,
                active: Some(13),
                active_release: None,
                downloaded: Some(13),
                staged: Some(13),
                rejected: None,
                reason: None,
                blocked_reason: None,
                server: None,
            },
            Consumer {
                consumer: "edge-2".into(),
                desired: 14,
                active: Some(13),
                active_release: None,
                downloaded: Some(14),
                staged: Some(14),
                rejected: None,
                reason: None,
                blocked_reason: None,
                server: None,
            },
        ]));
        for token in [
            "role=\"progressbar\"",
            "aria-valuenow=\"1\"",
            "aria-valuemax=\"2\"",
            "50%",
        ] {
            assert!(html.contains(token), "{token}");
        }
        assert!(dioxus::ssr::render_element(activation(&[])).is_empty());
    }
}
