//! Edit only the selected moment. Duplicating it keeps authored styles,
//! references and coordinates until the author changes them.

use super::{Cursor, Form, at, problem, rows, title};
use crate::{
    content::Upload,
    kraken::editor::{
        controls::{
            Amount, Faces, Rows, YesNo,
            picker::{self, EntryPicker},
        },
        kinds::{
            mob::use_project,
            world::{Pick, Point, choices, names},
        },
        settle,
    },
};
use atoll_ui::{Button, ButtonVariant, Choice, ColorPicker, Select, TextField};
use dioxus::prelude::*;
use serde_json::{Value, json};

pub(super) fn block() -> Value {
    json!({"kind":"block","block":"minecraft:stone","position":[0,0,0],"scale":[1,1,1]})
}

fn next_tick(track: &Value, index: usize, duration: u64) -> Option<u64> {
    let cues = rows(&track["cues"]);
    if cues.len() >= 4096 {
        return None;
    }
    let current = cues.get(index)?;
    let start = current["tick"].as_u64()?;
    let tail = match track["kind"].as_str() {
        Some("actor") => 1,
        Some("fade") => ["fade_in_ticks", "stay_ticks", "fade_out_ticks"]
            .into_iter()
            .try_fold(0u64, |sum, key| {
                sum.checked_add(current["value"][key].as_u64()?)
            })?,
        _ => 0,
    };
    let mut limit = duration.checked_sub(tail)?;
    if let Some(after) = cues.get(index + 1) {
        limit = limit.min(after["tick"].as_u64()?.checked_sub(1)?);
    }
    (start < limit).then(|| start.saturating_add(20).min(limit))
}

#[component]
fn Text(form: Form, path: String, label: String) -> Element {
    let mut body = form.body;
    rsx! {
        TextField { id:form.id(&path),label,value:at(&form,&path).as_str().unwrap_or_default().to_owned(),error:problem(&form,&path),
            on_edit:move |words:String|body.write().set(&path,json!(words)) }
    }
}

#[component]
fn Words(form: Form, path: String) -> Element {
    let labels = names(&at(&form, ""), &path, "Part of the title");
    let row = {
        let (form, path) = (form.clone(), path.clone());
        use_callback(move |i: usize| {
            let part = format!("{path}/{i}");
            let value = at(&form, &part);
            let translated = value["translate"].is_string();
            let color = value["color"].as_str().unwrap_or("#ffffff").to_owned();
            let mut body = form.body;
            rsx! {
                if translated{ Text { form:form.clone(),path:"{part}/translate",label:"Translated title" } }
                else{ Text { form:form.clone(),path:"{part}/text",label:"Title" } }
                details { class:"ui-disclosure",
                    summary { "Style and font" }
                    YesNo { form:form.clone(),path:"{part}/bold",label:"Bold" }
                    YesNo { form:form.clone(),path:"{part}/italic",label:"Italic" }
                    ColorPicker { id:form.id(&format!("{part}/color")),label:"Colour",value:color,
                        on_edit:{
                            let path=format!("{part}/color");
                            move |rgb:String|body.write().set(&path,json!(rgb))
                        } }
                    if value["color"].is_string(){
                        Button { label:"Default colour",variant:ButtonVariant::Quiet,on_press:{
                            let part=part.clone();
                            move |_|body.write().remove(&part,"color")
                        } }
                    }
                    EntryPicker { form:form.clone(),path:"{part}/font",family:"atoll.font",label:"Custom font" }
                    if value["font"].is_string(){
                        Button { label:"Use the game’s font",variant:ButtonVariant::Quiet,on_press:move |_|body.write().remove(&part,"font") }
                    }
                }
            }
        })
    };
    rsx! {
        Rows { form,path,names:labels,row,most:32,add:"Add another part",fresh:json!({"text":""}) }
        p { class:"ui-field-help","Up to 80 characters in the whole title." }
    }
}

#[component]
fn Scenery(form: Form, path: String) -> Element {
    let mut body = form.body;
    let labels = names(&at(&form, ""), &path, "Picture");
    let row = {
        let (form, path) = (form.clone(), path.clone());
        use_callback(move |i: usize| {
            let part = format!("{path}/{i}");
            let value = at(&form, &part);
            let item = value["kind"] == "item";
            rsx! {
                Select { id:form.id(&format!("{part}/kind")),label:"Show",value:if item{"item"}else{"block"},
                    options:choices(&[("block","A block"),("item","An item")]),
                    on_select:{
                        let part=part.clone();
                        move |kind:String|{
                            let old=body.peek().payload.pointer(&part).cloned().unwrap_or_default();
                            if old["kind"]==kind{return;}
                            let mut next=if kind=="item"{json!({"kind":"item","item":"","scale":1})}else{block()};
                            next["position"]=old["position"].clone();
                            if let Some(light)=old.get("brightness"){next["brightness"]=light.clone();}
                            body.write().set(&part,next);
                        }
                    } }
                if item{
                    EntryPicker { form:form.clone(),path:"{part}/item",label:"Which item",family:"atoll.item" }
                    Amount { form:form.clone(),path:"{part}/scale",label:"Size",unit:"×",whole:false,usual:1. }
                    Amount { form:form.clone(),path:"{part}/yaw",label:"Turn",unit:"degrees",whole:false,usual:0. }
                    Amount { form:form.clone(),path:"{part}/pitch",label:"Tilt",unit:"degrees",whole:false,usual:0. }
                    YesNo { form:form.clone(),path:"{part}/head",label:"Show as worn on the head" }
                }else{
                    Pick { form:form.clone(),path:"{part}/block",label:"Which block",options:choices(&[
                        ("minecraft:stone","Stone"),("minecraft:oak_planks","Oak planks"),("minecraft:glass","Glass"),
                        ("minecraft:black_concrete","Black concrete"),("minecraft:sea_lantern","Sea lantern")]) }
                    Point { form:form.clone(),path:"{part}/scale",label:"Size" }
                }
                Point { form:form.clone(),path:"{part}/position",label:"Where to show it" }
                if value["brightness"].is_null(){
                    Button { label:"Set a light level",on_press:move |_|body.write().set(&format!("{part}/brightness"),json!(15)) }
                }else{
                    Amount { form:form.clone(),path:"{part}/brightness",label:"Light level",hint:"From 0 to 15." }
                    Button { label:"Use the light here",on_press:move |_|body.write().remove(&part,"brightness") }
                }
            }
        })
    };
    rsx! {
        p { class:"ui-field-help","Only this player sees these pictures. An empty moment clears them." }
        Rows { form,path,names:labels,row,most:8,add:"Add a picture",fresh:block() }
    }
}

#[component]
fn Performer(form: Form, track: String, path: String) -> Element {
    let mut body = form.body;
    let actor = at(&form, &format!("{track}/actor"));
    let kind = actor["kind"].as_str().unwrap_or("rig");
    let id = actor["id"].as_str().unwrap_or_default();
    let faces = use_context::<Faces>().0;
    let model = if kind == "mob" {
        faces
            .read()
            .get(id)
            .and_then(|face| face.payload["model"].as_str())
            .unwrap_or_default()
            .to_owned()
    } else {
        id.to_owned()
    };
    picker::use_names(&form, vec![model.clone()]);
    let rig = settle::wished_entry(&model)
        .and_then(|(family, name)| settle::file_entry(family, name))
        .or_else(|| faces.read().get(&model).map(|face| face.payload.clone()))
        .unwrap_or_default();
    let project = use_project(rig);
    let mut options = choices(&[("rig", "A model"), ("mob", "A mob")]);
    if kind == "npc" {
        options.push(Choice::new("npc", "An NPC without clips"));
    }
    let mut clips = vec![Choice::new("", "Choose an animation")];
    if let Some(Upload::Loaded(_, model)) = project {
        clips.extend(
            model
                .0
                .model()
                .animations
                .iter()
                .map(|clip| Choice::new(&clip.name, &clip.name)),
        );
    }
    let value = at(&form, &path).as_str().unwrap_or_default().to_owned();
    if !clips.iter().any(|clip| clip.id == value) {
        clips.push(Choice::new(&value, format!("{value} (saved)")));
    }
    rsx! {
        Select { id:form.id(&format!("{track}/actor/kind")),label:"Animate",value:kind,options,
            on_select:{
                let actor=format!("{track}/actor");
                move |next:String|if body.peek().payload.pointer(&actor).is_some_and(|a|a["kind"]!=next){
                    body.write().set(&actor,json!({"kind":next,"id":""}));
                }
            } }
        EntryPicker { form:form.clone(),path:"{track}/actor/id",label:"Who appears",family:"atoll.{kind}" }
        Select { id:form.id(&path),label:"Animation",value,options:clips,error:problem(&form,&path),
            hint:"The clip must exist in the chosen model. NPCs have no clips.",
            on_select:move |clip:String|if !clip.is_empty(){ body.write().set(&path,json!(clip)); } }
    }
}

#[component]
pub(super) fn Moment(form: Form, mut cursor: Cursor, t: usize, c: usize, duration: u64) -> Element {
    let mut body = form.body;
    let base = format!("/tracks/{t}");
    let track = at(&form, &base);
    let kind = track["kind"].as_str().unwrap_or_default();
    let path = format!("{base}/cues/{c}/value");
    let next = next_tick(&track, c, duration);
    let count = rows(&track["cues"]).len();
    let change = use_callback(move |add: bool| {
        let list = format!("/tracks/{t}/cues");
        let mut cues = body
            .peek()
            .payload
            .pointer(&list)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if c >= cues.len() {
            return;
        }
        if add {
            let Some(tick) = next else {
                return;
            };
            let mut copy = cues[c].clone();
            copy["tick"] = json!(tick);
            cues.insert(c + 1, copy);
            cursor.set((t, c + 1));
        } else if cues.len() > 1 {
            cues.remove(c);
            cursor.set((t, c.min(cues.len() - 1)));
        }
        body.write().set(&list, Value::Array(cues));
    });
    rsx! {
        section { class:"k-stack",aria_label:"Selected moment",
            h4 { "{title(&track)} · moment {c+1} of {count}" }
            Amount { form:form.clone(),path:"{base}/cues/{c}/tick",label:"At",unit:"seconds",scale:20.,
                hint:"Each moment on this track must come after the one before it." }
            match kind{
                "text"=>rsx!{ Words { form:form.clone(),path:path.clone() } },
                "sound"=>rsx!{ EntryPicker {form:form.clone(),path:path.clone(),family:"atoll.sound",label:"Play this sound"} },
                "actor"=>rsx!{ Performer { form:form.clone(),track:base.clone(),path:path.clone() } },
                "display"=>rsx!{ Scenery { form:form.clone(),path:path.clone() } },
                "event"=>rsx!{
                    Text { form:form.clone(),path:path.clone(),label:"Tell the game" }
                    p { class:"ui-field-help","Use the event name declared by the game. It runs only in a match." }
                },
                "fade"=>rsx!{
                    for (field,label) in [("fade_in_ticks","Cover the screen in"),("stay_ticks","Keep it black for"),("fade_out_ticks","Uncover it in")]{
                        Amount { key:"{field}",form:form.clone(),path:"{path}/{field}",label,unit:"seconds",scale:20. }
                    }
                },
                "camera"=>rsx!{
                    Point { form:form.clone(),path:"{path}/position",label:"Move to" }
                    Amount { form:form.clone(),path:"{path}/yaw",label:"Turn",unit:"degrees",whole:false }
                    Amount { form:form.clone(),path:"{path}/pitch",label:"Tilt",unit:"degrees",whole:false }
                },
                "particle"=>rsx!{
                    Pick { form:form.clone(),path:"{path}/particle",label:"Scatter",options:choices(&[
                        ("minecraft:flame","Flames"),("minecraft:smoke","Smoke"),("minecraft:firework","Firework sparks"),
                        ("minecraft:cloud","Clouds"),("minecraft:cherry_leaves","Cherry leaves"),("minecraft:snowflake","Snowflakes")]) }
                    Amount { form:form.clone(),path:"{path}/count",label:"How many",unit:"particles" }
                    Point { form:form.clone(),path:"{path}/position",label:"Where they appear" }
                },
                _=>rsx!{p { "Use technical details to edit this track." }},
            }
            if !matches!(kind,"sound"|"event"|"actor"){
                if let Some(message)=form.errors.get(&path){p { class:"ui-field-error","{message}" }}
            }
            div { class:"ui-row",
                Button { id:"ce-cue-add",label:"Repeat at a later time",disabled:next.is_none(),on_press:move |_|change.call(true) }
                if count>1{
                    Button { id:"ce-cue-remove",label:"Remove this moment",variant:ButtonVariant::Quiet,on_press:move |_|change.call(false) }
                }
            }
            if next.is_none(){p { class:"ui-field-help","To add a moment, leave space before the next moment or the end of the scene." }}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{start, track};
    use super::*;

    #[test]
    fn repeat_respects_the_next_moment_and_the_end_of_a_fade() {
        let mut row = track("camera", "", 120);
        row["cues"].as_array_mut().unwrap().push(json!({"tick":10}));
        assert_eq!(next_tick(&row, 0, 120), Some(9));
        row["cues"][1]["tick"] = json!(1);
        assert_eq!(next_tick(&row, 0, 120), None);
        assert_eq!(next_tick(&track("fade", "", 10), 0, 10), None);
        assert_eq!(next_tick(&track("fade", "", 30), 0, 30), Some(10));
        assert_eq!(next_tick(&track("actor", "", 1), 0, 1), None);
    }

    #[test]
    fn every_track_can_be_added_to_a_short_title() {
        let mut scene = start(&"x".repeat(90));
        for kind in [
            "camera", "particle", "display", "sound", "fade", "event", "actor",
        ] {
            let mut row = track(kind, &atoll_types::ContentId::generate().to_string(), 120);
            if kind == "actor" {
                row["cues"][0]["value"] = json!("wave");
            }
            scene["tracks"].as_array_mut().unwrap().push(row);
        }
        let scene: atoll_content::Scene = serde_json::from_value(scene).unwrap();
        assert!(scene.analyze().1.is_empty());
    }
}
