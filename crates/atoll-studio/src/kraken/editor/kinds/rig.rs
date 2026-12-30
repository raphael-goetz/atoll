//! A Blockbench file, its texture slots and the existing pose workbench.

use super::{
    Kind, Page,
    mob::{ModelView, use_project},
    no_check, no_name,
};
use crate::{
    content::Upload,
    kraken::editor::{
        Fields, child,
        controls::{at, problem},
        fields::Form,
    },
    library::AssetField,
};
use atoll_ui::{Button, ButtonVariant, Choice, Select};
use dioxus::prelude::*;
use serde_json::{Value, json};

pub(super) const KIND: Kind = Kind {
    schema: "atoll.rig",
    page: |page| rsx! {Rig{page}},
    check: no_check,
    name: no_name,
    shown: &["/model", "/textures"],
    more: &[],
    technical: &[],
};

/// Keep even overrides whose slot vanished in a replacement project. The
/// author can then remove them individually or choose the old project again.
fn slots(project: Option<&Upload>, bindings: &Value) -> Vec<Choice> {
    let mut choices = Vec::new();
    if let Some(Upload::Loaded(_, model)) = project {
        for (index, texture) in model.0.model().textures.iter().enumerate() {
            let name = crate::library::file_name(&texture.name);
            let number = index + 1;
            let label = if name.is_empty() {
                format!("Texture {number}")
            } else {
                format!("{number} · {name}")
            };
            choices.push(Choice::new(&texture.id, label));
        }
    }
    for (name, _) in bindings.as_object().into_iter().flatten() {
        if !choices.iter().any(|slot| slot.id == *name) {
            choices.push(Choice::new(
                name,
                format!("Saved picture · {}", crate::library::file_name(name)),
            ));
        }
    }
    choices
}

fn replace(mut bindings: Value, slot: &str, file: Value) -> Value {
    if !bindings.is_object() {
        bindings = json!({});
    }
    bindings[slot] = file;
    bindings
}

#[component]
fn Textures(form: Form, options: Vec<Choice>, loaded: bool) -> Element {
    let mut selected = use_signal(String::new);
    if !loaded {
        return rsx! { p { class: "ui-loading", role:"status","Loading pictures…" } };
    }
    let Some(slot) = options
        .iter()
        .find(|slot| slot.id == selected())
        .or_else(|| options.first())
    else {
        return rsx! {p { class:"ui-field-help","There are no texture slots to change." }};
    };
    let id = slot.id.clone();
    let label = slot.label.clone();
    let path = child("/textures", &id);
    let file = at(&form, &path);
    let mut body = form.body;
    let picker = rsx! {
        AssetField { key:"{path}",id:form.id(&path),field:path.clone(),label:"Picture for {label}",value:file.clone(),inline_upload:true,
            error:problem(&form,&path),on_select:{
                let id=id.clone();
                move |asset:Value|{
                    let next=replace(body.peek().payload["textures"].clone(),&id,asset);
                    body.write().set("/textures",next);
                }
            } }
    };
    rsx! {
        if options.len()>1{
            Select { id:form.id("/textures"),label:"Texture to change",options,value:id.clone(),on_select:move |next|selected.set(next) }
        }
        {picker}
        if file.is_object(){
            Button { id:format!("{}-clear",form.id(&path)),label:"Use the project’s picture",variant:ButtonVariant::Quiet,
                on_press:move |_|body.write().remove("/textures",&id) }
        }else{
            p { class:"ui-field-help","The project supplies this picture. Choose a file to replace it on this model." }
        }
    }
}

#[component]
fn Rig(page: Page) -> Element {
    let Page {
        form,
        payload,
        writable,
        ..
    } = page;
    let mut body = form.body;
    let project = use_project(payload.clone());
    let options = slots(project.as_ref(), &payload["textures"]);
    let loaded = project.is_some();
    rsx! {
        ModelView { project }
        Fields { writable,
            AssetField { id:form.id("/model"),label:"Blockbench project",field:"/rig",inline_upload:true,
                value:payload["model"].clone(),error:problem(&form,"/model"),on_select:move |file|body.write().set("/model",file) }
            Textures { form,options,loaded }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn changing_one_picture_preserves_the_others_even_without_the_project() {
        let old = json!({"cloth/trim":{"path":"demo:trim.png"}});
        let next = replace(old.clone(), "rim~1", json!({"path":"demo:rim.png"}));
        assert_eq!(next["cloth/trim"], old["cloth/trim"]);
        assert_eq!(slots(None, &next).len(), 2);
        assert_eq!(next.pointer(&child("", "rim~1")), Some(&next["rim~1"]));
        assert_eq!(replace(Value::Null, "0", json!(1)), json!({"0":1}));
    }
}
