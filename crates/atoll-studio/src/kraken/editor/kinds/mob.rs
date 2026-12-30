//! A creature, its model and the things it does, in priority order.

use super::{
    Kind, Page,
    world::{Biome, Drops, Pick, Point, choices, names, paths},
};
use crate::{
    content::{Shared, Upload},
    kraken::{
        Cms, View,
        editor::{
            Fields,
            controls::{Amount, Faces, Group, MoreOptions, Rows, at, picker::EntryPicker, problem},
            fields::{Definition, Errors, Form},
        },
        models,
    },
};
use atoll_ui::{Button, ButtonVariant, Choice, Select, Slider, SliderValue};
use dioxus::prelude::*;
use serde_json::{Value, json};

pub(super) const KIND: Kind = Kind {
    schema: "atoll.mob",
    page: |page| rsx! { Mob { page } },
    check,
    name,
    shown: &[
        "/model",
        "/stats/max_health",
        "/stats/attack_damage",
        "/stats/movement_speed",
        "/goals",
    ],
    more: &[
        "/stats/hurt_cooldown_ticks",
        "/drops",
        "/spawn_rules",
        "/body",
        "/hitboxes",
        "/animations",
    ],
    technical: &[],
};

fn hitbox() -> Value {
    json!({"min":[-0.3,0,-0.3],"max":[0.3,1.8,0.3],"damage":1})
}

pub(super) fn start() -> Value {
    json!({"model":"","stats":{"max_health":20,"attack_damage":2,"movement_speed":0.2},
        "hitboxes":[hitbox()],"goals":[goal("look_at_player")],"body":{"width":0.6,"height":1.8},
        "animations":{},"drops":[],"spawn_rules":[]})
}

fn name(_: &Value, path: &str) -> Option<String> {
    Some(
        match path.split('/').nth(1)? {
            "stats" => match path.rsplit('/').next()? {
                "max_health" => "Health",
                "attack_damage" => "Damage",
                "movement_speed" => "Speed",
                _ => "Time between hits",
            },
            "goals" => "Behaviour",
            "spawn_rules" => "Where it appears",
            "hitboxes" => "Where players can hit it",
            "model" => "A model",
            "drops" => "What it drops",
            _ => return None,
        }
        .into(),
    )
}

fn check(_: &Definition, value: &Value) -> Errors {
    let mut errors = Errors::new();
    for (field, low, message) in [
        (
            "max_health",
            true,
            "Choose more than zero and at most 512 hearts.",
        ),
        ("attack_damage", false, "Choose between 0 and 512 hearts."),
    ] {
        if let Some(n) = value["stats"][field].as_f64()
            && (!(0.0..=1024.).contains(&n) || low && n == 0.)
        {
            errors.insert(format!("/stats/{field}"), message.to_owned());
        }
    }
    errors
}

const BEHAVIOUR: &[(&str, &str)] = &[
    ("look_at_player", "Looks at the nearest player"),
    ("wander", "Wanders around its home"),
    ("melee", "Chases and attacks players it sees"),
];

fn goal(kind: &str) -> Value {
    match kind {
        "wander" => json!({"kind":kind,"radius":8}),
        "melee" => json!({"kind":kind,"range":16,"reach":2,"cooldown_ticks":20}),
        _ => json!({"kind":"look_at_player","range":12}),
    }
}

#[component]
fn Behaviour(form: Form) -> Element {
    let mut body = form.body;
    let labels = names(&body.read().payload, "/goals", "behaviour");
    let row = {
        let form = form.clone();
        use_callback(move |i: usize| {
            let path = format!("/goals/{i}");
            let kind = at(&form, &path)["kind"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            rsx! {
                div { class:"kr-stack",
                    Select { id:form.id(&format!("{path}/kind")), label:format!("Priority {}",i+1),
                        options:choices(BEHAVIOUR),value:kind.clone(),
                        on_select:move |next:String|body.write().set(&format!("/goals/{i}"),goal(&next)) }
                    if kind=="wander" {
                        Amount { form:form.clone(),path:"{path}/radius", label:"Stays within",unit:"blocks of home",whole:false }
                    } else {
                        Amount { form:form.clone(),path:"{path}/range", label:"Notices players within",unit:"blocks",whole:false,usual:16. }
                    }
                    if kind=="melee" {
                        Amount { form:form.clone(),path:"{path}/reach", label:"Can hit from",unit:"blocks",whole:false }
                        Amount { form:form.clone(),path:"{path}/cooldown_ticks", label:"Waits between attacks",unit:"seconds",scale:20.,
                            range_error:"Wait at least 0.05 seconds." }
                    }
                }
            }
        })
    };
    rsx! {
        Group { title:"Behaviour",
            if labels.is_empty() { p { class:"ui-field-help","Stands still." } }
            Rows { form, path:"/goals",names:labels,row,most:atoll_content::MAX_GOALS,add:"Add a behaviour",fresh:goal("wander") }
        }
    }
}

#[component]
fn Spawning(form: Form) -> Element {
    let mut body = form.body;
    let labels = names(&body.read().payload, "/spawn_rules", "place");
    let row = {
        let form = form.clone();
        use_callback(move |i: usize| {
            let path = format!("/spawn_rules/{i}");
            let rule = at(&form, &path);
            let low = rule["min_light"].as_i64().unwrap_or_default() as i32;
            let high = rule["max_light"].as_i64().unwrap_or(15) as i32;
            rsx! {
                div { class:"k-stack",
                    Biome { form:form.clone(), path:"{path}/biome" }
                    Slider { id:form.id(&format!("{path}/light")),label:"Light level", max:15,value:SliderValue::Range(low,high),
                        hint:"From complete darkness (0) to full daylight (15).",
                        on_change:move |range| if let SliderValue::Range(min,max)=range {
                            let path=format!("/spawn_rules/{i}");
                            let mut next=body.peek().payload.pointer(&path).cloned().unwrap_or_default();
                            next["min_light"]=json!(min);
                            next["max_light"]=json!(max);
                            body.write().set(&path,next);
                        } }
                    Amount { form:form.clone(),path:"{path}/max_alive",label:"At most this many on one server",unit:"mobs",usual:4. }
                    Amount { form:form.clone(),path:"{path}/weight",label:"How often",hint:"Twice the weight gives twice the chance among eligible mobs." }
                }
            }
        })
    };
    rsx! {
        Group { title:"Where it appears",
            if labels.is_empty() {
                p { class:"ui-field-help","Only when a game or an operator spawns it." }
            } else {
                p { class:"ui-field-help","The server must allow natural spawning." }
            }
            Rows { form, path:"/spawn_rules", names:labels,row, most:atoll_content::MAX_SPAWN_RULES,
                add:"Add a biome",fresh:json!({"biome":"minecraft:plains","min_light":0,"max_light":15,"weight":1,"max_alive":4}) }
        }
    }
}

#[component]
fn Targets(form: Form, bones: Vec<Choice>) -> Element {
    let labels = names(&form.body.read().payload, "/hitboxes", "target");
    let row = {
        let form = form.clone();
        use_callback(move |i: usize| {
            let path = format!("/hitboxes/{i}");
            rsx! {
                details { class:"ui-disclosure", open:problem(&form,&path).is_some(),
                    summary { "Target {i+1}" }
                    div { class:"k-stack",
                        Pick { form:form.clone(),path:"{path}/bone",label:"Moves with",options:bones.clone() }
                        Point { form:form.clone(),path:"{path}/min", label:"Lower corner" }
                        Point { form:form.clone(),path:"{path}/max", label:"Upper corner" }
                        Amount { form:form.clone(),path:"{path}/damage", label:"Damage taken",unit:"%",scale:0.01,whole:false,usual:1.,
                            range_error:"Choose between 0% and 10,000%." }
                    }
                }
            }
        })
    };
    rsx! {
        Group { title:"Where players can hit it",
            Rows { form,path:"/hitboxes",names:labels,row,most:atoll_content::MAX_HITBOXES,add:"Add a target",fresh:hitbox() }
        }
    }
}

/// Only a change of binding should restart the importer.
pub(super) fn use_project(rig: Value) -> Option<Upload> {
    let cms = use_context::<Cms>();
    let result = use_resource(use_reactive!(|rig| async move {
        match serde_json::from_value::<atoll_content::Rig>(rig) {
            Ok(rig) => models::load_project(cms, rig).await,
            Err(_) => Upload::Empty,
        }
    }));
    if result.state().cloned() == UseResourceState::Ready {
        result()
    } else {
        None
    }
}

#[component]
pub(super) fn ModelView(
    project: Option<Upload>,
    mob: Option<Shared<atoll_content::Mob>>,
    published: Option<(String, String)>,
) -> Element {
    let cms = use_context::<Cms>();
    rsx! {
        aside { class:"ce-preview-column k-stack", aria_label:"Model preview",
            match project {
                Some(Upload::Loaded(_,loaded))=>rsx! {
                    models::EntryModel { key:"{loaded.0.look()}",loaded,mob,published }
                },
                Some(Upload::Rejected(_,rejected))=>rsx! {
                    p { "The model could not be opened. Check the project and its textures." }
                    for issue in rejected.findings { p { class:"ui-field-help","{issue.message}" } }
                },
                Some(Upload::Empty)=>rsx! { p { "Choose a model to see it here." } },
                _=>rsx! { p { class: "ui-loading", role:"status","Loading the model…" } },
            }
            div { class:"ui-row",
                Button { label:"Open model editor", shell_link:true,variant:ButtonVariant::Neutral,
                    href:View::Models.route(Some(cms.network),cms.env).to_string() }
            }
        }
    }
}

#[component]
fn Mob(page: Page) -> Element {
    let Page {
        form,
        payload,
        saved,
        writable,
        ..
    } = page;
    let mut body = form.body;
    let faces = use_context::<Faces>().0;
    let id = payload["model"].as_str().unwrap_or_default();
    let rig = faces
        .read()
        .get(id)
        .map(|face| face.payload.clone())
        .unwrap_or_default();
    let project = use_project(rig);
    let mut clips = vec![Choice::new("", "No animation")];
    let mut bones = vec![Choice::new("", "Whole mob")];
    if let Some(Upload::Loaded(_, loaded)) = &project {
        let model = loaded.0.model();
        clips.extend(
            model
                .animations
                .iter()
                .map(|clip| Choice::new(&clip.name, &clip.name)),
        );
        bones.extend(
            model
                .bones
                .iter()
                .filter(|bone| !bone.name.is_empty())
                .map(|bone| Choice::new(&bone.name, &bone.name)),
        );
    }
    let mob = serde_json::from_value::<atoll_content::Mob>(payload.clone())
        .ok()
        .map(Shared::new);
    let published = saved
        .head
        .map(|_| (saved.id, crate::kraken::names::words(&saved.key)));
    rsx! {
        ModelView { project,mob,published }
        Fields { writable,
            EntryPicker { form:form.clone(), path:"/model", family:"atoll.rig", label:"Model" }
            div { class:"ui-row",
                Amount { form:form.clone(), path:"/stats/max_health",label:"Health", unit:"hearts",scale:2., whole:false,
                    range_error:"Choose more than zero and at most 512 hearts." }
                Amount { form:form.clone(), path:"/stats/attack_damage",label:"Damage per hit", unit:"hearts",scale:2., whole:false,
                    range_error:"Choose between 0 and 512 hearts." }
            }
            Amount { form:form.clone(),path:"/stats/movement_speed",label:"Speed",unit:"blocks per second",scale:0.05,whole:false,
                steps:vec![("Stands still",0.),("Slow · 2 blocks per second",0.1),("Walking · 4 blocks per second",0.2),("Running · 6 blocks per second",0.3)] }
            Behaviour { form:form.clone() }
            MoreOptions { form:form.clone(),paths:paths(KIND.more),
                Group { title:"What it drops", Drops { form:form.clone() } }
                Spawning { form:form.clone() }
                Group { title:"Movement",
                    if payload["animations"].is_object() {
                        Pick { form:form.clone(),path:"/animations/idle",label:"Standing",options:clips.clone() }
                        Pick { form:form.clone(),path:"/animations/walk",label:"Walking",options:clips }
                    } else {
                        Button { label:"Choose animations",on_press:move |_|body.write().set("/animations",json!({})) }
                    }
                    if payload["body"].is_object() {
                        Amount { form:form.clone(),path:"/body/width",label:"Width",unit:"blocks",whole:false }
                        Amount { form:form.clone(),path:"/body/height",label:"Height",unit:"blocks",whole:false }
                    } else {
                        Button { label:"Change body size",on_press:move |_|body.write().set("/body",json!({"width":0.6,"height":1.8})) }
                    }
                    Amount { form:form.clone(),path:"/stats/hurt_cooldown_ticks",label:"Protection after a hit",unit:"seconds",scale:20.,usual:10.,
                        range_error:"Choose between 0 and 60 seconds." }
                }
                Targets { form:form.clone(),bones }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_behaviours_start_with_playable_distances() {
        let mut payload = start();
        payload["model"] = json!(atoll_types::ContentId::generate());
        for (kind, _) in BEHAVIOUR {
            payload["goals"] = json!([goal(kind)]);
            let mob: atoll_content::Mob = serde_json::from_value(payload.clone()).unwrap();
            assert!(mob.analyze().1.is_empty());
            assert_eq!(payload["goals"][0]["kind"], *kind);
        }
    }
}
