//! A picture changes no live world. One click still goes through the
//! registry's signed plan, admission checks and job authorization.
use super::*;
use atoll_ui::{ControlSize, Progress, ProgressVariant};

#[derive(Deserialize)]
struct Job {
    state: String,
    progress: u8,
    diagnostic: Option<ApiError>,
}

pub(super) async fn make(client: Client, selection: Selection) -> Result<Value, ApiError> {
    let input = selection.input();
    let plan = client.plan("map.render", &input).await?;
    Ok(client
        .confirm(&plan.digest)
        .apply::<Value>("map.render", &input, plan.plan_id, None)
        .await?
        .output)
}

#[component]
pub(super) fn Make(selection: Selection, label: String, on_queued: EventHandler<Value>) -> Element {
    let session = use_context::<Session>();
    let mut pending = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    rsx! {
        Button { label, size:ControlSize::Small, disabled:!session.connected() || pending(),
            pending:pending().then(||"Starting".to_owned()), on_press:move |_| {
                if *pending.peek() || !session.connected() { return; }
                let selection = selection.clone();
                pending.set(true);
                error.set(None);
                spawn(async move {
                    match make((session.client)(), selection).await {
                        Ok(receipt) => on_queued.call(receipt),
                        Err(e) => error.set(Some(failure(session, e))),
                    }
                    pending.set(false);
                });
            } }
        if let Some(message) = error() { p { role:"alert", "{message}" } }
    }
}

// System jobs do not belong to the viewer. Ask for the authorized artifact,
// never for the system's private job. Stop when this component unmounts.
#[component]
fn AwaitPicture(on_refresh: EventHandler<()>) -> Element {
    use_future(move || async move {
        loop {
            crate::live::wait(5_000).await;
            crate::live::wait_until_visible().await;
            on_refresh.call(());
        }
    });
    rsx! { p { role:"status", {Picture::Working.message()} } }
}

#[component]
pub(super) fn Status(
    selection: Selection,
    report: Option<Rc<Report>>,
    picture: Picture,
    writable: bool,
    on_refresh: EventHandler<()>,
) -> Element {
    let session = use_context::<Session>();
    let mut job = use_signal(|| None::<Value>);
    let mut message = use_signal(String::new);
    let mut paused = use_signal(|| false);
    let mut progress = use_signal(|| 0u8);
    let mut polling =
        use_future(move || async move {
            while let Some(receipt) = job() {
                if paused() {
                    return;
                }
                crate::live::wait_until_visible().await;
                let result = (session.client)().read::<Job>("job.get", &receipt).await;
                match result {
                    Ok(response) => {
                        let state = response.output;
                        progress.set(state.progress);
                        match state.state.as_str() {
                            "queued" | "running" => (),
                            "committed" => {
                                job.set(None);
                                on_refresh.call(());
                                return;
                            }
                            _ => {
                                job.set(None);
                                message.set(state.diagnostic.map_or_else(
                                    || format!("Render {}.", state.state),
                                    |e| e.message,
                                ));
                                on_refresh.call(());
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
    let label = match picture {
        Picture::Large(_) | Picture::Manual(_) => "Make a picture",
        Picture::Ready => "Remake picture",
        Picture::Failed(_) => "Try again",
        _ => "Make a preview of this version",
    };
    rsx! {
        section { class:"ui-stack map-render", aria_label:"Picture status",
            if let Some(data) = &report {
                if !data.diagnostics.is_empty() {
                    details { class:"ui-disclosure",
                        summary { {format_quantity(data.diagnostics.len(), "note", "notes")} " about the picture" }
                        ul { for diagnostic in &data.diagnostics { li { "{diagnostic.message}" } } }
                    }
                }
            }
            div { class:"ui-row",
                if job.read().is_some() {
                    Progress { label:"Making picture", value:f64::from(progress()), variant:ProgressVariant::Pixel }
                    if paused() {
                        Button { label:"Try again", icon:Glyph::Retry,
                            on_press:move |_| { paused.set(false); message.set(String::new()); polling.restart(); } }
                    }
                } else if picture == Picture::Working {
                    AwaitPicture { on_refresh }
                } else {
                    if report.is_none() { p { {picture.message()} } }
                    if writable {
                        Make { selection, label, on_queued:move |receipt| {
                            message.set(String::new());
                            if allowed(session, "job.get") {
                                job.set(Some(receipt));
                                progress.set(0);
                                paused.set(false);
                                polling.restart();
                            } else {
                                on_refresh.call(());
                            }
                        } }
                    }
                }
            }
            if !message.read().is_empty() { p { role:"status", "{message}" } }
        }
    }
}
