//! A pack is built privately from a published version. Sending it makes the
//! files public and lets servers on that version offer them when players join.
mod delivery;
mod report;
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(super) use report::render_draft;

use super::{Cms, View, back, environment_label};
use crate::{confirm::Confirm, content::use_check, live::RefreshNotice};
use atoll_types::{ApiError, Plan};
use atoll_ui::{
    Button, ButtonVariant, Choice, ControlSize, Glyph, Scope, Select,
    page::{Ago, CopyField, Details, Mood, PageHead, StateText, Trouble, Waiting},
};
use dioxus::prelude::*;
use report::{Check, Report};
use serde::Deserialize;
use serde_json::{Value, json};
use std::rc::Rc;

const JAVA: &str = "java-26.4.1";
const COMPATIBILITY: &str = "java-1.21.4";

fn can(cms: Cms, name: &str) -> bool {
    cms.session.catalog.read().iter().any(|op| op.name == name)
}

fn failure(cms: Cms, error: ApiError) -> String {
    read_error(cms, error).message
}

fn read_error(cms: Cms, mut error: ApiError) -> ApiError {
    if error.code == atoll_types::ErrorCode::Unauthorized {
        cms.session.expired.call(());
    }
    if matches!(
        error.code,
        atoll_types::ErrorCode::Unauthorized | atoll_types::ErrorCode::Forbidden
    ) {
        error.message = crate::words::error(error.code).into();
    }
    error
}

#[derive(Clone, PartialEq)]
struct Source {
    id: String,
    draft: bool,
    label: String,
}

impl Source {
    fn input(&self) -> Value {
        if self.draft {
            json!({"draft":self.id})
        } else {
            json!({"release":self.id})
        }
    }

    fn draft(row: &Value, env: &str) -> Option<Self> {
        if row["environment"] != env || !row["status"].is_string() || row["status"] == "discarded" {
            return None;
        }
        let name = row["name"].as_str().unwrap_or_default().trim();
        Some(Self {
            id: row["draft_id"].as_str()?.to_owned(),
            draft: true,
            label: if name.is_empty() {
                "Unpublished changes".into()
            } else {
                format!("{name} · Not published")
            },
        })
    }
}

async fn load(cms: Cms) -> Result<Vec<Source>, ApiError> {
    let scope = json!({"environment":cms.environment()});
    // History starts at the active version. Leave it selected until someone
    // explicitly asks to check an older version or an unpublished change.
    let mut sources = Vec::new();
    for row in cms.pages("release.history", scope.clone()).await? {
        if let Some(id) = row["release_id"].as_str() {
            sources.push(Source {
                id: id.into(),
                draft: false,
                label: format!("Version {}", row["generation"]),
            });
        }
    }
    let changes = cms.pages("draft.list", scope).await?;
    sources.extend(
        changes
            .iter()
            .filter_map(|row| Source::draft(row, &cms.env.read())),
    );
    Ok(sources)
}

#[component]
pub(super) fn Packs() -> Element {
    let cms = use_context::<Cms>();
    let mut choice = use_signal(String::new);
    let mut target = use_signal(|| JAVA.to_owned());
    let busy = use_signal(|| false);
    let (library, mut sources) = use_check(move || load(cms));
    let pending = sources.state().cloned() == UseResourceState::Pending;
    let refresh = use_callback(move |_| {
        if !*busy.peek() {
            sources.restart();
        }
    });
    let state = library.read();
    let rows = state.value.as_ref();
    let selected = rows.and_then(|rows| {
        rows.iter()
            .find(|s| s.id == choice())
            .or_else(|| rows.first())
    });
    rsx! {
        PageHead { title: "Resource pack", back: back(cms),
            summary: rsx! {
                if let Some(source) = selected {
                    span { "{source.label}"
                        if cms.envs.read().len() > 1 { ", {environment_label(&cms.env.read())}" }
                        if target() == COMPATIBILITY { ", Java 1.21.4" }
                    }
                }
            }
        }
        if let Some(at)=state.stale_since() { RefreshNotice {last_success:at,on_retry:refresh} }
        section { class: "k-packs", aria_label: "Resource pack",
            Details { label: "Build options", remember: "content.pack-options",
                div { class: "k-pack-options",
                    if cms.envs.read().len() > 1 {
                        Select { id: "pack-environment", label: "Where", value: cms.environment(), disabled: busy(),
                            options:cms.places(),
                            on_select: move |name| cms.go_in(name, View::Packs) }
                    }
                    if let (Some(rows), Some(source)) = (rows, selected) {
                        Select { id: "pack-source", label: "Content", value: source.id.clone(), disabled: busy(),
                            options: rows.iter().map(|s| Choice::new(&s.id, &s.label)).collect(),
                            on_select: move |id| choice.set(id) }
                        Select { id: "pack-target", label: "Minecraft version", value: target(), disabled: busy(),
                            options: vec![Choice::new(JAVA, "Java 26.4.1"), Choice::new(COMPATIBILITY, "Java 1.21.4 · Build only")],
                            on_select: move |id| target.set(id) }
                    }
                    Button { id:"kr-pack-refresh", label: "Refresh", icon: Glyph::Retry, disabled: busy() || pending, on_press: refresh }
                }
                if selected.is_some_and(|source| source.draft) {
                    p { class:"k-pack-note", "The preview uses the last saved changes." }
                }
            }
            if let Some(source) = selected {
                for selected in [source.clone()] {
                    Build { key: "{selected.id}/{target}", source: selected.clone(), target: target(), busy,
                        checked:state.last_success, outdated:pending || state.error.is_some() }
                }
            } else if let Some(error) = &state.error {
                Trouble { title: "Couldn’t load the content", body: error.message.clone(), on_retry: refresh }
            } else if rows.is_none() {
                Waiting { what: "content" }
            } else {
                p { "Save something in Content to preview its resource pack." }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Build,
    Send,
}

impl Action {
    fn operation(self) -> &'static str {
        match self {
            Self::Build => "pack.build",
            Self::Send => "pack.publish",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Build => "Build pack",
            Self::Send => "Send to players",
        }
    }

    fn sentences(self, plan: &Plan) -> Vec<String> {
        match self {
            Self::Build => {
                let mut lines = vec!["Atoll will build and check the pack.".into()];
                if let Some(count) = plan.impact.changes["entries"].as_u64() {
                    lines[0] = format!(
                        "Atoll will build and check the pack from {}.",
                        atoll_ui::format_quantity(count as usize, "definition", "definitions")
                    );
                }
                lines.push("The files stay private until you send the pack.".into());
                lines
            }
            Self::Send => vec![
                "The files become public.".into(),
                "Servers using this version will offer the pack when players join.".into(),
                "This won’t switch any server to a different version.".into(),
            ],
        }
    }

    fn permission(self) -> &'static str {
        match self {
            Self::Build => "Ask someone with publishing rights to build the pack.",
            Self::Send => "Ask someone with publishing rights to send the pack.",
        }
    }
}

#[component]
fn Build(
    source: Source,
    target: String,
    mut busy: Signal<bool>,
    checked: Option<atoll_types::Timestamp>,
    outdated: bool,
) -> Element {
    let cms = use_context::<Cms>();
    let notices = use_context::<crate::actions::Feedback>();
    let input = json!({"source":source.input(),"target":target});
    let (result, mut report) = use_check(use_reactive((&checked,), move |_| {
        let input = input.clone();
        async move {
            (cms.session.client)()
                .read::<Check>("pack.check", &input)
                .await
                .map(|response| Rc::new(response.output))
                .map_err(|e| read_error(cms, e))
        }
    }));
    let state = result.read();
    let unchecked =
        outdated || report.state().cloned() == UseResourceState::Pending || state.error.is_some();
    let mut review = use_signal(|| None::<(Action, Plan, Value)>);
    let mut activity = use_signal(|| "");
    let mut notice = use_signal(String::new);
    let args = json!({"release":source.id,"target":target});
    let plan = use_callback(move |action: Action| {
        if *busy.peek()
            || unchecked
            || review.peek().is_some()
            || !cms.connected()
            || !can(cms, action.operation())
        {
            return;
        }
        let args = args.clone();
        busy.set(true);
        activity.set("Preparing your changes…");
        notice.set(String::new());
        spawn(async move {
            match (cms.session.client)().plan(action.operation(), &args).await {
                Ok(plan) => review.set(Some((action, plan, args))),
                Err(e) => notice.set(failure(cms, e)),
            }
            busy.set(false);
            activity.set("");
        });
    });
    let apply = move |approved: Plan| {
        let Some((action, plan, args)) = review() else {
            return;
        };
        if *busy.peek()
            || unchecked
            || !cms.connected()
            || !can(cms, action.operation())
            || approved.plan_id != plan.plan_id
            || approved.digest != plan.digest
        {
            return;
        }
        busy.set(true);
        activity.set(match action {
            Action::Send => "Making the pack available…",
            Action::Build => "Building the pack…",
        });
        notice.set(String::new());
        spawn(async move {
            let client = (cms.session.client)().confirm(&approved.digest);
            match client
                .apply::<Value>(action.operation(), &args, approved.plan_id, None)
                .await
            {
                Err(e) => notice.set(failure(cms, e)),
                Ok(_) => notices.saved(
                    match action {
                        Action::Build => "Resource pack built privately.",
                        Action::Send => "Resource pack ready for players.",
                    },
                    View::Packs.route(Some(cms.network), cms.env),
                ),
            }
            // Even a lost response may have committed. Inspect the selected
            // source again before offering another build or send.
            review.set(None);
            report.restart();
            busy.set(false);
            activity.set("");
        });
    };
    let blocked = busy() || unchecked || !cms.connected();
    let next = state
        .value
        .as_ref()
        .and_then(|data| data.action(&source))
        .filter(|action| !blocked && review.read().is_none() && can(cms, action.operation()));
    let start = use_callback(move |()| {
        if let Some(action) = next {
            plan.call(action);
        }
    });
    crate::actions::use_actions(
        next.into_iter()
            .map(|action| {
                crate::actions::Action::callback(
                    action.label(),
                    "Content · Resource pack",
                    Glyph::Box,
                    start,
                )
            })
            .collect(),
    );
    rsx! {
        if review.read().is_none() {
            if !activity().is_empty() {
                p { role: "status", "{activity}" }
            }
            if !notice.read().is_empty() {
                p { role: "alert", class: "k-pack-problem", "{notice}" }
            }
        }
        if let Some(at)=state.stale_since() { RefreshNotice {last_success:at,on_retry:move |_|report.restart()} }
        match (&state.value,&state.error) {
            (None,None) => rsx! { Waiting { what: "the pack report" } },
            (None,Some(error)) => rsx! {
                Trouble { title: "Couldn’t check the pack", body: error.message.clone(),
                    on_retry: move |_| report.restart() }
            },
            (Some(data),_) => rsx! {
                Report { data: data.clone(), source: source.clone(), network: cms.network, environment: cms.environment(),
                    actions: rsx! {
                        if let Some(action) = data.action(&source) {
                            if can(cms,action.operation()) {
                                Button { label: action.label(), variant: ButtonVariant::Game,
                                    disabled: blocked || review.read().is_some(),
                                    on_press: start }
                            } else {
                                p { class: "k-pack-note", "{action.permission()}" }
                            }
                        }
                    }
                }
                if data.published {
                    delivery::Delivery { source: source.clone(), data: data.clone(), target: target.clone() }
                } else {
                    {report::technical(data, &source, rsx! {})}
                }
            }
        }
        if let Some((action, plan, _)) = review() {
            Confirm { plan: plan.clone(), action: action.label(),
                scope: {
                    let target = if target == JAVA { "Java 26.4.1" } else { "Java 1.21.4" };
                    Scope {
                        network: cms.network(),
                        environment: environment_label(&cms.env.read()),
                        target: format!("{}, {target}",source.label),
                    }
                },
                sentences: action.sentences(&plan),
                pending: busy().then(|| activity().to_owned()),
                connected: cms.connected(), disabled: unchecked || !can(cms, action.operation()),
                on_confirm: apply, on_cancel: move |_| review.set(None)
            }
        }
    }
}
