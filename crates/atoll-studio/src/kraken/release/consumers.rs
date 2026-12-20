use super::*;

#[derive(Clone, Deserialize, PartialEq)]
struct Consumer {
    consumer: String,
    desired: u64,
    downloaded: Option<u64>,
    staged: Option<u64>,
    active: Option<u64>,
    rejected: Option<u64>,
    reason: Option<String>,
}

impl Consumer {
    fn status(&self) -> (Status, &'static str) {
        if self.active == Some(self.desired) {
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

    fn row(&self) -> Element {
        let (status, label) = self.status();
        let phases = [
            ("Desired", Some(self.desired)),
            ("Downloaded", self.downloaded),
            ("Staged", self.staged),
            ("Active", self.active),
        ];
        rsx! {
            article { key: "{self.consumer}", class: "ui-stack", aria_label: "{self.consumer}",
                div { class: "k-row",
                    strong { "{self.consumer}" }
                    StatusPill { status, label }
                }
                dl { class: "k-phases",
                    for (phase, generation) in phases {
                        div { key: "{phase}",
                            dt { "{phase}" }
                            dd { {generation.map_or_else(|| "No report".into(), |g| g.to_string())} }
                        }
                    }
                }
                if let Some(rejected) = self.rejected {
                    p { class: if status == Status::Failed { "k-error" } else { "k-muted" },
                        "Last rejection · Generation {rejected} · "
                        {self.reason.as_deref().unwrap_or("Reason unavailable")}
                    }
                }
            }
        }
    }
}

/// Keep each set of acknowledgements bound to the exact environment and
/// avoid replacing the last good reading when a poll fails.
#[component]
pub(crate) fn Consumers(environment: String) -> Element {
    let cms = use_context::<Cms>();
    rsx! {
        if cms.can("consumer.list") {
            Delivery { key: "{environment}", environment }
        } else {
            Card { title: "Consumer delivery",
                p { class: "k-muted", "A CMS reviewer can inspect consumer assignments and rejection reasons." }
            }
        }
    }
}

#[component]
fn Delivery(environment: String) -> Element {
    let cms = use_context::<Cms>();
    let mut paused = use_signal(|| false);
    let mut error = use_signal(String::new);
    let mut snapshot = use_signal(|| None::<(Timestamp, Vec<Consumer>)>);
    let mut limit = use_signal(|| 25usize);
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
                        if matches!(e.code, ErrorCode::Unauthorized | ErrorCode::Forbidden) {
                            snapshot.set(None);
                        }
                        error.set(e.message);
                        paused.set(true);
                        return;
                    }
                }
                crate::live::interval().await;
            }
        }
    });
    let view = snapshot.read();
    rsx! {
        Card { title: "Consumer delivery",
            action: rsx! {
                Button {
                    label: if paused() { "Resume updates" } else { "Pause updates" },
                    on_press: move |_| {
                        paused.toggle();
                        if paused() { polling.cancel(); } else { polling.restart(); }
                    }
                }
            },
            div { class: "k-stack",
                if !error.read().is_empty() {
                    p { role: "alert", class: "k-error", "Delivery updates paused. {error}" }
                }
                if let Some((updated, rows)) = view.as_ref() {
                    p { class: "k-muted", "{environment} · {rows.len()} consumers · Last updated {updated}" }
                    if rows.is_empty() {
                        p { "No consumers have been assigned a release in this environment." }
                    }
                    for row in rows.iter().take(limit()) {
                        {row.row()}
                    }
                    if limit() < rows.len() {
                        Button { label: "Show more consumers", on_press: move |_| limit += 25 }
                    }
                } else if error.read().is_empty() {
                    p { role: "status", if paused() { "Updates paused" } else { "Checking delivery…" } }
                }
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn rejection_keeps_the_last_active_generation_and_distinguishes_missing_evidence() {
        let mut dom = VirtualDom::new(|| {
            Consumer {
                consumer: "edge-3".into(),
                desired: 13,
                downloaded: Some(13),
                staged: None,
                active: Some(12),
                rejected: Some(13),
                reason: Some("Missing <binding>".into()),
            }
            .row()
        });
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        for label in [
            "Desired",
            "Downloaded",
            "Staged",
            "Active",
            "Rejected",
            "12",
            "13",
            "No report",
            "Missing &#60;binding&#62;",
        ] {
            assert!(html.contains(label), "{label}");
        }
    }
}
