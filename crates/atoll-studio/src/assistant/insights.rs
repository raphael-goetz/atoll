//! Insert reviewed numbers in the normal Ask composer. The page never gives
//! the model a tool, a case, a name or an identifier.

use atoll_types::{
    ApiError, GroupId,
    insights::{Activity, OversightReport, Timing},
};
use atoll_ui::Button;
use dioxus::prelude::*;
use serde_json::json;

use crate::{
    insights::{ACTIVITY, Filters, OVERSIGHT, Period, failure, offers, query},
    workspace::Session,
};

fn timing(t: Timing) -> String {
    match (t.median_seconds, t.p90_seconds) {
        (Some(m), Some(p)) => format!("{} samples, median {m}s, 90th percentile {p}s", t.samples),
        _ => "no sample".into(),
    }
}

async fn summary(
    session: Session,
    operation: &str,
    period: Period,
    group: Option<GroupId>,
) -> Result<String, ApiError> {
    let range = period.range;
    if operation == OVERSIGHT {
        let report = query::<OversightReport>(session, OVERSIGHT, json!({"range":range})).await?;
        let s = report.counts;
        let economy = if s.economy_adjustments == 0 {
            "0 authorized economy adjustments recorded. Atoll has no built-in economy ledger."
                .to_owned()
        } else {
            format!("{} authorized economy adjustments.", s.economy_adjustments)
        };
        return Ok(format!(
            "Network oversight from {} to {} UTC. {} repeat reports. Appeal outcomes include {} sanctions upheld, {} reduced, {} lifted. {} reversed sanctions, {} chat filter overrides, {} failed deliveries. {economy}",
            report.coverage.from,
            report.coverage.as_of,
            s.repeat_reports,
            s.upheld,
            s.reduced,
            s.lifted,
            s.reversals,
            s.filter_overrides,
            s.delivery_failures,
        ));
    }
    let s = query::<Activity>(session, ACTIVITY, json!({"range":range,"group":group})).await?;
    let area = if group.is_some() {
        "Selected group"
    } else {
        "Network"
    };
    let arrivals = s.unique.last().map_or_else(String::new, |day| {
        format!(" Estimated unique players today {}.", day.estimated)
    });
    let age = s
        .oldest_seconds
        .map_or_else(String::new, |n| format!(", oldest {n}s"));
    Ok(format!(
        "Activity from {} to {} UTC. {area} players online now {}, peak {}.{arrivals} Admitted queue waits ({}), {} abandoned tickets. Network totals include {} unresolved cases{age}, first replies ({}), resolutions ({}). Times are estimates.",
        s.coverage.from,
        s.coverage.as_of,
        s.online,
        s.peak,
        timing(s.queue),
        s.abandoned,
        s.unresolved,
        timing(s.first_reply),
        timing(s.resolution),
    ))
}

// Only mounted in an idle Ask drawer on Insights. Closing it, switching mode,
// sending a message or leaving this network also cancels a pending insertion.
#[component]
pub(super) fn Insert(mut prompt: Signal<String>) -> Element {
    let session = use_context::<Session>();
    let filters = use_context::<Filters>();
    let period = (filters.period)();
    let group = (filters.group)();
    let mut loading = use_signal(|| false);
    let mut note = use_signal(|| None::<&'static str>);
    let mut insert = move |name: &'static str| {
        if loading() || !offers(&session.catalog.peek(), name) {
            return;
        }
        let before = prompt();
        note.set(None);
        loading.set(true);
        spawn(async move {
            let result = summary(session, name, period, group).await;
            loading.set(false);
            if *prompt.peek() != before
                || *filters.period.peek() != period
                || *filters.group.peek() != group
                || !offers(&session.catalog.peek(), name)
            {
                note.set(Some(
                    "The question or selection changed. Add the figures again.",
                ));
                return;
            }
            match result {
                Err(error) => note.set(Some(failure(&error))),
                Ok(text) => {
                    let next = if before.is_empty() {
                        text
                    } else {
                        format!("{before}\n\n{text}")
                    };
                    if next.len() > 4000 {
                        note.set(Some("Shorten the question to make room for the figures."));
                    } else {
                        prompt.set(next);
                        note.set(Some("Figures added. Review the message before sending."));
                    }
                }
            }
        });
    };
    let catalog = session.catalog.read();
    let activity = offers(&catalog, ACTIVITY);
    let oversight = offers(&catalog, OVERSIGHT);
    rsx! {
        if activity || oversight {
            p { class: "ui-caption",
                "Add figures for {period.label} to your question. Send shares the edited message with the provider."
            }
            div { class: "ui-row",
                if activity {
                    Button { id: "tern-activity", label: "Add activity", disabled: loading(),
                        on_press: move |_| insert(ACTIVITY) }
                }
                if oversight {
                    Button { id: "tern-oversight", label: "Add oversight", disabled: loading(),
                        on_press: move |_| insert(OVERSIGHT) }
                }
            }
            p { class: "ui-caption", role: "status",
                if loading() { "Loading figures…" } else if let Some(message) = note() { "{message}" }
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::rc::Rc;

    use atoll_ai::fake::{FakeProvider, Reply};
    use atoll_api::Limits;
    use atoll_store::Store;
    use atoll_types::Scope;
    use dioxus_history::{History, MemoryHistory};

    use super::*;
    use crate::{
        App,
        route_tests::{change, interact, member, sample_network, serve_raw, settle},
    };

    #[tokio::test]
    async fn ask_inserts_only_requested_figures_and_sends_only_the_edited_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let (owner, server, base, _) = serve_raw(&store, Limits::default()).await;
        let network = sample_network(&owner, &store).await;
        let started = {
            use atoll_store::Storage;
            store
                .read(|tx| atoll_store::insights::counted_since(tx, network))
                .unwrap()
                .unwrap()
        };
        let scoped = owner.clone().with_scope(Scope::Network(network));
        let fake = FakeProvider::start([Reply::Answer(
            json!({"answer":"Reviewed totals"}).to_string(),
        )])
        .await
        .unwrap();
        change(
            &scoped,
            "assistant.configure",
            json!({
                "provider":{"kind":"local","endpoint":fake.endpoint(),"model":"fake-local"}
            }),
        )
        .await;
        let mount = |client| {
            let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(format!(
                "/insights?network={network}"
            )));
            let mut dom = VirtualDom::new(App)
                .with_root_context(history)
                .with_root_context(client);
            dom.rebuild_in_place();
            dom
        };
        let mut restricted = mount(member(&owner, &store, &base, network, "builder").await);
        settle(&mut restricted, "restricted dashboard", |html| {
            html.contains("Insights unavailable")
        })
        .await;
        interact(&mut restricted, "studio-assistant-open", None);
        let html = settle(&mut restricted, "configured provider", |html| {
            html.contains("fake-local")
        })
        .await;
        assert!(!html.contains("tern-activity") && !html.contains("tern-oversight"));
        drop(restricted);

        let mut dom = mount(owner);
        settle(&mut dom, "the Insights filters", |html| {
            html.contains("insights-range-option-7d")
        })
        .await;
        interact(&mut dom, "insights-range-option-7d", None);
        interact(&mut dom, "studio-assistant-open", None);
        let html = settle(&mut dom, "Draft mode", |html| html.contains("fake-local")).await;
        assert!(!html.contains("tern-activity"));
        interact(&mut dom, "tern-mode-option-ask", None);
        interact(&mut dom, "tern-prompt", Some("Check the queue"));
        interact(&mut dom, "tern-activity", None);
        interact(&mut dom, "tern-prompt", Some("Check the wait"));
        let html = settle(&mut dom, "an edit while reading", |html| {
            html.contains("question or selection changed")
        })
        .await;
        assert!(!html.contains("Activity from"));
        interact(&mut dom, "tern-activity", None);
        let html = settle(&mut dom, "editable figures", |html| {
            html.contains("Activity from")
        })
        .await;
        assert!(html.contains(&format!("Activity from {started} to ")));
        assert!(html.contains("Check the wait") && !html.contains("Network oversight from"));
        assert!(fake.requests().is_empty());
        interact(&mut dom, "tern-prompt", Some("Summarize these outcomes"));
        interact(&mut dom, "tern-oversight", None);
        settle(&mut dom, "the oversight summary", |html| {
            html.contains("Network oversight from")
        })
        .await;
        assert!(fake.requests().is_empty());
        interact(&mut dom, "tern-prompt-send", None);
        settle(&mut dom, "the answer", |html| {
            html.contains("Reviewed totals")
        })
        .await;
        let requests = fake.requests();
        assert_eq!(requests.len(), 1);
        let sent = requests[0].body["messages"][1]["content"].as_str().unwrap();
        assert!(sent.starts_with(&format!(
            "Summarize these outcomes\n\nNetwork oversight from {started} to "
        )));
        for omitted in [
            "Activity from",
            "Check the wait",
            "harbor",
            "grp_",
            "case_",
            "net_",
        ] {
            assert!(!sent.contains(omitted));
        }
        server.abort();
    }
}
