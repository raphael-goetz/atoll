//! The piece, the item that places it and what players can do with it.

use super::{
    Kind, Page,
    world::{Pick, Point, choices, names, paths},
};
use crate::kraken::editor::{
    Fields, PreviewPane,
    controls::{ActionField, Amount, Group, MoreOptions, Rows, at, picker::EntryPicker, problem},
    fields::{Definition, Errors, Form},
};
use atoll_ui::{Button, ButtonVariant, TextField};
use dioxus::prelude::*;
use serde_json::{Value, json};

pub(super) const KIND: Kind = Kind {
    schema: "atoll.furniture",
    page: |page| rsx! { Furniture { page } },
    check,
    name,
    shown: &[
        "/item",
        "/shape/model",
        "/shape/rotation",
        "/shape/seats",
        "/shape/collision_boxes",
        "/shape/interaction_boxes",
        "/on_use",
    ],
    more: &[
        "/permission",
        "/shape/display/translation",
        "/shape/display/rotation",
    ],
    technical: &["/shape/display/scale"],
};

fn bounds() -> Value {
    json!({"min":[-0.5,0,-0.5],"max":[0.5,1,0.5]})
}

pub(super) fn start() -> Value {
    json!({"item":"","shape":{"model":null,"rotation":"cardinal","seats":[],"collision_boxes":[],"interaction_boxes":[bounds()]}})
}

fn name(_: &Value, path: &str) -> Option<String> {
    let mut parts = path.trim_start_matches('/').split('/');
    Some(
        match parts.next()? {
            "shape" => match parts.next()? {
                "collision_boxes" => "Solid boxes",
                "interaction_boxes" => "Clickable boxes",
                "seats" => "Seats",
                "model" => "A model",
                "display" => "How the model sits",
                _ => return None,
            },
            "item" => "The item that places it",
            "on_use" => "What happens when used",
            "permission" => "Who may place it",
            _ => return None,
        }
        .into(),
    )
}

const SOLID: &str = "/shape/collision_boxes";
const CLICK: &str = "/shape/interaction_boxes";
const SEATS: &str = "/shape/seats";

fn check(_: &Definition, payload: &Value) -> Errors {
    let mut errors = Errors::new();
    if let Some(node) = payload["permission"].as_str()
        && !atoll_content::valid_permission(node)
    {
        errors.insert("/permission".into(),"Use a permission such as shop:place.chair, up to 128 lowercase letters, digits and separators.".into());
    }
    if let Ok(piece) = serde_json::from_value::<atoll_content::Furniture>(payload["shape"].clone())
    {
        if piece.display.scale != 1. {
            errors.insert(
                "/shape/display/scale".into(),
                "Keep the scale at 1 and resize the model in Blockbench.".into(),
            );
        }
        let cells = piece.most_cells();
        if piece.collision_boxes.is_empty() && piece.interaction_boxes.is_empty() {
            errors.insert(
                CLICK.into(),
                "Add a clickable or solid box so players can remove the piece.".into(),
            );
        } else if cells > atoll_content::MAX_FURNITURE_CELLS {
            errors.insert(
                SOLID.into(),
                "Make the solid boxes smaller. They can fill at most 64 blocks.".into(),
            );
        } else if cells + piece.interaction_boxes.len() > atoll_content::MAX_HITBOXES {
            errors.insert(
                CLICK.into(),
                "Use at most 64 solid blocks and clickable boxes together.".into(),
            );
        }
    }
    errors
}

#[component]
fn Parts(form: Form, path: String, title: String, add: String, least: usize) -> Element {
    let seats = path == SEATS;
    let labels = names(&at(&form, ""), &path, &title);
    let row = {
        let (form, path) = (form.clone(), path.clone());
        use_callback(move |index: usize| {
            let part = format!("{path}/{index}");
            let wrong = problem(&form, &part).is_some();
            rsx! {
                details { class:"ui-disclosure",open:wrong,
                    summary { "{title} {index+1}" }
                    div { class:"k-stack",
                        if seats {
                            Point { form:form.clone(),path:"{part}/position",label:"Where the player sits" }
                            Amount { form:form.clone(),path:"{part}/yaw",label:"Turn the seat",unit:"degrees",whole:false,
                                steps:vec![("Face forward",0.),("Face left",90.),("Face back",180.),("Face right",-90.)] }
                        }else{
                            Point { form:form.clone(),path:"{part}/min",label:"Lower corner" }
                            Point { form:form.clone(),path:"{part}/max",label:"Upper corner" }
                        }
                    }
                }
            }
        })
    };
    rsx! {
        Rows { form:form.clone(),path:path.clone(),names:labels,row,least,add,
            most:(!seats).then_some(atoll_content::MAX_HITBOXES),
            fresh:if seats {json!({"position":[0,0.5,0],"yaw":0})}else{bounds()} }
        if let Some(words)=form.errors.get(&path) { p { class:"ui-field-error","{words}" } }
    }
}

#[component]
fn Layout(form: Form) -> Element {
    let payload = at(&form, "");
    let empty = |path: &str| {
        payload
            .pointer(path)
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty)
    };
    let wrong = [CLICK, SOLID, SEATS]
        .iter()
        .any(|path| problem(&form, path).is_some());
    rsx! {
        details { class:"ui-disclosure",open:wrong,
            summary { "Seats and boxes" }
            div { class:"k-stack",
                p { class:"ui-field-help","Green marks seats in boarding order. Amber boxes fill whole blocks. Blue boxes can be clicked through empty space. Keep at least one box." }
                Parts { form:form.clone(),path:SEATS,title:"Seat",add:"Add a seat",least:0 }
                Parts { form:form.clone(),path:SOLID,title:"Solid box",add:"Add a solid box",least:usize::from(empty(CLICK)) }
                Parts { form,path:CLICK,title:"Clickable box",add:"Add a clickable box",least:usize::from(empty(SOLID)) }
            }
        }
    }
}

#[component]
fn Offset(form: Form) -> Element {
    let mut body = form.body;
    let display = at(&form, "/shape/display");
    rsx! {
        Group { title:"How the model sits",
            p { class:"ui-field-help","These changes move the picture. The seats and boxes stay in place." }
            for (key,label,unit) in [("translation","Move the model","blocks"),("rotation","Turn the model","degrees")]{
                if display[key].is_array(){
                    Point { key:"{key}",form:form.clone(),path:"/shape/display/{key}",label,unit }
                }else{
                    Button { key:"{key}",variant:ButtonVariant::Quiet,label,on_press:move |_|{
                        let mut next=body.peek().payload["shape"]["display"].clone();
                        next[key]=json!([0,0,0]);
                        body.write().set("/shape/display",next);
                    } }
                }
            }
        }
    }
}

#[component]
fn Furniture(page: Page) -> Element {
    let Page {
        form,
        payload,
        saved,
        version,
        dirty,
        writable,
    } = page;
    let mut body = form.body;
    rsx! {
        PreviewPane { family:KIND.schema,version,saved,payload:payload.clone(),dirty }
        Fields { writable,
            crate::library::AssetField { id:form.id("/shape/model"),field:"/shape/model",label:"Model",inline_upload:true,
                value:payload["shape"]["model"].clone(),error:problem(&form,"/shape/model"),
                on_select:move |file|body.write().set("/shape/model",file) }
            EntryPicker { form:form.clone(),path:"/item",family:"atoll.item",label:"Item that places it",
                hint:"Use a separate item for each piece of furniture." }
            Pick { form:form.clone(),path:"/shape/rotation",label:"How it turns",options:choices(&[
                ("fixed","Always faces north"),("cardinal","Four directions"),("sixteen_way","Sixteen directions"),("free","Faces the player exactly")]) }
            Layout { form:form.clone() }
            ActionField { form:form.clone(),path:"/on_use",label:"When a player uses it",
                nothing:if payload["shape"]["seats"].as_array().is_some_and(|s|!s.is_empty()) {"Sit down"}else{"Nothing"} }
            MoreOptions { form:form.clone(),paths:paths(KIND.more),
                TextField { id:form.id("/permission"),label:"Who may place it",placeholder:"Everyone who may build",
                    hint:"Leave blank for all builders or require a permission such as shop:place.chair.",
                    value:payload["permission"].as_str().unwrap_or_default().to_owned(),error:problem(&form,"/permission"),
                    on_edit:move |node:String|if node.is_empty(){ body.write().remove("","permission"); }else{ body.write().set("/permission",json!(node)); } }
                Offset { form }
            }
        }
    }
}
