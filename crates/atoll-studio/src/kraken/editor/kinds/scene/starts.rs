//! Automatic starts are independent. Changing one keeps the others and
//! the chosen world revision. A manual scene has no starts object.

use super::{Form, at};
use crate::kraken::{
    Cms,
    editor::{
        controls::{Amount, Group},
        kinds::world::{Point, choices},
    },
};
use atoll_ui::{Button, ButtonVariant, Choice, Select, Switch};
use dioxus::prelude::*;
use serde_json::{Value, json};

type Change = Callback<(&'static str, Value)>;

fn changed(mut starts: Value, field: &str, next: Value) -> Option<Value> {
    if next.is_null() {
        starts.as_object_mut()?.remove(field);
    } else {
        starts[field] = next;
    }
    starts
        .as_object()
        .is_some_and(|map| map.values().any(|v| !v.is_null()))
        .then_some(starts)
}

#[derive(Clone, PartialEq)]
struct Head {
    id: String,
    branch: String,
    name: String,
    revision: String,
}

fn heads(maps: Vec<Value>) -> Vec<Head> {
    let mut out = Vec::new();
    for map in maps {
        let (Some(id), Some(name)) = (map["id"].as_str(), map["name"].as_str()) else {
            continue;
        };
        for (branch, revision) in map["branches"].as_object().into_iter().flatten() {
            if let Some(revision) = revision
                .as_str()
                .filter(|rev| rev.parse::<atoll_content::AssetHash>().is_ok())
            {
                out.push(Head {
                    id: id.to_owned(),
                    branch: branch.clone(),
                    name: if branch == "main" {
                        name.to_owned()
                    } else {
                        format!("{name} · {branch}")
                    },
                    revision: revision.to_owned(),
                });
            }
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn keep(options: &mut Vec<Choice>, value: &str, label: &str) {
    if !options.iter().any(|o| o.id == value) {
        options.push(Choice::new(value, label));
    }
}

#[component]
fn Regions(form: Form, source: Option<Head>, change: Change) -> Element {
    let cms = use_context::<Cms>();
    let can = cms
        .session
        .catalog
        .read()
        .iter()
        .any(|op| op.name == "map.metadata");
    let regions = use_resource(use_reactive!(|source, can| async move {
        let head = source.filter(|_| can)?;
        let answer = (cms.session.client)()
            .read::<Value>("map.metadata", &json!({"map":head.id,"branch":head.branch}))
            .await
            .ok()?
            .output;
        if answer["revision"] != head.revision {
            return None;
        }
        Some(
            answer["metadata"]["regions"]
                .as_object()
                .into_iter()
                .flat_map(|regions| regions.keys().cloned())
                .collect::<Vec<_>>(),
        )
    }));
    let entered = at(&form, "/starts/enter")
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let mut options = choices(&[("", "Do not start on entry")]);
    if regions.state().cloned() == UseResourceState::Ready
        && let Some(Some(names)) = regions()
    {
        options.extend(
            names
                .into_iter()
                .map(|name| Choice::new(&name, crate::kraken::names::words(&name))),
        );
    }
    let empty = options.len() == 1;
    keep(
        &mut options,
        &entered,
        &crate::kraken::names::words(&entered),
    );
    rsx! {
        Select { id:form.id("/starts/enter"),label:"When the player enters",value:entered,options,
            hint:empty.then(||"Choose a map with a named region you can read.".to_owned()),
            on_select:move |region:String|change.call(("enter",if region.is_empty(){Value::Null}else{json!(region)})) }
    }
}

#[component]
fn Maps(form: Form, change: Change) -> Element {
    let cms = use_context::<Cms>();
    let mut source = use_signal(String::new);
    let list = use_resource(move || async move {
        if !cms
            .session
            .catalog
            .read()
            .iter()
            .any(|op| op.name == "map.list")
        {
            return Vec::new();
        }
        let client = (cms.session.client)();
        crate::control::list::<Value>(&client, "map.list", json!({"include_archived":false}))
            .await
            .map(heads)
            .unwrap_or_default()
    });
    let pinned = at(&form, "/starts/map_revision")
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let heads = list().unwrap_or_default();
    let mut options = choices(&[("", "On any map")]);
    for head in &heads {
        keep(&mut options, &head.revision, &head.name);
    }
    keep(&mut options, &pinned, "The saved map version");
    let lookup = if pinned.is_empty() {
        source()
    } else {
        pinned.clone()
    };
    let selected = heads.iter().find(|head| head.revision == lookup).cloned();
    let mut browse = options.clone();
    browse[0] = Choice::new("", "Choose a map");
    rsx! {
        Select { id:form.id("/starts/map_revision"),label:"Limit automatic starts to",value:pinned.clone(),options,
            hint:"Choosing a map keeps this exact version, even after the map changes.",
            on_select:move |revision:String|change.call(("map_revision",if revision.is_empty(){Value::Null}else{json!(revision)})) }
        if pinned.is_empty(){
            Select { id:"ce-scene-regions",label:"Look up regions on",options:browse,value:lookup,
                hint:"The same region name will work on any map.",on_select:move |revision|source.set(revision) }
        }
        Regions { form,source:selected,change }
    }
}

#[component]
pub(super) fn Starts(form: Form) -> Element {
    let mut body = form.body;
    let payload = at(&form, "");
    let starts = &payload["starts"];
    let arrival = starts["arrival"].as_str().unwrap_or_default().to_owned();
    let timed = starts["interval"].is_object();
    let mut show_maps = use_signal(|| false);
    let change = use_callback(move |(field, next): (&'static str, Value)| {
        let starts = body.peek().payload["starts"].clone();
        if let Some(next) = changed(starts, field, next) {
            body.write().set("/starts", next);
        } else {
            body.write().remove("", "starts");
        }
    });
    rsx! {
        Group { title:"When it starts",
            p { class:"ui-field-help","A game or operator can start a scene. For automatic starts, let players skip and keep the scene within 20 seconds." }
            Select { id:form.id("/starts/arrival"),label:"When the player arrives",value:arrival,options:choices(&[
                ("","Do not play on arrival"),("once","Only on the first visit"),("always","On every visit")]),
                on_select:move |choice:String|change.call(("arrival",if choice.is_empty(){Value::Null}else{json!(choice)})) }
            Switch { id:form.id("/starts/interval"),label:"Play at intervals for idle players",checked:timed,
                on_toggle:move |on|change.call(("interval",if on{json!({"min_ticks":1200,"max_ticks":2400})}else{Value::Null})) }
            if timed{
                Amount { form:form.clone(),path:"/starts/interval/min_ticks",label:"Wait at least",scale:20.,unit:"seconds",
                    range_error:"Wait at least 0.05 seconds." }
                Amount { form:form.clone(),path:"/starts/interval/max_ticks",label:"Wait at most",scale:20.,unit:"seconds" }
            }
            if show_maps() || !starts["map_revision"].is_null() || !starts["enter"].is_null(){
                Maps { form:form.clone(),change }
            }else{
                Button { label:"Choose a map or region",on_press:move |_|show_maps.set(true) }
            }
            if let Some(message)=form.errors.get("/starts"){p { class:"ui-field-error","{message}" }}
            if starts.is_object(){
                Button { label:"Turn off all automatic starts",variant:ButtonVariant::Quiet,on_press:move |_|body.write().remove("","starts") }
            }
        }
        Group { title:"Where it begins",
            Switch { id:form.id("/origin"),label:"Use a fixed point",checked:payload["origin"].is_array(),
                hint:"Otherwise, all positions start at the player’s feet.",
                on_toggle:move |fixed|if fixed{body.write().set("/origin",json!([0,64,0]))}else{body.write().remove("","origin")} }
            if payload["origin"].is_array(){
                Point { form,path:"/origin",label:"Starting point" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn changing_arrival_keeps_the_region_and_map_and_clears_the_last_trigger() {
        let value = json!({"map_revision":"a".repeat(64),"enter":"gate","arrival":"once"});
        let edited = changed(value.clone(), "arrival", Value::Null).unwrap();
        assert_eq!(edited["enter"], "gate");
        assert_eq!(edited["map_revision"], value["map_revision"]);
        assert!(changed(json!({"arrival":"always"}), "arrival", Value::Null).is_none());
    }
}
