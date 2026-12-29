//! A sound the player hears in a particular part of the world.

use super::{
    Kind, Page, no_check,
    sound::Mix,
    world::{Biome, Pick, Point, choices, paths},
};
use crate::kraken::editor::{
    Fields,
    controls::{
        Amount, Atlas, Group, MoreOptions, YesNo, at,
        picker::{Choosing, EntryPicker},
        place::{Overhead, PlaceField},
        problem,
    },
    fields::Form,
};
use atoll_ui::{Button, ButtonVariant, Select, Switch};
use dioxus::prelude::*;
use serde_json::{Value, json};

pub(super) const KIND: Kind = Kind {
    schema: "atoll.sound_emitter",
    page: |page| rsx! {Emitter{page}},
    check: no_check,
    name,
    shown: &["/sound", "/place", "/world", "/area"],
    more: &[
        "/channel",
        "/volume",
        "/pitch",
        "/chance",
        "/priority",
        "/repeat",
        "/interval_ticks",
        "/max_interval_ticks",
        "/delay_first",
    ],
    technical: &[],
};

fn name(_: &Value, path: &str) -> Option<String> {
    Some(
        match path.split('/').nth(1)? {
            "area" if path.ends_with("radius") => "Hearing distance",
            "area" => "Where it plays",
            "sound" => "Which sound",
            "place" => "A server or map",
            "interval_ticks" | "max_interval_ticks" => "Time between starts",
            _ => return None,
        }
        .into(),
    )
}

pub(super) fn start() -> Value {
    json!({"sound":"","place":{},"area":area("point")})
}

fn area(kind: &str) -> Value {
    match kind {
        "region" => json!({"kind":"region","min":[-8,60,-8],"max":[8,72,8]}),
        "biome" => json!({"kind":"biome","biome":"minecraft:plains"}),
        "everywhere" => json!({"kind":"everywhere"}),
        _ => json!({"kind":"point","position":[0.5,64,0.5],"radius":16}),
    }
}

const AREAS: &[(&str, &str)] = &[
    ("point", "Around a point"),
    ("region", "Inside a box"),
    ("biome", "In one biome"),
    ("everywhere", "Everywhere here"),
];

pub(in crate::kraken) const GAME_SOUNDS: &[(&str, &str)] = &[
    ("minecraft:block.bell.use", "Bell"),
    ("minecraft:block.note_block.chime", "Chime"),
    ("minecraft:ambient.cave", "Cave sounds"),
    ("minecraft:entity.lightning_bolt.thunder", "Thunder"),
];

/// The client supplies these recordings. The timer needs an initial
/// estimate until the author sets the length at the chosen pitch.
pub(in crate::kraken) fn game_sound(event: &str) -> Option<Value> {
    GAME_SOUNDS
        .iter()
        .find(|(key, _)| *key == event)
        .map(|_| json!({"event":event,"duration_ticks":60}))
}

const CHANNELS: &[(&str, &str)] = &[
    ("ambient", "Ambience"),
    ("master", "Master volume"),
    ("music", "Music"),
    ("records", "Jukeboxes and note blocks"),
    ("weather", "Weather"),
    ("blocks", "Blocks"),
    ("hostile", "Hostile creatures"),
    ("neutral", "Friendly creatures"),
    ("players", "Players"),
    ("voice", "Voice"),
    ("ui", "Interface"),
];

#[component]
fn Hearing(place: Value, area: Value) -> Element {
    let world = use_context::<Atlas>().read();
    let location = world
        .place(&place)
        .unwrap_or_else(|| "Where it plays".into());
    let scope = AREAS
        .iter()
        .find(|(kind, _)| area["kind"] == *kind)
        .map_or("", |(_, name)| *name);
    let at = &area["position"];
    let overhead = rsx! { Overhead { key:"{place}", place:place.clone() } };
    rsx! {
        aside { class:"ce-preview-column k-stack",aria_label:"Where players hear the sound",
            h3 { "{location}" }
            {overhead}
            if let Some(radius)=area["radius"].as_f64().filter(|n|(1.0..=256.).contains(n)){
                // The thumbnail is cropped, so a circle over it would claim
                // a scale that we do not know. Draw the range separately.
                svg { view_box:"0 0 200 104",width:"100%","role":"img","aria-label":"Hearing range of {radius} blocks from the centre",
                    circle { cx:"100",cy:"52",r:"48",fill:"currentColor",fill_opacity:"0.1",stroke:"currentColor" }
                    circle { cx:"100",cy:"52",r:"3",fill:"currentColor" }
                    line { x1:"100",y1:"52",x2:"148",y2:"52",stroke:"currentColor",stroke_dasharray:"3 2" }
                }
                p { "Within {radius} blocks of {at[0]}, {at[1]}, {at[2]}" }
            }else{p { "{scope}" }}
        }
    }
}

#[component]
fn Source(form: Form) -> Element {
    let mut body = form.body;
    let mut choosing = use_signal(|| false);
    let sound = at(&form, "/sound");
    rsx! {
        if sound.is_object(){
            Pick { form:form.clone(),path:"/sound/event",label:"Game sound",options:choices(GAME_SOUNDS) }
            Amount { form:form.clone(),path:"/sound/duration_ticks",label:"Longest recording",unit:"seconds",scale:20.,
                range_error:"Choose between 0.05 and 600 seconds.",
                hint:"Estimate how long the game sound takes at this pitch." }
            Button { label:"Choose a library sound",on_press:move |_|choosing.set(true) }
            if choosing(){
                Choosing { form:form.clone(),id:form.id("/sound"),selected:"",family:"atoll.sound",
                    on_close:move |_|choosing.set(false),on_choose:move |id:String|{
                        body.write().set("/sound",json!(id));
                        choosing.set(false);
                    } }
            }
        }else{
            EntryPicker { form:form.clone(),path:"/sound",label:"Which sound",family:"atoll.sound" }
            Button { variant:ButtonVariant::Quiet,label:"Use the game’s bell instead",on_press:move |_|{
                if let Some(bell) = game_sound("minecraft:block.bell.use") {
                    body.write().set("/sound",bell);
                }
            } }
        }
    }
}

#[component]
fn Timing(form: Form) -> Element {
    let mut body = form.body;
    let value = at(&form, "");
    let timed = !value["interval_ticks"].is_null();
    let varies = !value["max_interval_ticks"].is_null();
    rsx! {
        Group { title:"When it plays",
            YesNo { form:form.clone(),path:"/repeat",usual:true,label:"Repeat while the player stays" }
            Switch { id:form.id("/timed"),label:"Choose the time between starts",checked:timed,
                hint:"Otherwise, the sound starts again when it ends.",
                on_toggle:move |on| {
                    let mut next=body.peek().payload.clone();
                    if on { next["interval_ticks"]=json!(200); }
                    else if let Some(fields)=next.as_object_mut(){
                        fields.remove("interval_ticks");
                        fields.remove("max_interval_ticks");
                    }
                    body.write().set("",next);
                } }
            if timed || varies {
                Amount { form:form.clone(),path:"/interval_ticks",label:"Time between starts",scale:20.,unit:"seconds",
                    range_error:"Choose between 0.5 and 86,400 seconds.",
                    hint:"From half a second to one day." }
                Switch { id:form.id("/vary"),label:"Vary the delay",checked:varies,on_toggle:move |on|{
                    if on {
                        let time=body.peek().payload["interval_ticks"].clone();
                        body.write().set("/max_interval_ticks",time);
                    }else{body.write().remove("","max_interval_ticks")}
                } }
                if varies {
                    Amount { form:form.clone(),path:"/max_interval_ticks",label:"Longest delay",scale:20.,unit:"seconds",
                        range_error:"Use at least the time between starts and at most 86,400 seconds." }
                }
            }
            YesNo { form:form.clone(),path:"/delay_first",label:"Wait before playing the first time" }
            Amount { form,path:"/chance",label:"Chance each time",unit:"%",usual:1.,whole:false,scale:0.01,
                range_error:"Choose more than 0% and at most 100%." }
        }
    }
}

#[component]
fn Emitter(page: Page) -> Element {
    let Page {
        form,
        payload,
        writable,
        ..
    } = page;
    let mut body = form.body;
    let kind = payload["area"]["kind"].as_str().unwrap_or_default();
    rsx! {
        Hearing { place:payload["place"].clone(),area:payload["area"].clone() }
        Fields { writable,
            Source { form:form.clone() }
            PlaceField { form:form.clone(),path:"",sound:true }
            Select { id:form.id("/area/kind"),label:"Who hears it",value:kind.to_owned(),options:choices(AREAS),error:problem(&form,"/area/kind"),
                on_select:move |next:String| if body.peek().payload["area"]["kind"]!=next {
                    body.write().set("/area",area(&next));
                } }
            match kind {
                "point"=>rsx!{ Amount { form:form.clone(),path:"/area/radius",label:"Radius",unit:"blocks",whole:false,
                    hint:"Choose 1 to 256 blocks. Mono recordings fade with distance." } },
                "region"=>rsx!{
                    Point { form:form.clone(),path:"/area/min",label:"Lower corner" }
                    Point { form:form.clone(),path:"/area/max",label:"Upper corner, outside the box" }
                },
                "biome"=>rsx!{ Biome { form:form.clone(),path:"/area/biome" } },
                _=>rsx!{},
            }
            MoreOptions { form:form.clone(),paths:paths(KIND.more),
                Timing { form:form.clone() }
                Group { title:"How it sounds",
                    Pick { form:form.clone(),path:"/channel",label:"Player’s volume control",usual:"ambient",options:choices(CHANNELS) }
                    Mix { form:form.clone(),path:"" }
                    Amount { form,path:"/priority",label:"Music priority",usual:0.,hint:"Where music overlaps, the highest number plays." }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn each_area_can_play_an_existing_game_sound() {
        for (kind, _) in AREAS {
            let mut placed = start();
            placed["place"] = json!({"kind":"map","map":"pier"});
            placed["area"] = area(kind);
            for (event, _) in GAME_SOUNDS {
                placed["sound"] = game_sound(event).unwrap();
                let value: atoll_content::SoundEmitter =
                    serde_json::from_value(placed.clone()).unwrap();
                assert!(value.analyze().1.is_empty(), "{kind} · {event}");
            }
        }
    }
}
