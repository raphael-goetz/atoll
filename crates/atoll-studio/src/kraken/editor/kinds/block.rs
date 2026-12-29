//! A block and the item players use to place it.

use atoll_ui::{Button, ButtonVariant, Select, Slider, SliderValue, Switch};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{
    Kind, Page, no_check, no_name,
    world::{Drops, choices, drop_for, paths},
};
use crate::kraken::{
    Cms,
    editor::{
        Fields, PreviewPane,
        controls::{
            Amount, Group, MoreOptions, at,
            picker::{self, Choosing},
            problem,
        },
        fields::Form,
        picture, settle,
    },
};

pub(super) const KIND: Kind = Kind {
    schema: "atoll.block",
    page: |page| rsx! { Block { page } },
    check: no_check,
    name: no_name,
    shown: &["/model", "/hardness", "/light", "/collision", "/drops"],
    more: &["/item", "/sounds"],
    technical: &[
        "/carrier",
        "/fallback",
        "/tool",
        "/orientation",
        "/rotation",
        "/textures",
        "/properties",
        "/variants",
    ],
};

pub(super) fn start(name: &str) -> Value {
    let item = json!(settle::new_entry("atoll.item", name));
    json!({"model":null,"carrier":"note_block","collision":"full","fallback":"minecraft:stone",
        "hardness":1.5,"light":0,"item":item,"drops":[drop_for(&item)]})
}

/// A PNG supplies all six faces. Pin the texture revision alongside the
/// generated Java model so replacing a library file cannot retarget this edit.
async fn cube(cms: Cms, picture: Value) -> Result<Value, atoll_types::ApiError> {
    let path = picture["path"].as_str().unwrap_or_default();
    let model = json!({"parent":"minecraft:block/cube_all","textures":{"all":crate::content::java::resource(path)}});
    let bytes = model.to_string().into_bytes();
    let path = format!(
        "studio:models/block/cube_{}.json",
        blake3::hash(&bytes).to_hex()
    );
    let file =
        picture::register(&(cms.session.client)(), &path, "cube.json", "model", bytes).await?;
    Ok(json!({"model":file,"picture":picture}))
}

pub(in crate::kraken) fn apply(payload: &mut Value, file: &Value) {
    if file["picture"].is_object() {
        payload["model"] = file["model"].clone();
        payload["textures"]["all"] = file["picture"].clone();
    } else {
        if payload["model"]["path"]
            .as_str()
            .is_some_and(|p| p.starts_with("studio:models/block/cube_"))
            && let Some(map) = payload["textures"].as_object_mut()
        {
            map.remove("all");
        }
        payload["model"] = file.clone();
    }
}

#[component]
pub(in crate::kraken) fn Appearance(
    id: String,
    value: Value,
    error: Option<String>,
    on_pending: Option<EventHandler<()>>,
    on_select: EventHandler<Value>,
) -> Element {
    let cms = use_context::<Cms>();
    let mut busy = use_signal(|| false);
    let mut failed = use_signal(|| false);
    let shown = if value["picture"].is_object() {
        value["picture"].clone()
    } else {
        value
    };
    rsx! {
        fieldset { class:"k-stack k-form-root",disabled:busy(),aria_label:"Block appearance",
            crate::library::AssetField { id,label:"Picture or Java model",field:"/block_model",texture:"block",inline_upload:true,
                value:shown,error,on_select:move |file:Value| {
                    if *busy.peek() {return;}
                    failed.set(false);
                    if file["path"].as_str().is_some_and(|p|p.ends_with(".png")) {
                        busy.set(true);
                        if let Some(pending) = on_pending {
                            pending.call(());
                        }
                        spawn(async move {
                            match cube(cms,file).await {
                                Ok(binding)=>on_select.call(binding),
                                Err(_)=>failed.set(true),
                            }
                            busy.set(false);
                        });
                    } else {
                        on_select.call(file);
                    }
                } }
            if busy() { p { role:"status","Putting the picture on all six sides…" } }
            if failed() { p { role:"alert","Could not save the cube. Check that you can upload models and choose the picture again." } }
        }
    }
}

fn passable(mut payload: Value, through: bool) -> Value {
    let (carrier, collision, fallback) = if through {
        ("tripwire", "none", "minecraft:air")
    } else {
        ("note_block", "full", "minecraft:stone")
    };
    payload["carrier"] = json!(carrier);
    payload["collision"] = json!(collision);
    if !payload["fallback"].is_null() {
        payload["fallback"] = json!(fallback);
    }
    payload
}

fn drops_itself(payload: &Value) -> bool {
    payload["item"].is_string()
        && payload["drops"].as_array().is_some_and(|drops| {
            matches!(drops.as_slice(), [drop] if drop["item"]==payload["item"] &&
            drop["min"]==1 && drop["max"]==1 && drop["chance"].as_f64()==Some(1.))
        })
}

/// Keep an explicit drop table unchanged when the placing item changes.
fn placing(mut payload: Value, item: Value) -> Value {
    if drops_itself(&payload) {
        payload["drops"][0]["item"] = item.clone();
    }
    payload["item"] = item;
    payload
}

#[component]
fn Loot(form: Form, name: String) -> Element {
    let mut body = form.body;
    let payload = at(&form, "");
    let title = if drops_itself(&payload) {
        "self"
    } else if payload["drops"].as_array().is_none_or(Vec::is_empty) {
        "none"
    } else {
        "other"
    };
    let id = form.id("/drops");
    let mut open = use_signal(|| false);
    rsx! {
        Select { id:"{id}-kind",label:"When broken, it drops",
            options:choices(&[("self","Itself"),("other","Another item"),("none","Nothing")]),value:title,
            hint:if title=="self" {Some("Players get the item that places this block.".to_owned())} else {None},
            on_select:move |choice:String| {
                match choice.as_str() {
                    "none"=>body.write().set("/drops",json!([])),
                    "self"=>{
                        let mut next=body.peek().payload.clone();
                        if !next["item"].is_string() { next["item"]=json!(settle::new_entry("atoll.item",&name)); }
                        next["drops"]=json!([drop_for(&next["item"])]);
                        body.write().set("",next);
                    }
                    _=>open.set(true),
                }
            } }
        if open() {
            Choosing { form:form.clone(),id:"{id}-which",family:"atoll.item",selected:"",
                on_close:move |_|open.set(false),on_choose:move |item:String| {
                    body.write().set("/drops",json!([drop_for(&json!(item))]));
                    open.set(false);
                } }
        }
        if title=="other" { Drops { form } }
    }
}

/// Optional links have a clear action. The containing sounds object may
/// itself be absent on a perfectly valid block.
#[component]
fn LinkField(form: Form, path: String, label: String) -> Element {
    let mut body = form.body;
    let id = form.id(&path);
    let mut open = use_signal(|| false);
    let placing_item = path == "/item";
    let family = if placing_item {
        "atoll.item"
    } else {
        "atoll.sound"
    };
    let current = at(&form, &path).as_str().unwrap_or_default().to_owned();
    picker::use_names(&form, vec![current.clone()]);
    let caption = picker::name_of(&form, family, &current).unwrap_or_else(|| {
        if current.is_empty() {
            "None".into()
        } else {
            "Choose another one".into()
        }
    });
    let change = use_callback(move |next: Value| {
        let mut value = body.peek().payload.clone();
        if placing_item {
            value = placing(value, next);
        } else if let Some(key) = path.strip_prefix("/sounds/") {
            value["sounds"][key] = next;
        }
        body.write().set("", value);
    });
    rsx! {
        div { class:"ui-row",
            Button { id:id.clone(),label:"{label} · {caption}",on_press:move |_|open.set(true) }
            if !current.is_empty() && !placing_item {
                Button { label:"Clear {label}",variant:ButtonVariant::Quiet,on_press:move |_|change.call(Value::Null) }
            }
        }
        if open() {
            Choosing { form,id,family,selected:current,on_close:move |_|open.set(false),
                on_choose:move |item:String| { change.call(json!(item));open.set(false); } }
        }
    }
}

#[component]
fn Block(page: Page) -> Element {
    let Page {
        form,
        payload,
        saved,
        version,
        dirty,
        writable,
    } = page;
    let mut body = form.body;
    let published = saved.head.is_some();
    let name = crate::kraken::names::words(&saved.key);
    let light = payload["light"].as_i64().unwrap_or_default() as i32;
    let level = match light {
        0 => "No light",
        1..=6 => "Dim",
        7..=13 => "Bright",
        14 => "Like a torch",
        _ => "As bright as daylight",
    };
    let picture = if payload["textures"]["all"].is_object()
        && payload["model"]["path"]
            .as_str()
            .is_some_and(|p| p.starts_with("studio:models/block/cube_"))
    {
        payload["textures"]["all"].clone()
    } else {
        payload["model"].clone()
    };
    let selected = payload["model"].clone();
    rsx! {
        PreviewPane { family:KIND.schema,version,saved,payload:payload.clone(),dirty }
        Fields { writable,
            Appearance { id:form.id("/model"),value:picture,error:problem(&form,"/model"),
                on_select:move |file:Value| {
                    let mut next=body.peek().payload.clone();
                    if next["model"]==selected {
                        apply(&mut next,&file);
                        body.write().set("",next);
                    }
                } }
            Amount { form:form.clone(),path:"/hardness",label:"Breaks like",whole:false,
                steps:vec![("At once",0.),("Dirt",0.5),("Wood",2.),("Stone",1.5),("Obsidian",50.)],
                hint:"The server still uses the underlying block’s mining speed. Unbreakable blocks are unavailable." }
            Slider { id:form.id("/light"),label:"Light · {level}",max:15,value:SliderValue::Single(light),
                hint:"Saved for the block. The server does not apply custom light yet.",
                on_change:move |next| if let SliderValue::Single(level)=next {body.write().set("/light",json!(level));} }
            Switch { id:form.id("/collision"),label:"Players walk through it",checked:payload["collision"]=="none",
                disabled:published, hint:published.then(||"To change this after publishing, make a copy.".to_owned()),
                on_toggle:move |through| if !published {
                    let next=passable(body.peek().payload.clone(),through);
                    body.write().set("",next);
                } }
            Loot { form:form.clone(),name }
            MoreOptions { form:form.clone(),paths:paths(KIND.more),
                LinkField { form:form.clone(),path:"/item",label:"Item that places it" }
                Group { title:"Sounds",
                    for (key,label) in [("place","Placing"),("break_sound","Breaking"),("interact","Using")] {
                        LinkField { key:"{key}",form:form.clone(),path:"/sounds/{key}",label }
                    }
                    details { class:"ui-disclosure",summary { "Sounds saved but not played yet" }
                        for (key,label) in [("step","Walking"),("hit","Mining"),("fall","Landing")] {
                            LinkField { key:"{key}",form:form.clone(),path:"/sounds/{key}",label }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacing_a_cube_keeps_unrelated_bindings_and_their_revisions() {
        let mut payload = start("Lamp");
        let accent = json!({"path":"shop:accent.png","hash":"a".repeat(64)});
        payload["textures"] = json!({"accent":accent});
        let cube = json!({
            "model":{"path":"studio:models/block/cube_123.json","hash":"b".repeat(64)},
            "picture":{"path":"shop:lamp.png","hash":"c".repeat(64)}
        });
        apply(&mut payload, &cube);
        assert_eq!(payload["textures"]["all"], cube["picture"]);
        let file = json!({"path":"shop:lamp.json","hash":"d".repeat(64)});
        apply(&mut payload, &file);
        assert_eq!(payload["model"], file);
        assert_eq!(payload["textures"], json!({"accent":accent}));
    }

    #[test]
    fn changing_the_placing_item_preserves_a_custom_roll() {
        let mut payload = start("Lamp");
        assert!(drops_itself(&payload));
        let next = placing(payload.clone(), json!("new item"));
        assert_eq!(next["drops"][0]["item"], "new item");
        payload["drops"][0]["chance"] = json!(0.7);
        let next = placing(payload.clone(), json!("new item"));
        assert_eq!(next["drops"], payload["drops"]);
        let next = passable(next, true);
        assert_eq!(next["carrier"], "tripwire");
        assert_eq!(next["fallback"], "minecraft:air");
        assert_eq!(next["drops"], payload["drops"]);
    }
}
