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
    publish::{DOOR, Done, ENVIRONMENT, Order, Step, Stop},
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
const WRITES: [&str; 9] = [
    "kraken.schema.list",
    "kraken.draft.list",
    "kraken.draft.create",
    "kraken.draft.get",
    "kraken.draft.entry",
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

/// Where a link from Content leads, if this account can see the listing.
pub(crate) fn target(catalog: &[OperationDescriptor]) -> Option<&'static str> {
    available(catalog).then_some(ENVIRONMENT)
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
    /// The own change that players do not see yet, where the form began.
    mine: Option<Change>,
    /// The own drafts that this form takes the place of.
    replaces: Vec<String>,
    /// The lines when the form opened.
    start: Option<[String; 2]>,
    /// Unsent plain text that no longer fits the published listing.
    displaced: Option<[String; 2]>,
    /// Something else was published while the form was open.
    moved: bool,
}

impl Form {
    fn new(state: &State) -> Self {
        Self::begin(&state.now, &state.around)
    }

    fn begin(now: &Published, around: &Around) -> Self {
        let mine = around.mine.clone();
        let text = now.text();
        let rich = text.is_err();
        let lines = mine.as_ref().and_then(|change| change.lines.clone());
        let [name, second] = match text {
            Ok(text) => lines.unwrap_or(text),
            Err(()) => Default::default(),
        };
        let mut form = Self {
            from: now.clone(),
            name,
            second,
            rich,
            picture: None,
            mine,
            replaces: around.replaces.clone(),
            start: None,
            displaced: None,
            moved: false,
        };
        form.start = form.lines();
        form
    }

    /// The form on what is published now, or `None` if that is where it
    /// began. A chosen picture and typed lines go along.
    fn follow(&self, state: &State) -> Option<Self> {
        if self.from.pins() == state.now.pins() {
            return None;
        }
        // A refresh may also discover a draft from another tab. Only opening
        // the form afresh can choose to start from that draft.
        let mut next = if self.replaces == state.around.replaces {
            Self::new(state)
        } else {
            Self::begin(&state.now, &Around::default())
        };
        next.displaced.clone_from(&self.displaced);
        if next.rich && self.lines() != self.start {
            next.displaced = Some([self.name.clone(), self.second.clone()]);
        }
        // Our own publication, whose answer came late, is no surprise.
        let picture = self
            .picture
            .as_ref()
            .map(|picture| blake3::hash(&picture.png).to_hex().to_string());
        let same_picture = picture.is_none()
            || picture.as_deref() == state.now.icon().and_then(|icon| icon["hash"].as_str());
        let same_lines =
            self.lines() == self.start || self.lines().as_ref() == state.now.text().as_ref().ok();
        if same_picture && same_lines {
            return Some(next);
        }
        if !same_picture {
            next.picture.clone_from(&self.picture);
        }
        if let (Some([name, second]), false) = (&self.start, next.rich) {
            if self.name.trim_end() != name {
                next.name.clone_from(&self.name);
            }
            if self.second.trim_end() != second {
                next.second.clone_from(&self.second);
            }
        }
        next.moved = true;
        Some(next)
    }

    fn icon(&self) -> Option<Value> {
        self.mine.as_ref()?.icon.clone()
    }

    /// Whether the person typed or chose something.
    fn touched(&self) -> bool {
        self.picture.is_some() || self.lines() != self.start
    }

    fn lines(&self) -> Option<[String; 2]> {
        (!self.rich).then(|| [&self.name, &self.second].map(|line| line.trim_end().to_owned()))
    }

    /// `resend` lets an own change that waits go to the players as it is.
    fn ready(&self, resend: bool) -> bool {
        self.lines().is_none_or(|lines| {
            !lines[0].trim().is_empty() && lines.iter().all(|line| entry::problem(line).is_none())
        }) && (self.touched() || resend && self.mine.is_some())
    }

    fn order(&self, seats: u32, door: bool) -> Order {
        Order {
            seen: self.from.pins(),
            lines: self.lines(),
            icon: self.icon(),
            picture: self.picture.as_ref().map(|picture| picture.png.clone()),
            replaces: self.replaces.clone(),
            seats,
            door,
        }
    }

    fn preview(&self, seats: u32) -> Published {
        let change = Change {
            lines: self.lines(),
            icon: self.icon(),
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
    /// What was published last from here, until the page has read it again.
    last: Signal<Option<Form>>,
    start: Callback<Order>,
}

pub(super) fn provide() {
    let session = use_context::<Session>();
    let feedback = use_context::<Feedback>();
    let mut form = use_signal(|| None::<Form>);
    let mut run = use_signal(|| None::<Run>);
    let viewing = use_signal(|| false);
    let mut last = use_signal(|| None::<Form>);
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
            if let Ok(done) = &result {
                let sent = form.take();
                last.set(sent.filter(|_| done.review().is_none()));
            }
            if !*viewing.peek() {
                let page = Route::JoiningSettings {
                    network: session.network.map(|id| id.to_string()),
                };
                match &result {
                    Ok(done) => feedback.saved(format!("Server list: {}", done.words()), page),
                    Err(stop) => feedback.attention(format!("Server list: {}", stop.words()), page),
                }
            }
            run.set(Some(Run::Ended(result)));
        });
    });
    use_context_provider(|| Work {
        form,
        run,
        viewing,
        last,
        start,
    });
}

impl Done {
    /// The draft that somebody still has to look at.
    fn review(&self) -> Option<&str> {
        match self {
            Self::Sent { draft } | Self::Confirm { draft } => Some(draft),
            _ => None,
        }
    }

    fn words(&self) -> &'static str {
        match self {
            Self::Seen => "Players see this now.",
            Self::Published => "Published. Players see it within a few seconds.",
            Self::Offline => "Published. Players see it as soon as the network runs.",
            Self::Closed => "Players see this when the network is open again.",
            Self::Confirm { .. } => "Checked. Players see it once it is confirmed in the review.",
            Self::Sent { .. } => "Sent for approval. Players see it once it is published.",
        }
    }
}

/// What the button leads to.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Way {
    Publish,
    /// The network is live, and the review asks for the last word.
    Confirm,
    Ask,
}

impl Way {
    fn new(now: &Published, may_publish: bool) -> Self {
        match (now.approvals == 0 && may_publish, now.live) {
            (true, false) => Self::Publish,
            (true, true) => Self::Confirm,
            (false, _) => Self::Ask,
        }
    }

    fn words(self) -> &'static str {
        match self {
            Self::Publish => "Show it to players",
            Self::Confirm => "Check it and open the review",
            Self::Ask => "Ask for approval",
        }
    }
}

impl Stop {
    fn words(&self) -> String {
        match self {
            Self::Changed => {
                "This was changed in the meantime. Your change was not published.".into()
            }
            Self::Busy(_) => {
                "Something else is being published. Your change was not published. Try again when that is finished.".into()
            }
            Self::Refused(error) => format!("This can’t be published: {}", error.message),
            Self::Lost(_) => {
                "The connection was lost. Try again. Studio checks first what players already see.".into()
            }
            Self::Rejected(_) => "Published, but the network could not show it.".into(),
            Self::Slow => "Published, but the network does not show it yet. Try again to look once more.".into(),
            Self::Failed(error) => failure(error),
        }
    }

    /// Whether the same press again finds out how it ended.
    fn unclear(&self) -> bool {
        matches!(self, Self::Lost(_) | Self::Slow | Self::Rejected(_))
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
    let id = "listing-picture-drawn";
    #[cfg(target_arch = "wasm32")]
    use_effect(use_reactive((&frame,), move |(frame,)| {
        content::viewport::paint(id, &frame.0);
    }));
    rsx! {
        canvas { id, width: "{frame.0.width}", height: "{frame.0.height}", aria_hidden: "true" }
    }
}

/// Render just the entry open in Content, even if a different listing is
/// live. Sample counts keep this independent of the live proxy and servers.
pub(crate) fn example(schema: &str, payload: Value) -> Element {
    let sample = entry::Entry {
        id: String::new(),
        schema: schema.to_owned(),
        version: entry::VERSION,
        revision: 0,
        payload,
    };
    let mut shown = Published::default();
    match schema {
        entry::LIST => shown.list = Some(sample),
        entry::MOTD => shown.motd = Some(sample),
        _ => return rsx! {},
    }
    let hash = shown
        .icon()
        .and_then(|icon| icon["hash"].as_str())
        .map(str::to_owned);
    rsx! { Entry {drawing:shown.drawing(Some(7),20),hash,room:shown.room()} }
}

#[component]
fn Entry(drawing: Drawing, hash: Option<String>, picture: Option<Vec<u8>>, room: usize) -> Element {
    let session = use_context::<Session>();
    let stored = use_resource(use_reactive((&hash,), move |(hash,)| async move {
        let bytes = (session.client)().asset_bytes(&hash?).await.ok()?;
        Some((picture::frame(&bytes).map(Shared::new)?, bytes.len()))
    }));
    let chosen = use_memo(use_reactive((&picture,), |(picture,)| {
        let bytes = picture?;
        Some((picture::frame(&bytes).map(Shared::new)?, bytes.len()))
    }));
    let found = chosen().or_else(|| stored.read().clone().flatten());
    let large = found.as_ref().is_some_and(|(_, size)| *size > room);
    let frame = found.filter(|_| !large).map(|(frame, _)| frame);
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
        if large {
            p { "Players don’t see the picture, because it is too large beside these texts. Choose one with fewer details." }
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
        last,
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
    // Content is a click away, and other people publish as well.
    use_effect(move || {
        let Some(Ok(state)) = state.read().clone() else {
            return;
        };
        if matches!(*run.peek(), Some(Run::Active(_))) {
            return;
        }
        let next = form.peek().as_ref().and_then(|form| form.follow(&state));
        if let Some(next) = next {
            form.set(Some(next));
        }
    });
    let body = match state.read().clone() {
        None => rsx! { Waiting { what: "the server list" } },
        Some(Err(error)) => rsx! {
            Trouble { title: "Couldn’t read what the server list shows", body: failure(&error),
                on_retry: move |()| state.restart() }
        },
        Some(Ok(state)) => {
            let rights = rights.read();
            let can = |names: &[&str]| names.iter().all(|name| rights.contains(*name));
            let may_change = can(&WRITES);
            let opened = form.read().clone();
            // A publication raises the generation, so an older answer is the
            // state before it.
            let drawn = opened.clone().or_else(|| {
                last.read()
                    .clone()
                    .filter(|form| form.from.generation >= state.now.generation)
            });
            let shown = match &drawn {
                Some(form) => form.preview(state.around.seats),
                None => state.now.clone(),
            };
            let label = if state.now.shown().is_some() {
                "Change name and picture"
            } else {
                "Add a name and a picture"
            };
            let opens = Form::new(&state);
            let idle = !matches!(*run.read(), Some(Run::Active(_)));
            rsx! {
                Entry {
                    room: shown.room(),
                    drawing: shown.drawing(state.around.online, state.around.seats),
                    hash: shown.icon().and_then(|icon| icon["hash"].as_str()).map(str::to_owned),
                    picture: drawn.as_ref().and_then(|form| form.picture.as_ref()).map(|p| p.png.clone()),
                }
                if state.around.closed && !matches!(*run.read(), Some(Run::Ended(Ok(Done::Closed)))) {
                    p { "The network is closed. Players see this when it is open again." }
                }
                Outcome {}
                if may_change && !state.installed && !can(&[INSTALL]) {
                    p { "This network can’t store a name and a picture yet. Somebody who may approve content can open Content and press “Install built-in types”." }
                } else if may_change {
                    OpenDrafts { around: state.around.clone() }
                    if opened.is_some() {
                        Editor { state: state.clone(), pictures: can(&PICTURES), way: Way::new(&state.now, can(&[PUBLISH])), door: can(&[DOOR]) }
                    } else if idle {
                        div {
                            Button { id: "listing-change", label, on_press: move |()| {
                                run.set(None);
                                form.set(Some(opens.clone()));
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
    let Work { run, .. } = use_context::<Work>();
    let current = run.read().clone();
    match current {
        None => rsx! {},
        Some(Run::Active(step)) => rsx! {
            p { role: "status", aria_busy: "true", "{step.words()}…" }
        },
        Some(Run::Ended(Ok(done))) => {
            let review = done.review().map(|draft| review(session, draft));
            rsx! {
                div { role: "status", StateText { mood: Mood::Good, text: done.words() } }
                if let Some(href) = review {
                    div { Button { id: "listing-review", label: "Open the review", href } }
                }
            }
        }
        Some(Run::Ended(Err(stop))) => rsx! {
            p { role: "alert", "{stop.words()}" }
            if let Some(reason) = stop.details() {
                Details { label: "Technical details", error: true, p { "{reason}" } }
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
        Some(Run::Ended(Ok(done))) => done.review().map(str::to_owned),
        _ => None,
    };
    rsx! {
        for draft in around.waiting.into_iter().filter(|row| Some(&row.draft) != sent.as_ref()).take(3) {
            p { key: "{draft.draft}",
                "{draft.words()} "
                Link { to: Route::content_review(session.network, ENVIRONMENT, &draft.draft), "Look at it" }
            }
        }
    }
}

#[component]
fn Editor(state: State, pictures: bool, way: Way, door: bool) -> Element {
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
    if let Some([first, second]) = now.displaced {
        return rsx! {
            div { role: "alert",
                p { "Someone published formatting or translations. Copy your unsaved lines before continuing." }
                pre { "{first}\n{second}" }
            }
            div { class: "ui-row",
                if let Some(to) = content_page { Link { to, "Open in Content" } }
                Button { id: "listing-discard-lines", label: "Discard my unsaved lines",
                    variant: ButtonVariant::Destructive,
                    on_press: move |_| edit(&|form| form.displaced = None) }
            }
        };
    }
    let name_error = if now.name.trim().is_empty() {
        // An empty field of a new form is no mistake yet.
        now.from
            .shown()
            .map(|_| "Give your network a name.".to_owned())
    } else {
        entry::problem(&now.name).map(str::to_owned)
    };
    let order = now.order(state.around.seats, door);
    let note = now.picture.as_ref().and_then(|p| p.note.clone());
    let (unclear, refused) = match &*run.read() {
        Some(Run::Ended(Err(stop))) => (stop.unclear(), *stop == Stop::Changed),
        _ => (false, false),
    };
    let ready = (now.ready(way != Way::Ask) || unclear) && session.connected() && !reading();
    rsx! {
        if now.moved && !refused && !busy {
            p { "This was changed while the form was open. The drawing shows it with your change." }
        }
        if now.mine.is_some() {
            p { "This starts from your last change, which players don’t see yet, and takes its place." }
        }
        if now.rich {
            p { "These lines use colours, languages or live values. "
                if let Some(to) = content_page { Link { to, "Change them in Content" } }
            }
        } else {
            TextField { id: "listing-name", label: "Name", value: now.name.clone(), required: true, disabled: busy,
                error: name_error, on_edit: move |value: String| edit(&|form| form.name.clone_from(&value)) }
            TextField { id: "listing-second", label: "Second line", value: now.second.clone(), disabled: busy,
                error: entry::problem(&now.second).map(str::to_owned),
                on_edit: move |value: String| edit(&|form| form.second.clone_from(&value)) }
        }
        if pictures {
            div {
                span { class: "ui-file-pick",
                    if reading() { "Reading the picture…" } else { "Choose a PNG picture" }
                    // A new input takes the same file again after a repair.
                    for visit in [selection()] {
                        input { key: "{visit}", id: "listing-picture", r#type: "file", accept: ".png",
                            aria_label: "Choose a PNG picture", disabled: busy || reading(),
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
        }
        if !picture_error.read().is_empty() {
            p { role: "alert", class: "ui-field-error", "{picture_error}" }
        }
        if let Some(note) = note { p { "{note}" } }
        if now.from.list.is_none() {
            p { "The list then always shows {state.around.seats} places. You can change that number in Content." }
        }
        for line in state.around.notice() { p { key: "{line}", "{line}" } }
        div { class: "ui-row",
            Button { id: "listing-publish", variant: ButtonVariant::Game, disabled: !ready, loading: busy,
                label: way.words(),
                on_press: move |()| start.call(order.clone()) }
            if !busy {
                Button { id: "listing-cancel", label: "Cancel", variant: ButtonVariant::Quiet, on_press: move |()| {
                    form.set(None);
                    run.set(None);
                } }
            }
        }
    }
}
