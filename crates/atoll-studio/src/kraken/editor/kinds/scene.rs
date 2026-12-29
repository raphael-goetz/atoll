//! A scene is a set of parallel tracks. The current moment is a view choice,
//! never a change to the scene, even after undo or a restored draft.

mod cues;
mod starts;
mod timeline;

use super::{
    Kind, Page,
    world::{Pick, choices, paths},
};
use crate::kraken::editor::{
    Fields,
    controls::{Amount, Group, MoreOptions, Rows, at, picker::Choosing, problem},
    fields::{Definition, Errors, Form},
};
use atoll_ui::{Button, ButtonVariant, Choice, Select};
use dioxus::prelude::*;
use serde_json::{Value, json};

pub(super) const KIND: Kind = Kind {
    schema: "atoll.scene",
    page: |page| rsx! {Scene{page}},
    check,
    name,
    shown: &[
        "/duration_ticks",
        "/cancellation",
        "/tracks/*/kind",
        "/tracks/*/actor",
        "/tracks/*/cues/*/tick",
        "/tracks/*/cues/*/value",
    ],
    more: &[
        "/origin",
        "/starts/arrival",
        "/starts/enter",
        "/starts/interval",
        "/starts/map_revision",
    ],
    technical: &[],
};

const TRACKS: &[(&str, &str)] = &[
    ("text", "Show a title"),
    ("camera", "Move the camera"),
    ("sound", "Play a sound"),
    ("particle", "Scatter particles"),
    ("fade", "Fade to black"),
    ("display", "Show scenery"),
    ("actor", "Animate a model"),
    ("event", "Tell the game"),
];

fn title(track: &Value) -> &'static str {
    TRACKS
        .iter()
        .find(|(kind, _)| track["kind"] == *kind)
        .map_or("Track", |(_, label)| *label)
}

fn name(value: &Value, path: &str) -> Option<String> {
    let mut parts = path.trim_start_matches('/').split('/');
    Some(
        match parts.next()? {
            "duration_ticks" => "Scene length",
            "cancellation" => "Who can skip it",
            "origin" => "Where the scene begins",
            "starts" => "When it starts",
            "tracks" => {
                return Some(
                    parts
                        .next()
                        .and_then(|index| index.parse::<usize>().ok())
                        .map_or_else(
                            || "The timeline".to_owned(),
                            |index| {
                                format!(
                                    "{} · track {}",
                                    title(&value["tracks"][index]),
                                    index.saturating_add(1)
                                )
                            },
                        ),
                );
            }
            _ => return None,
        }
        .into(),
    )
}

pub(super) fn start(name: &str) -> Value {
    let words = name.chars().take(80).collect::<String>();
    json!({"duration_ticks":120,"cancellation":"skippable","tracks":[
        {"kind":"text","cues":[{"tick":0,"value":[{"text":words}]}]}
    ]})
}

fn track(kind: &str, reference: &str, duration: u64) -> Value {
    let value = match kind {
        "camera" => json!({"position":[2,2,0],"yaw":90,"pitch":10}),
        "sound" => json!(reference),
        "particle" => json!({"particle":"minecraft:flame","position":[0,1,0],"count":7}),
        "display" => json!([cues::block()]),
        "fade" => {
            json!({"fade_in_ticks":duration.min(5),"stay_ticks":duration.saturating_sub(5).min(5),"fade_out_ticks":duration.saturating_sub(10).min(10)})
        }
        "actor" => json!(""),
        "event" => json!("intro_done"),
        _ => json!([{"text":"Welcome!"}]),
    };
    let mut track = json!({"kind":kind,"cues":[{"tick":0,"value":value}]});
    if kind == "actor" {
        track["actor"] = json!({"kind":"rig","id":reference});
    }
    track
}

type Cursor = Signal<(usize, usize)>;

fn rows(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

// An inline upload has no content ID until save. Require the animation
// before making the referenced model, even in this intermediate state.
fn check(_: &Definition, value: &Value) -> Errors {
    let mut errors = Errors::new();
    for (t, track) in rows(&value["tracks"]).iter().enumerate() {
        if track["kind"] == "actor" {
            for (c, cue) in rows(&track["cues"]).iter().enumerate() {
                if cue["value"]
                    .as_str()
                    .is_none_or(|name| name.trim().is_empty())
                {
                    errors.insert(
                        format!("/tracks/{t}/cues/{c}/value"),
                        "Choose an animation.".into(),
                    );
                }
            }
        }
    }
    errors
}

#[component]
fn AddTrack(form: Form, mut cursor: Cursor) -> Element {
    let mut choosing = use_signal(String::new);
    let mut body = form.body;
    let tracks = at(&form, "/tracks");
    let existing = rows(&tracks);
    let mut options = vec![Choice::new("", "Choose what happens")];
    options.extend(
        TRACKS
            .iter()
            .filter(|(kind, _)| {
                !matches!(*kind, "camera" | "display")
                    || !existing.iter().any(|row| row["kind"] == *kind)
            })
            .map(|(kind, label)| Choice::new(*kind, *label)),
    );
    options.push(Choice::new("mob", "Animate a mob"));
    let append = use_callback(move |(kind, id): (String, String)| {
        let mut tracks = body.peek().payload["tracks"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let duration = body.peek().payload["duration_ticks"]
            .as_u64()
            .unwrap_or(120);
        if tracks.len() < 32 {
            cursor.set((tracks.len(), 0));
            let mut next = track(if kind == "mob" { "actor" } else { &kind }, &id, duration);
            if kind == "mob" {
                next["actor"]["kind"] = json!("mob");
            }
            tracks.push(next);
            body.write().set("/tracks", Value::Array(tracks));
        }
        choosing.set(String::new());
    });
    let count = existing.len();
    let pending = choosing();
    rsx! {
        if count<32{
            Select { key:"{count}-{pending}",id:"ce-scene-add",label:"Add to the timeline",options,value:"",
                on_select:move |kind:String|match kind.as_str(){
                    ""=>{},
                    "sound"|"actor"|"mob"=>choosing.set(kind),
                    _=>append.call((kind,String::new())),
                } }
        }
        if !pending.is_empty(){
            Choosing { form,id:"ce-scene-choice",family:match pending.as_str(){"sound"=>"atoll.sound","mob"=>"atoll.mob",_=>"atoll.rig"},selected:"",
                on_close:move |_|choosing.set(String::new()),on_choose:move |id|append.call((choosing(),id)) }
        }
    }
}

#[component]
fn Order(form: Form, mut cursor: Cursor, t: usize, c: usize) -> Element {
    let tracks = at(&form, "/tracks");
    let follow = use_callback(move |next: Option<usize>| {
        cursor.set(next.map_or((t.saturating_sub(1), 0), |index| (index, c)));
    });
    let labels = rows(&tracks)
        .iter()
        .enumerate()
        .map(|(i, row)| format!("{} · {}", i + 1, title(row)))
        .collect::<Vec<_>>();
    let row = {
        let labels = labels.clone();
        use_callback(move |index: usize| {
            let label = labels.get(index).cloned().unwrap_or_default();
            rsx! {Button{label,variant:ButtonVariant::Quiet,on_press:move |_|cursor.set((index,0))}}
        })
    };
    rsx! {
        Group { title:"Track order",
            p { class:"ui-field-help","When two things happen at the same time, the top track goes first." }
            Rows { form,path:"/tracks",names:labels,row,least:1,follow:(t,follow) }
        }
    }
}

#[component]
fn Scene(page: Page) -> Element {
    let Page {
        form,
        payload,
        writable,
        ..
    } = page;
    let cursor = use_signal(|| (0usize, 0usize));
    let tracks = rows(&payload["tracks"]);
    let (t, c) = cursor();
    let t = t.min(tracks.len().saturating_sub(1));
    let track = &payload["tracks"][t];
    let c = c.min(rows(&track["cues"]).len().saturating_sub(1));
    let duration = payload["duration_ticks"].as_u64().unwrap_or_default();
    rsx! {
        timeline::Timeline { form:form.clone(),cursor,t,c,duration }
        Fields { writable,
            Amount { form:form.clone(),path:"/duration_ticks",label:"Length",scale:20.,unit:"seconds",hint:"Use steps of 0.05 seconds. Automatic scenes can last up to 20 seconds." }
            Pick { form:form.clone(),path:"/cancellation",label:"Who can skip it",options:choices(&[
                ("skippable","Players can sneak to skip"),("runtime_only","Players watch to the end")]) }
            if !tracks.is_empty(){
                cues::Moment { key:"{t}-{c}",form:form.clone(),cursor,t,c,duration }
            }
            AddTrack { form:form.clone(),cursor }
            MoreOptions { form:form.clone(),paths:paths(KIND.more),
                starts::Starts { form:form.clone() }
                Order { form,cursor,t,c }
            }
        }
    }
}
