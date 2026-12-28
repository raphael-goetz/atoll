//! How the network looks in the server list of the game, and the form that
//! changes it. The drawing is Studio's own and shows the published entry.
mod around;
mod entry;
mod picture;
mod publish;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

use std::collections::BTreeSet;

use atoll_types::{ApiError, ErrorCode, OperationDescriptor};
use atoll_ui::{
    Button, ButtonVariant, TextField,
    page::{Details, Mood, StateText, Trouble, Waiting},
};
use dioxus::prelude::*;
use serde_json::Value;

use self::{
    around::Around,
    entry::{Change, Drawing, Published},
    picture::Picture,
    publish::{Done, ENVIRONMENT, Order, Step, Stop},
};
use super::super::kept;
use crate::{
    Route,
    actions::Feedback,
    content::{self, Shared, raster::Frame},
    instances::failure,
    workspace::Session,
};

const READS: [&str; 3] = [
    "kraken.environment.get",
    "kraken.release.get",
    "kraken.entry.get",
];
const WRITES: [&str; 8] = [
    "kraken.schema.list",
    "kraken.draft.list",
    "kraken.draft.create",
    "kraken.draft.get",
    "kraken.draft.add",
    "kraken.draft.patch",
    "kraken.draft.discard",
    "kraken.review.request",
];
const PICTURES: [&str; 4] = [
    "asset.register",
    "asset.get",
    "upload.begin",
    "upload.finish",
];
const INSTALL: &str = "kraken.schema.install_builtins";
const PUBLISH: &str = "kraken.release.publish";

pub(super) fn available(catalog: &[OperationDescriptor]) -> bool {
    READS
        .iter()
        .all(|name| catalog.iter().any(|op| op.name == *name))
}

/// Everything the page read at one time.
#[derive(Clone, Debug, PartialEq)]
struct State {
    now: Published,
    around: Around,
    installed: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct Form {
    /// The entry that the person saw when the form opened.
    from: Published,
    name: String,
    second: String,
    /// The lines hold more than two plain texts.
    rich: bool,
    picture: Option<Picture>,
}

impl Form {
    fn new(now: &Published) -> Self {
        let text = now.text();
        let rich = text.is_err();
        let [name, second] = text.unwrap_or_default();
        Self {
            from: now.clone(),
            name,
            second,
            rich,
            picture: None,
        }
    }

    fn lines(&self) -> Option<[String; 2]> {
        (!self.rich).then(|| [&self.name, &self.second].map(|line| line.trim_end().to_owned()))
    }

    fn ready(&self) -> bool {
        self.lines().is_none_or(|lines| {
            !lines[0].trim().is_empty() && lines.iter().all(|line| entry::problem(line).is_none())
        }) && (self.picture.is_some() || self.lines() != self.from.text().ok())
    }

    fn order(&self, seats: u32) -> Order {
        Order {
            seen: self.from.pins(),
            lines: self.lines(),
            picture: self.picture.as_ref().map(|picture| picture.png.clone()),
            seats,
        }
    }

    fn preview(&self, seats: u32) -> Published {
        let change = Change {
            lines: self.lines(),
            icon: None,
        };
        self.from.preview(&change, seats)
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Run {
    Active(Step),
    Ended(Result<Done, Stop>),
}

/// The form and the running publication belong to the workspace, so another
/// page neither stops them nor loses what was typed.
#[derive(Clone, Copy)]
struct Work {
    form: Signal<Option<Form>>,
    run: Signal<Option<Run>>,
    viewing: Signal<bool>,
    start: Callback<Order>,
}

pub(super) fn provide() {
    let session = use_context::<Session>();
    let feedback = use_context::<Feedback>();
    let mut form = use_signal(|| None::<Form>);
    let mut run = use_signal(|| None::<Run>);
    let viewing = use_signal(|| false);
    let start = use_callback(move |order: Order| {
        if matches!(*run.peek(), Some(Run::Active(_))) {
            return;
        }
        run.set(Some(Run::Active(Step::Checking)));
        spawn(async move {
            let client = session.client.peek().clone();
            let say = |step| run.set(Some(Run::Active(step)));
            let result = publish::run(&client, &order, say).await;
            if let Err(Stop::Failed(error)) = &result
                && error.code == ErrorCode::Unauthorized
            {
                session.expired.call(());
            }
            if result.is_ok() {
                form.set(None);
            }
            if !*viewing.peek() {
                let page = Route::JoiningSettings {
                    network: session.network.map(|id| id.to_string()),
                };
                match &result {
                    Ok(done) => feedback.saved(done.words(), page),
                    Err(stop) => feedback.attention(stop.words(), page),
                }
            }
            run.set(Some(Run::Ended(result)));
        });
    });
    use_context_provider(|| Work {
        form,
        run,
        viewing,
        start,
    });
}

impl Done {
    fn words(&self) -> &'static str {
        match self {
            Self::Seen => "Players see this now.",
            Self::Published => "Published. Players see it within a few seconds.",
            Self::Offline => "Published. Players see it as soon as the network runs.",
            Self::Sent { .. } => "Sent for approval. Players see it once it is published.",
        }
    }
}

impl Stop {
    fn words(&self) -> String {
        match self {
            Self::Changed => {
                "Somebody else changed this in the meantime. Your change was not published.".into()
            }
            Self::Busy(_) => {
                "Something else is being published. Your change was not published. Try again in a moment.".into()
            }
            Self::Refused(error) => format!("This can’t be published: {}", error.message),
            Self::Lost(_) => {
                "The connection was lost. Try again. Studio first looks what players already see.".into()
            }
            Self::Rejected(_) => "Published, but the network could not show it.".into(),
            Self::Slow => "Published, but the network does not show it yet. Try again to look once more.".into(),
            Self::Failed(error) => failure(error),
        }
    }

    fn details(&self) -> Option<&str> {
        match self {
            Self::Busy(error) | Self::Lost(error) => Some(&error.message),
            Self::Rejected(reason) if !reason.is_empty() => Some(reason),
            _ => None,
        }
    }
}

/// A Java text component as styled text. Fonts and actions of the game have
/// no meaning here.
fn pixels(node: &Value) -> Element {
    let color = node["color"].as_str().map(|name| {
        if name.starts_with('#') {
            name.to_owned()
        } else {
            format!("var(--chat-{})", name.replace('_', "-"))
        }
    });
    let decoration = match (node["underlined"] == true, node["strikethrough"] == true) {
        (true, true) => Some("underline line-through"),
        (true, false) => Some("underline"),
        (false, true) => Some("line-through"),
        _ => None,
    };
    let text = ["text", "translate", "keybind"]
        .into_iter()
        .find_map(|key| node[key].as_str())
        .unwrap_or_default();
    rsx! {
        span {
            color,
            font_weight: (node["bold"] == true).then_some("bold"),
            font_style: (node["italic"] == true).then_some("italic"),
            text_decoration: decoration,
            "{text}"
            for part in node["extra"].as_array().into_iter().flatten() { {pixels(part)} }
        }
    }
}

#[component]
fn Icon(frame: Shared<Frame>) -> Element {
    let id = "joining-picture-drawn";
    #[cfg(target_arch = "wasm32")]
    use_effect(use_reactive((&frame,), move |(frame,)| {
        content::viewport::paint(id, &frame.0);
    }));
    rsx! {
        canvas { id, width: "{frame.0.width}", height: "{frame.0.height}", aria_hidden: "true" }
    }
}

#[component]
fn Entry(drawing: Drawing, hash: Option<String>, picture: Option<Vec<u8>>) -> Element {
    let session = use_context::<Session>();
    let stored = use_resource(use_reactive((&hash,), move |(hash,)| async move {
        let bytes = (session.client)().asset_bytes(&hash?).await.ok()?;
        picture::frame(&bytes).map(Shared::new)
    }));
    let chosen = use_memo(use_reactive((&picture,), |(picture,)| {
        picture::frame(&picture?).map(Shared::new)
    }));
    let frame = chosen().or_else(|| stored.read().clone().flatten());
    let empty = frame.is_none();
    let [first, second] = &drawing.lines;
    rsx! {
        figure { class: "join-entry", aria_label: "How the network looks in the server list",
            div { class: "join-entry-picture", "data-empty": "{empty}",
                if let Some(frame) = frame { Icon { frame } }
            }
            div { class: "join-entry-lines",
                div { {pixels(first)} }
                div { {pixels(second)} }
            }
            if let Some(players) = &drawing.players { div { "{players}" } }
        }
    }
}

#[component]
pub(super) fn Listing() -> Element {
    let session = use_context::<Session>();
    let Work {
        mut form,
        mut run,
        mut viewing,
        ..
    } = use_context::<Work>();
    use_hook(|| viewing.set(true));
    use_drop(move || {
        if let Ok(mut viewing) = viewing.try_write() {
            *viewing = false;
        }
    });
    // The catalog is read again all the time. Only other rights matter.
    let rights = use_memo(move || {
        let catalog = session.catalog.read();
        catalog
            .iter()
            .map(|op| op.name.clone())
            .collect::<BTreeSet<_>>()
    });
    let (mut state, since) = kept::use_kept(move || {
        let (client, rights) = ((session.client)(), rights());
        async move {
            let Some(network) = session.network else {
                return Err(ApiError::new(ErrorCode::NotFound, "Choose a network"));
            };
            let can = |name: &str| rights.contains(name);
            let now = publish::published(&client).await?;
            let around = around::load(&client, network, &now, can).await?;
            let installed = !can("kraken.schema.list") || publish::installed(&client).await?;
            Ok(State {
                now,
                around,
                installed,
            })
        }
    });
    let ended = use_memo(move || matches!(*run.read(), Some(Run::Ended(_))));
    use_effect(move || {
        if ended() {
            state.restart();
        }
    });
    let body = match state.read().clone() {
        None => rsx! { Waiting { what: "the server list entry" } },
        Some(Err(error)) => rsx! {
            Trouble { title: "Couldn’t read the server list entry", body: failure(&error),
                on_retry: move |()| state.restart() }
        },
        Some(Ok(state)) => {
            let rights = rights.read();
            let can = |names: &[&str]| names.iter().all(|name| rights.contains(*name));
            let may_change = can(&WRITES);
            let opened = form.read().clone();
            let shown = match &opened {
                Some(form) => form.preview(state.around.seats),
                None => state.now.clone(),
            };
            let label = if state.now.shown().is_some() {
                "Change"
            } else {
                "Add a name and a picture"
            };
            let now = state.now.clone();
            let idle = !matches!(*run.read(), Some(Run::Active(_)));
            rsx! {
                Entry {
                    drawing: shown.drawing(state.around.online, state.around.seats),
                    hash: shown.icon().and_then(|icon| icon["hash"].as_str()).map(str::to_owned),
                    picture: opened.as_ref().and_then(|form| form.picture.as_ref()).map(|p| p.png.clone()),
                }
                Outcome {}
                if may_change && !state.installed && !can(&[INSTALL]) {
                    p { "This network can’t store a name and a picture yet. Ask someone who may approve content to open Content and install the built-in types." }
                } else if may_change {
                    OpenDrafts { around: state.around.clone() }
                    if opened.is_some() {
                        Editor { state: state.clone(), pictures: can(&PICTURES), direct: state.now.approvals == 0 && can(&[PUBLISH]) }
                    } else if idle {
                        div {
                            Button { id: "joining-change", label, on_press: move |()| {
                                run.set(None);
                                form.set(Some(Form::new(&now)));
                            } }
                        }
                    }
                }
            }
        }
    };
    rsx! {
        section { class: "ui-stack",
            h2 { "In the server list" }
            kept::RefreshNotice { since }
            {body}
        }
    }
}

/// The line of progress and what came of it.
#[component]
fn Outcome() -> Element {
    let session = use_context::<Session>();
    let Work {
        mut form, mut run, ..
    } = use_context::<Work>();
    let current = run.read().clone();
    match current {
        None => rsx! {},
        Some(Run::Active(step)) => rsx! {
            p { role: "status", aria_busy: "true", "{step.words()}…" }
        },
        Some(Run::Ended(Ok(done))) => {
            let review = match &done {
                Done::Sent { draft } => Some(review(session, draft)),
                _ => None,
            };
            rsx! {
                div { role: "status", StateText { mood: Mood::Good, text: done.words() } }
                if let Some(href) = review {
                    div { Button { id: "joining-review", label: "Open the review", href } }
                }
            }
        }
        Some(Run::Ended(Err(stop))) => rsx! {
            p { role: "alert", "{stop.words()}" }
            if let Some(reason) = stop.details() {
                Details { label: "Technical details", error: true, p { "{reason}" } }
            }
            if stop == Stop::Changed {
                div {
                    Button { id: "joining-reload", label: "Show the new entry", on_press: move |()| {
                        form.set(None);
                        run.set(None);
                    } }
                }
            }
        },
    }
}

fn review(session: Session, draft: &str) -> String {
    Route::content_review(session.network, ENVIRONMENT, draft).to_string()
}

/// Changes to the same entry that players do not see yet.
#[component]
fn OpenDrafts(around: Around) -> Element {
    let session = use_context::<Session>();
    let Work { run, .. } = use_context::<Work>();
    let sent = match &*run.read() {
        // The chain closes its own draft, or its result already names it.
        Some(Run::Active(_)) => return rsx! {},
        Some(Run::Ended(Ok(Done::Sent { draft }))) => Some(draft.clone()),
        _ => None,
    };
    rsx! {
        for draft in around.waiting.into_iter().filter(|row| Some(&row.draft) != sent.as_ref()).take(3) {
            p { key: "{draft.draft}",
                if draft.ours && draft.in_review {
                    "A change from this page waits for approval. "
                } else if draft.ours {
                    "A change from this page was not finished. "
                } else {
                    "An open draft also changes this entry. "
                }
                Link { to: Route::content_review(session.network, ENVIRONMENT, &draft.draft), "Look at it" }
            }
        }
    }
}

#[component]
fn Editor(state: State, pictures: bool, direct: bool) -> Element {
    let session = use_context::<Session>();
    let Work {
        mut form,
        mut run,
        start,
        ..
    } = use_context::<Work>();
    let mut reading = use_signal(|| false);
    let mut picture_error = use_signal(String::new);
    let mut selection = use_signal(|| 0u64);
    let Some(now) = form.read().clone() else {
        return rsx! {};
    };
    let busy = matches!(*run.read(), Some(Run::Active(_)));
    let mut edit = move |change: &dyn Fn(&mut Form)| {
        if let Some(form) = form.write().as_mut() {
            change(form);
        }
        // The last result says nothing about what is typed now.
        run.set(None);
    };
    let content_page = now.from.shown().map(|entry| {
        Route::content_entry(
            session.network,
            ENVIRONMENT,
            &entry.schema,
            entry.version,
            &entry.id,
        )
    });
    let name_error = if now.name.trim().is_empty() {
        // An empty field of a new form is no mistake yet.
        now.from
            .shown()
            .map(|_| "Give your network a name.".to_owned())
    } else {
        entry::problem(&now.name).map(str::to_owned)
    };
    let order = now.order(state.around.seats);
    let note = now.picture.as_ref().and_then(|p| p.note.clone());
    let action = if direct {
        "Show it to players"
    } else {
        "Ask for approval"
    };
    let ready = now.ready() && session.connected() && !reading();
    rsx! {
        if now.rich {
            p { "These lines use colours or languages. "
                if let Some(to) = content_page { Link { to, "Change them in Content" } }
            }
        } else {
            TextField { id: "joining-name", label: "Name", value: now.name.clone(), required: true, disabled: busy,
                error: name_error, on_edit: move |value: String| edit(&|form| form.name.clone_from(&value)) }
            TextField { id: "joining-second", label: "Second line", value: now.second.clone(), disabled: busy,
                error: entry::problem(&now.second).map(str::to_owned),
                on_edit: move |value: String| edit(&|form| form.second.clone_from(&value)) }
        }
        if pictures {
            div {
                span { class: "ui-file-pick",
                    if reading() { "Reading the picture…" } else { "Choose a picture" }
                    input { key: "{selection}", id: "joining-picture", r#type: "file", accept: ".png",
                        aria_label: "Choose a picture", disabled: busy || reading(),
                        onchange: move |event| {
                            let files = event.files();
                            selection += 1;
                            let Some(file) = files.into_iter().next() else { return };
                            if file.size() > content::MAX_MODEL_BYTES {
                                picture_error.set("Choose a PNG smaller than 16 MiB.".into());
                                return;
                            }
                            reading.set(true);
                            picture_error.set(String::new());
                            spawn(async move {
                                let result = match file.read_bytes().await {
                                    Ok(bytes) => picture::cut(&bytes),
                                    Err(_) => Err("Couldn’t read this picture. Choose it again.".into()),
                                };
                                match result {
                                    Ok(picture) => edit(&|form| form.picture = Some(picture.clone())),
                                    Err(message) => picture_error.set(message),
                                }
                                reading.set(false);
                            });
                        }
                    }
                }
            }
        }
        if !picture_error.read().is_empty() {
            p { role: "alert", class: "ui-field-error", "{picture_error}" }
        }
        if let Some(note) = note { p { "{note}" } }
        for line in state.around.notice() { p { key: "{line}", "{line}" } }
        div { class: "ui-row",
            Button { id: "joining-publish", variant: ButtonVariant::Game, disabled: !ready, loading: busy,
                label: action,
                on_press: move |()| start.call(order.clone()) }
            if !busy {
                Button { id: "joining-cancel", label: "Cancel", variant: ButtonVariant::Quiet, on_press: move |()| {
                    form.set(None);
                    run.set(None);
                } }
            }
        }
    }
}
