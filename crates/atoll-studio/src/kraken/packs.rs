//! Release-local pack reports in the current Kraken network and environment.
mod delivery;
mod report;
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(super) use report::render_draft;

use super::{Cms, View};
use crate::control;
use atoll_types::{ApiError, Plan};
use atoll_ui::{
    Button, ButtonVariant, Card, Choice, ControlSize, EmptyKind, EmptyState, Glyph, Progress,
    ProgressVariant, Select, Spinner, Tag, TagTone,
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
    if error.code == atoll_types::ErrorCode::Unauthorized {
        cms.session.expired.call(());
    }
    error.message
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
}

#[derive(Deserialize)]
struct Published {
    release: String,
    target: String,
}

struct Board {
    sources: Vec<Source>,
    published: Vec<Published>,
}

async fn load(cms: Cms) -> Result<Board, ApiError> {
    let scope = json!({"environment":cms.environment()});
    let mut sources = Vec::new();
    for row in cms.pages("release.history", scope.clone()).await? {
        if let Some(id) = row["release_id"].as_str() {
            sources.push(Source {
                id: id.into(),
                draft: false,
                label: format!("Release {} · {id}", row["generation"]),
            });
        }
    }
    for row in cms.pages("draft.list", scope).await? {
        if row["environment"] == cms.env
            && row["status"].is_string()
            && row["status"] != "discarded"
            && let Some(id) = row["draft_id"].as_str()
        {
            let name = row["name"].as_str().unwrap_or(id);
            sources.push(Source {
                id: id.into(),
                draft: true,
                label: format!("Draft · {name}"),
            });
        }
    }
    let published = control::list(&(cms.session.client)(), "pack.list", json!({})).await?;
    Ok(Board { sources, published })
}

#[component]
pub(super) fn Packs() -> Element {
    let cms = use_context::<Cms>();
    let mut choice = use_signal(String::new);
    let mut target = use_signal(|| JAVA.to_owned());
    let mut generation = use_signal(|| 0u64);
    let busy = use_signal(|| false);
    let mut board =
        use_resource(move || async move { load(cms).await.map_err(|e| failure(cms, e)) });
    let refresh = use_callback(move |_| {
        generation += 1;
        board.restart();
    });
    let state = board.read();
    let data = match state.as_ref() {
        Some(Ok(board)) => board,
        Some(Err(message)) => {
            return rsx! {
                EmptyState{kind:EmptyKind::Unavailable,title:"Cannot open resource packs",guidance:message.clone(),
                    action:rsx!{Button{label:"Retry",on_press:refresh}}}
            };
        }
        None => return rsx! {Spinner{label:"Loading release packs…"}},
    };
    let selected = data
        .sources
        .iter()
        .find(|s| s.id == choice())
        .or_else(|| data.sources.first());
    rsx! {
        section {class:"k-stack",aria_label:"Resource packs",
            div {class:"ui-row",
                h2 {"Resource packs"}
                Button{label:"Refresh packs",icon:Glyph::Retry,disabled:busy(),on_press:refresh}
            }
            if let Some(source)=selected {
                div {class:"ui-row",
                    Select{id:"pack-source",label:"Release or saved draft",value:source.id.clone(),disabled:busy(),
                        options:data.sources.iter().map(|s|Choice::new(&s.id,&s.label)).collect::<Vec<_>>(),
                        on_select:move |id|choice.set(id)}
                    Select{id:"pack-target",label:"Java target",value:target(),disabled:busy(),
                        options:vec![Choice::new(JAVA,"Java 26.4.1"),Choice::new(COMPATIBILITY,"Java 1.21.4 · compiler only")],
                        on_select:move |id|target.set(id)}
                }
                for selected in [source.clone()] {
                    Build {key:"{selected.id}/{target}/{generation}",source:selected.clone(),target:target(),busy,
                        published:data.published.iter().any(|p|p.release==selected.id && p.target==target()),on_refresh:refresh}
                }
            }else{
                EmptyState{kind:EmptyKind::FirstUse,title:"No releases or drafts here",
                    guidance:"Save a draft to check its pack, or choose another environment.",
                    action:rsx!{Button{label:"Open explorer",on_press:move |_|cms.go(View::Explorer)}}}
            }
        }
    }
}

async fn check(cms: Cms, input: Value) -> Result<Rc<Check>, String> {
    (cms.session.client)()
        .read::<Check>("pack.check", &input)
        .await
        .map(|response| Rc::new(response.output))
        .map_err(|e| failure(cms, e))
}

#[component]
fn Build(
    source: Source,
    target: String,
    published: bool,
    mut busy: Signal<bool>,
    on_refresh: EventHandler<()>,
) -> Element {
    let cms = use_context::<Cms>();
    let mut report = use_signal(|| None::<Rc<Check>>);
    let mut review = use_signal(|| None::<(String, Plan, Value)>);
    let mut activity = use_signal(|| "");
    let mut notice = use_signal(String::new);
    let input = json!({"source":source.input(),"target":target});
    let run = use_callback(move |_| {
        if *busy.peek() {
            return;
        }
        let input = input.clone();
        busy.set(true);
        activity.set("Checking target and compiling frozen content…");
        notice.set(String::new());
        report.set(None);
        review.set(None);
        spawn(async move {
            match check(cms, input).await {
                Ok(data) => report.set(Some(data)),
                Err(message) => notice.set(message),
            }
            busy.set(false);
            activity.set("");
        });
    });
    let args = json!({"release":source.id,"target":target});
    let plan = use_callback(move |name: &'static str| {
        if *busy.peek() {
            return;
        }
        let args = args.clone();
        busy.set(true);
        activity.set("Preparing the review…");
        notice.set(String::new());
        spawn(async move {
            match (cms.session.client)().plan(name, &args).await {
                Ok(plan) => review.set(Some((name.into(), plan, args))),
                Err(e) => notice.set(failure(cms, e)),
            }
            busy.set(false);
            activity.set("");
        });
    });
    let apply = move |_| {
        let Some((name, plan, args)) = review() else {
            return;
        };
        if *busy.peek() {
            return;
        }
        busy.set(true);
        activity.set(if name == "pack.publish" {
            "Verifying and publishing ZIPs…"
        } else {
            "Building and verifying private archives…"
        });
        notice.set(String::new());
        spawn(async move {
            let client = (cms.session.client)().confirm(&plan.digest);
            match client
                .apply::<Value>(&name, &args, plan.plan_id, None)
                .await
            {
                Ok(_) => {
                    review.set(None);
                    busy.set(false);
                    activity.set("");
                    if name == "pack.publish" {
                        on_refresh.call(());
                    } else {
                        run.call(());
                    }
                }
                Err(e) => {
                    if !e.retryable {
                        review.set(None);
                    }
                    notice.set(failure(cms, e));
                    busy.set(false);
                    activity.set("");
                }
            }
        });
    };
    let blocked = busy() || !cms.connected();
    rsx! {
        div {class:"k-stack",
            div {class:"ui-row",
                if published {Tag{label:"Published",tone:TagTone::Green}}
                if source.draft {
                    p {class:"ui-caption","A draft check uses the last saved edits. Only immutable releases can be staged."}
                }
                Button{label:if published {"Inspect published pack"}else{"Check pack"},icon:Glyph::Box,
                    disabled:blocked || review.read().is_some() || !can(cms,"pack.check"),on_press:run}
            }
            if !activity().is_empty(){
                p {role:"status","{activity}"}
                Progress {label:activity(),variant:ProgressVariant::Pixel}
            }
            if !notice.read().is_empty(){p {role:"alert","{notice}"}}
            if let Some(data)=report() {
                Report {data:data.clone(),source:source.clone(),on_open:move |view|cms.go(view)}
                if !source.draft && data.summary.is_some() && review.read().is_none() {
                    if !data.pinned && can(cms,"pack.build"){
                        Button {label:"Review private build",disabled:blocked,on_press:move |_|plan.call("pack.build")}
                    }else if data.pinned && !data.published && data.profile.playable && can(cms,"pack.publish"){
                        Button {label:"Review publication",disabled:blocked,on_press:move |_|plan.call("pack.publish")}
                    }
                }
            }
            if let Some((name,plan,_))=review(){
                Card {title:if name=="pack.publish"{"Make these ZIPs public?"}else{"Pin this private build?"},
                    div {class:"k-stack",
                        p {"{source.label} · {target}"}
                        if name=="pack.publish" {
                            p {"Publication exposes the verified ZIPs at immutable URLs. The active environment stays unchanged. Players see a new offer only on servers that already run this release."}
                        }else{
                            p {"The build is bound to this release and target. Its archives stay private until publication."}
                        }
                        for warning in plan.impact.warnings {p {"{warning}"}}
                        div {class:"ui-row",
                            Button{label:if name=="pack.publish"{"Publish ZIPs"}else{"Build privately"},variant:ButtonVariant::Primary,disabled:blocked,on_press:apply}
                            Button{label:"Cancel",disabled:busy(),on_press:move |_|review.set(None)}
                        }
                    }
                }
            }
            if published {
                delivery::Delivery {release:source.id.clone(),target:target.clone()}
            }
        }
    }
}
