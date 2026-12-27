//! Reviewed render admission, followed by owner-authorized job progress.
use super::*;
use atoll_types::Plan;
use atoll_ui::{ButtonVariant, ControlSize, Progress, ProgressVariant, StatusPill};

#[derive(Deserialize)]
struct Job {
    state: String,
    progress: u8,
    diagnostic: Option<ApiError>,
}

#[component]
pub(super) fn Status(
    selection: Selection,
    report: Option<Rc<Report>>,
    writable: bool,
    on_refresh: EventHandler<()>,
) -> Element {
    let session = use_context::<Session>();
    let feedback = try_consume_context::<crate::actions::Feedback>();
    let destination = selection.route(session.network, None);
    let mut review = use_signal(|| None::<Plan>);
    let mut job = use_signal(|| None::<Value>);
    let mut pending = use_signal(|| false);
    let mut message = use_signal(String::new);
    let mut paused = use_signal(|| false);
    let mut progress = use_signal(|| 0u8);
    let mut polling =
        use_future(move || async move {
            while let Some(receipt) = job() {
                if paused() {
                    return;
                }
                let result = (session.client)().read::<Job>("job.get", &receipt).await;
                match result {
                    Ok(response) => {
                        let state = response.output;
                        progress.set(state.progress);
                        match state.state.as_str() {
                            "queued" => message.set("Render queued.".into()),
                            "running" => message.set("Rendering map…".into()),
                            "committed" => {
                                job.set(None);
                                message.set("Render complete.".into());
                                on_refresh.call(());
                                return;
                            }
                            _ => {
                                job.set(None);
                                message.set(state.diagnostic.map_or_else(
                                    || format!("Render {}.", state.state),
                                    |e| e.message,
                                ));
                                return;
                            }
                        }
                    }
                    Err(error) => {
                        message.set(failure(session, error));
                        paused.set(true);
                        return;
                    }
                }
                crate::live::wait(2_000).await;
            }
        });
    let input = selection.input();
    let plan_input = input.clone();
    let plan = move |_| {
        if pending() || !session.connected() {
            return;
        }
        let input = plan_input.clone();
        pending.set(true);
        message.set(String::new());
        spawn(async move {
            match (session.client)().plan("map.render", &input).await {
                Ok(value) => review.set(Some(value)),
                Err(error) => message.set(failure(session, error)),
            }
            pending.set(false);
        });
    };
    let apply = move |_| {
        let Some(plan) = review() else { return };
        if pending() || !session.connected() {
            return;
        }
        let input = input.clone();
        let destination = destination.clone();
        pending.set(true);
        spawn(async move {
            let client = (session.client)().confirm(&plan.digest);
            match client
                .apply::<Value>("map.render", &input, plan.plan_id, None)
                .await
            {
                Ok(response) => {
                    if let Some(feedback) = feedback {
                        feedback.saved("Queued the preview.", destination);
                    }
                    review.set(None);
                    if allowed(session, "job.get") {
                        job.set(Some(response.output));
                        progress.set(0);
                        paused.set(false);
                        message.set("Render queued.".into());
                        polling.restart();
                    } else {
                        message.set(
                            "Render queued. Refresh the preview to check for publication.".into(),
                        );
                    }
                }
                Err(error) => {
                    if !error.retryable || error.code == atoll_types::ErrorCode::Conflict {
                        review.set(None);
                    }
                    message.set(failure(session, error));
                }
            }
            pending.set(false);
        });
    };
    rsx! {
        section { class:"ui-stack map-render", aria_label:"Render status",
            div { class:"ui-row",
                if let Some(data) = &report {
                    StatusPill { status:atoll_ui::Status::Saved, label:"Rendered · {format_number(data.tiles.len())} tiles" }
                    if !data.diagnostics.is_empty() {
                        details { class:"ui-disclosure",
                            summary { "{format_number(data.diagnostics.len())} render notices" }
                            ul { for diagnostic in &data.diagnostics { li { "{diagnostic.message}" } } }
                        }
                    }
                } else {
                    StatusPill { status:atoll_ui::Status::Unknown, label:"No preview for this revision" }
                }
                if job.read().is_some() {
                    Progress { label:"Render progress", value:f64::from(progress()), variant:ProgressVariant::Pixel }
                    if paused() {
                        Button { label:"Try again", icon:Glyph::Retry,
                            on_press:move |_| { paused.set(false); polling.restart(); } }
                    }
                } else if writable && review.read().is_none() {
                    Button { label:"Render now", size:ControlSize::Small, icon:Glyph::Play,
                        variant:if report.is_none() { ButtonVariant::Game } else { ButtonVariant::Secondary },
                        pending:pending().then(||"Checking".to_string()),
                        disabled:!session.connected(), on_press:plan }
                }
                Button { label:"Refresh preview", size:ControlSize::Small, icon:Glyph::Retry,
                    on_press:move |_| on_refresh.call(()) }
            }
            if let Some(plan) = review() {
                if !message.read().is_empty() {
                    crate::console::RetryReview { message: message(),
                        on_review: move |_| message.set(String::new()), on_cancel: move |_| review.set(None) }
                } else {
                    crate::confirm::Confirm {
                        action: "Start render", scope: map_scope(session, &selection.branch),
                        sentences: vec!["Build a preview of this version of the map.".to_owned()],
                        plan, connected: session.connected(), pending: pending().then(|| "Starting".to_string()),
                        on_confirm: apply, on_cancel: move |_| review.set(None),
                    }
                }
            }
            if !message.read().is_empty() { p { role:"status", "{message}" } }
        }
    }
}
