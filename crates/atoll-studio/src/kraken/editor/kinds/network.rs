//! Content destinations and schedules. The proxy's live joining policy is
//! a separate operation and must never be changed by an autosave.

mod time;

use atoll_types::{
    Timestamp,
    access::{Access, AccessView},
};
use atoll_ui::{Button, ButtonVariant, Choice, ControlSize, Select, TextField};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{Kind, Page};
use crate::{
    Route,
    kraken::{
        Cms,
        editor::{
            Fields, child,
            controls::{Amount, Atlas, MoreOptions, at, picker::EntryPicker, problem},
            fields::{Definition, Errors, Form},
            settle, slug,
        },
        names::words,
    },
};
use time::{Window, hour_after, read, summary};

pub(super) const KIND: Kind = Kind {
    schema: "atoll.network_settings",
    page: |page| rsx! { Network {page} },
    check,
    name,
    shown: &[
        "/routes",
        "/maintenance/message",
        "/maintenance/starts_at",
        "/maintenance/ends_at",
        "/maintenance/allowed_roles",
    ],
    more: &[
        "/events/*/route",
        "/events/*/starts_at",
        "/events/*/ends_at",
        "/flags/*/rule",
        "/flags/*/starts_at",
        "/flags/*/ends_at",
    ],
    technical: &[],
};

fn name(_: &Value, path: &str) -> Option<String> {
    let mut parts = path.split('/').skip(1);
    let kind = parts.next()?;
    let title = match kind {
        "maintenance" => "Maintenance".to_owned(),
        "routes" | "events" | "flags" => words(parts.next()?),
        _ => return None,
    };
    Some(match parts.next() {
        Some("starts_at") => format!("Start of {title}"),
        Some("ends_at") => format!("End of {title}"),
        Some("message") => "Maintenance text".into(),
        Some("route") => format!("Where {title} takes place"),
        _ => title,
    })
}

fn check(_: &Definition, document: &Value) -> Errors {
    let mut errors = Errors::new();
    let mut check_window = |path: &str, window: &Value, optional: bool| {
        let start = read(&window["starts_at"]);
        let end = read(&window["ends_at"]);
        if start.is_none() {
            errors.insert(
                format!("{path}/starts_at"),
                "Choose a start date and time.".into(),
            );
        }
        if end.is_none() && (!optional || !window["ends_at"].is_null()) {
            errors.insert(
                format!("{path}/ends_at"),
                "Choose an end date and time.".into(),
            );
        } else if start.zip(end).is_some_and(|(start, end)| start >= end) {
            errors.insert(
                format!("{path}/ends_at"),
                "Choose an end after the start.".into(),
            );
        }
    };
    if document["maintenance"].is_object() {
        check_window("/maintenance", &document["maintenance"], false);
    }
    for kind in ["events", "flags"] {
        for (key, window) in document[kind].as_object().into_iter().flatten() {
            check_window(&child(&format!("/{kind}"), key), window, kind == "flags");
        }
    }
    for (key, event) in document["events"].as_object().into_iter().flatten() {
        if event["route"]
            .as_str()
            .and_then(|route| document["routes"].get(route))
            .is_none()
        {
            errors.insert(
                format!("{}/route", child("/events", key)),
                "Choose where players can go.".into(),
            );
        }
    }
    errors
}

fn places(document: &Value) -> Vec<Choice> {
    document["routes"]
        .as_object()
        .into_iter()
        .flat_map(|map| map.keys())
        .map(|key| Choice::new(key, words(key)))
        .collect()
}

#[component]
fn Destinations(form: Form) -> Element {
    let mut body = form.body;
    let atlas = use_context::<Atlas>();
    let world = atlas.read();
    let routes = at(&form, "/routes");
    let servers = world
        .servers
        .iter()
        .map(|s| Choice::new(&s.id, &s.name))
        .collect::<Vec<_>>();
    let mut add = vec![Choice::new("", "Choose a game or server")];
    add.extend(
        servers
            .iter()
            .filter(|place| {
                !routes
                    .as_object()
                    .into_iter()
                    .flat_map(|map| map.values())
                    .any(|id| id == place.id.as_str())
            })
            .cloned(),
    );
    rsx! {
        section {class:"k-stack",aria_label:"Where players can go",
            h3 {"Where players can go"}
            p {class:"ui-field-help","Choosing a destination in another editor adds it here automatically. Changing it here affects every link that uses it after publication."}
            for (key,target) in routes.as_object().into_iter().flatten() {
                {
                    let path=child("/routes",key);
                    let current=target.as_str().unwrap_or_default();
                    let mut options=servers.clone();
                    if world.server(current).is_none() {
                        options.insert(0,Choice::new(current,if atlas.loading() {"Looking for servers…"} else {"A place outside this list"}));
                    }
                    rsx!{
                        Select {key:"{key}",id:form.id(&path),label:words(key),value:current.to_owned(),options,
                            error:problem(&form,&path),
                            on_select:move |server:String|body.write().set(&path,json!(server))}
                    }
                }
            }
            if add.len()>1 && routes.as_object().is_none_or(|map|map.len()<256) {
                Select {id:"kr-add-destination",label:"Add a destination",value:"",options:add,
                    on_select:move |id:String| {
                        if let Some(server)=world.server(&id) {
                            let key=settle::route_name(&server.name,&|key|body.peek().payload["routes"].get(key).is_some());
                            body.write().set(&child("/routes",&key),json!(id));
                        }
                    }}
            } else if servers.is_empty() && !atlas.loading() {
                p {class:"ui-field-help","No available servers in this environment."}
            }
        }
    }
}

/// These are role names supplied by a game, not Studio staff roles.
#[component]
fn Roles(form: Form, path: String, label: String) -> Element {
    let mut body = form.body;
    let mut typed = use_signal(String::new);
    let roles = at(&form, &path).as_array().cloned().unwrap_or_default();
    let id = form.id(&path);
    let next = typed().trim().to_ascii_lowercase();
    let duplicate = roles.iter().any(|r| r == next.as_str());
    let valid = !matches!(next.as_str(), "" | "." | "..")
        && next.len() <= 64
        && next.bytes().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'-' | b'_')
        });
    let issue = if duplicate {
        Some("That role is already here.".to_owned())
    } else if !next.is_empty() && !valid {
        Some("Use a short role name such as builder.".to_owned())
    } else {
        problem(&form, &path)
    };
    rsx! {
        div {class:"kr-stack",
            TextField {id:id.clone(),label,value:typed(),placeholder:"builder",error:issue,
                on_edit:move |value|typed.set(value)}
            div {class:"ui-row",
                Button {id:"{id}-add",size:ControlSize::Small,label:"Add role",disabled:!valid || duplicate || roles.len()>=64,
                    on_press:{
                        let path=path.clone();
                        let mut list=roles.clone();
                        move |_|{
                            list.push(json!(next));
                            body.write().set(&path,Value::Array(list.clone()));
                            typed.set(String::new());
                        }
                    }}
                for (i,role) in roles.iter().enumerate() {
                    Button {key:"{i}",size:ControlSize::Small,label:format!("Remove {}",words(role.as_str().unwrap_or_default())),
                        variant:ButtonVariant::Quiet,
                        on_press:{
                            let path=path.clone();
                            let mut list=roles.clone();
                            move |_|if i<list.len() {
                                list.remove(i);
                                body.write().set(&path,Value::Array(list.clone()));
                            }
                        }}
                }
            }
        }
    }
}

#[component]
fn Joining() -> Element {
    let cms = use_context::<Cms>();
    let can_read = use_memo(move || {
        cms.session
            .catalog
            .read()
            .iter()
            .any(|op| op.name == "network.access.get")
    });
    let client = cms.session.client;
    let mut access = use_resource(move || async move {
        if !can_read() {
            return None;
        }
        Some(
            crate::instances::read::<AccessView>(&client(), "network.access.get", &json!({})).await,
        )
    });
    use_future(move || async move {
        loop {
            crate::live::wait(60_000).await;
            crate::live::wait_until_visible().await;
            if can_read() {
                access.restart();
            }
        }
    });
    let text = match access.read().as_ref() {
        Some(Some(Ok(view))) if can_read() => match view.access {
            Access::Everyone => "Joining is open to everyone.",
            Access::Team => "Only the team can join.",
            Access::Invited => "Only the team and invited players can join.",
        },
        Some(_) => "Check who can join in Settings.",
        None => "Checking who can join…",
    };
    let joining = Route::JoiningSettings {
        network: Some(cms.network.to_string()),
    };
    rsx! {
        p {"{text} " Link {to:joining,"Settings → Joining"}}
    }
}

#[component]
fn Maintenance(form: Form, now: Timestamp) -> Element {
    let mut body = form.body;
    let window = at(&form, "/maintenance");
    rsx! {
        section {class:"k-stack",aria_label:"Maintenance",
            h3 {"Maintenance"}
            Joining {}
            p {class:"ui-field-help","This schedule is for games that read it. It does not open or close the network."}
            if window.is_object() {
                strong {"{summary(&window,now)}"}
                Window {form:form.clone(),path:"/maintenance"}
                EntryPicker {form:form.clone(),path:"/maintenance/message",family:"atoll.message",label:"Maintenance text"}
                Roles {form:form.clone(),path:"/maintenance/allowed_roles",label:"Roles allowed during maintenance"}
                div {class:"ui-row",
                    Button {label:"Remove schedule",variant:ButtonVariant::Quiet,
                        on_press:move |_|body.write().remove("","maintenance")}
                }
            } else {
                div {class:"ui-row",
                    Button {id:"kr-schedule",label:"Schedule maintenance",
                        on_press:move |_|{
                            let start=Timestamp::now();
                            body.write().set("/maintenance",json!({
                                "message":"","starts_at":start,"ends_at":hour_after(start),"allowed_roles":[]
                            }));
                        }}
                }
            }
        }
    }
}

#[component]
fn Audience(form: Form, path: String) -> Element {
    let mut body = form.body;
    let rule = at(&form, &path);
    let selection = match rule["kind"].as_str() {
        Some("boolean") if rule["enabled"] == false => "off",
        Some("boolean") => "on",
        Some(kind) => kind,
        None => "",
    };
    rsx! {
        Select {id:form.id(&path),label:"Who gets it",value:selection.to_owned(),
            options:vec![Choice::new("on","Everyone"),Choice::new("off","Nobody"),
                Choice::new("percentage","A share of players"),Choice::new("roles","Certain roles")],
            on_select:{
                let path=path.clone();
                move |choice:String| {
                    let rule=match choice.as_str(){
                        "percentage"=>json!({"kind":"percentage","percent":50}),
                        "roles"=>json!({"kind":"roles","roles":[]}),
                        _=>json!({"kind":"boolean","enabled":choice=="on"}),
                    };
                    body.write().set(&path,rule);
                }
            }}
        if selection=="percentage" {
            Amount {form:form.clone(),path:format!("{path}/percent"),label:"Share of players",unit:"%"}
        } else if selection=="roles" {
            Roles {form:form.clone(),path:format!("{path}/roles"),label:"Roles with access"}
        }
    }
}

#[component]
fn Schedule(form: Form, path: String, label: String, now: Timestamp, flag: bool) -> Element {
    let mut body = form.body;
    let value = at(&form, &path);
    let options = places(&body.read().payload);
    let destination = value["route"].as_str().unwrap_or_default().to_owned();
    let route = format!("{path}/route");
    let has_problem = problem(&form, &path).is_some();
    let phase = if flag && value["rule"]["enabled"] == false {
        "Off".to_owned()
    } else {
        summary(&value, now)
    };
    rsx! {
        details {class:"ui-disclosure",open:has_problem,
            summary {"{label} · {phase}"}
            div {class:"k-stack",
                if flag {
                    Audience {form:form.clone(),path:format!("{path}/rule")}
                } else {
                    Select {id:form.id(&route),label:"Where players go",value:destination,options,
                        error:problem(&form,&route),on_select:move |next:String|body.write().set(&route,json!(next))}
                }
                Window {form:form.clone(),path:path.clone(),perpetual:flag}
                div {class:"ui-row",
                    Button {label:format!("Remove {label}"),variant:ButtonVariant::Quiet,
                        on_press:move |_|if let Some((parent,key))=path.rsplit_once('/') {body.write().remove(parent,key)}}
                }
            }
        }
    }
}

#[component]
fn Schedules(form: Form, flag: bool, now: Timestamp) -> Element {
    let mut body = form.body;
    let (path, title, add) = if flag {
        ("/flags", "Switches", "Add a switch")
    } else {
        ("/events", "Events", "Add an event")
    };
    let entries = at(&form, path);
    let names = entries
        .as_object()
        .into_iter()
        .flat_map(|map| map.keys())
        .cloned()
        .collect::<Vec<_>>();
    let mut typed = use_signal(String::new);
    let key = slug(&typed(), 64);
    let id = form.id(path);
    let duplicate = key.as_ref().is_some_and(|name| entries.get(name).is_some());
    let first = places(&body.read().payload)
        .first()
        .map(|place| place.id.clone());
    let issue = if duplicate {
        Some("Choose a different name.".to_owned())
    } else if !typed().trim().is_empty() && key.is_none() {
        Some("Include a letter from A to Z or a number.".to_owned())
    } else {
        None
    };
    rsx! {
        section {class:"k-stack",
            h4 {"{title}"}
            for key in &names {
                Schedule {key:"{key}",form:form.clone(),path:child(path,key),label:words(key),now,flag}
            }
            if !flag && first.is_none() {
                p {class:"ui-field-help","Add a destination before scheduling an event."}
            } else if entries.as_object().is_none_or(|map|map.len()<256) {
                TextField {id:id.clone(),label:if flag {"Switch name"} else {"Event name"},value:typed(),error:issue,
                    on_edit:move |value|typed.set(value)}
                div {class:"ui-row",
                    Button {id:"{id}-add",label:add,disabled:key.is_none() || duplicate,
                        on_press:move |_|if let Some(key)=&key {
                            let start=Timestamp::now();
                            let value=if flag {
                                json!({"starts_at":start,"rule":{"kind":"boolean","enabled":false}})
                            } else {
                                json!({"starts_at":start,"ends_at":hour_after(start),"route":first})
                            };
                            let mut updated=entries.clone();
                            updated[key.as_str()]=value;
                            body.write().set(path,updated);
                            typed.set(String::new());
                        }}
                }
            }
        }
    }
}

#[component]
fn Network(page: Page) -> Element {
    let form = page.form;
    let writable = page.writable;
    let mut now = use_signal(Timestamp::now);
    use_future(move || async move {
        loop {
            crate::live::interval().await;
            now.set(Timestamp::now());
        }
    });
    rsx! {
        aside {class:"ce-preview-column k-stack",aria_label:"Destinations and warnings",
            Fields {writable, Destinations {form:form.clone()}}
            if !page.saved.warnings.is_empty() {
                section {class:"kr-stack",role:"status",
                    h4 {"Last saved change"}
                    for warning in &page.saved.warnings {p {"{warning}"}}
                }
            }
        }
        Fields {writable,
            Maintenance {form:form.clone(),now:now()}
            MoreOptions {form:form.clone(),paths:vec!["/flags".to_owned(),"/events".to_owned()],
                Schedules {form:form.clone(),now:now(),flag:false}
                Schedules {form:form.clone(),now:now(),flag:true}
            }
        }
    }
}
