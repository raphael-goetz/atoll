//! Controls shared by things in the world.

use atoll_ui::{Choice, Select, TextField, TextKind};
use dioxus::prelude::*;
use serde_json::{Value, json};

use crate::kraken::editor::{
    controls::{
        Amount, Rows, at,
        picker::{self, EntryPicker},
        problem,
    },
    fields::Form,
};

pub(super) fn choices(rows: &[(&str, &str)]) -> Vec<Choice> {
    rows.iter()
        .map(|(key, name)| Choice::new(*key, *name))
        .collect()
}

pub(super) fn names(payload: &Value, path: &str, noun: &str) -> Vec<String> {
    (1..=payload
        .pointer(path)
        .and_then(Value::as_array)
        .map_or(0, Vec::len))
        .map(|index| format!("{noun} {index}"))
        .collect()
}

pub(super) fn paths(rows: &[&str]) -> Vec<String> {
    rows.iter().map(|path| (*path).to_owned()).collect()
}

/// Preserve a value outside the usual choices, including custom biomes.
#[component]
pub(super) fn Pick(
    form: Form,
    path: String,
    label: String,
    mut options: Vec<Choice>,
    #[props(default)] usual: String,
    hint: Option<String>,
) -> Element {
    let mut body = form.body;
    let value = at(&form, &path).as_str().unwrap_or(&usual).to_owned();
    if !options.iter().any(|option| option.id == value) {
        options.push(Choice::new(&value, crate::kraken::names::words(&value)));
    }
    rsx! {
        Select { id:form.id(&path), label, options, value, hint, error:problem(&form,&path),
            on_select:move |next:String| {
                if next.is_empty() && let Some((parent,key))=path.rsplit_once('/') {
                    body.write().remove(parent,key);
                } else {
                    body.write().set(&path,json!(next));
                }
            } }
    }
}

#[component]
pub(super) fn Biome(form: Form, path: String) -> Element {
    let options = [
        "plains",
        "forest",
        "desert",
        "savanna",
        "taiga",
        "swamp",
        "jungle",
        "river",
        "ocean",
        "snowy_plains",
        "meadow",
        "cherry_grove",
        "mushroom_fields",
        "deep_dark",
        "nether_wastes",
        "the_end",
    ]
    .into_iter()
    .map(|biome| {
        Choice::new(
            format!("minecraft:{biome}"),
            crate::kraken::names::words(biome),
        )
    })
    .collect::<Vec<_>>();
    rsx! { Pick { form,path,label:"Biome",options } }
}

#[component]
pub(super) fn Point(
    form: Form,
    path: String,
    label: String,
    #[props(default="blocks".to_owned())] unit: String,
) -> Element {
    let mut body = form.body;
    let point = at(&form, &path);
    rsx! {
        div { class:"kr-stack", role:"group", aria_label:"{label} in {unit}",
            span { class:"ui-field-label", "{label} ({unit})" }
            div { class:"ce-point",
                for (i,axis) in ["X","Y","Z"].into_iter().enumerate() {
                    TextField { key:"{axis}", id:form.id(&format!("{path}/{i}")), label:axis,
                        kind:TextKind::Number, value:point[i].as_str().map_or_else(||point[i].to_string(),str::to_owned),
                        on_edit:{
                            let field=format!("{path}/{i}");
                            move |s:String| {
                                let value=s.parse::<serde_json::Number>().map_or(Value::String(s),Value::Number);
                                body.write().set(&field,value);
                            }
                        } }
                }
            }
            if let Some(words)=problem(&form,&path) { p { class:"ui-field-error","{words}" } }
        }
    }
}

pub(super) fn drop_for(item: &Value) -> Value {
    json!({"item":item,"min":1,"max":1,"chance":1})
}

#[component]
pub(super) fn Drops(form: Form) -> Element {
    let rows = at(&form, "/drops");
    picker::use_names(
        &form,
        rows.as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| row["item"].as_str().map(str::to_owned))
            .collect(),
    );
    let names = rows
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(index, drop)| {
            picker::name_of(
                &form,
                "atoll.item",
                drop["item"].as_str().unwrap_or_default(),
            )
            .unwrap_or_else(|| format!("drop {}", index + 1))
        })
        .collect::<Vec<_>>();
    let row = {
        let form = form.clone();
        use_callback(move |index: usize| {
            let path = format!("/drops/{index}");
            rsx! {
                div { class:"k-stack",
                    EntryPicker { form:form.clone(), family:"atoll.item", path:"{path}/item", label:"What drops" }
                    Amount { form:form.clone(), path:"{path}/chance", label:"Chance", unit:"%", whole:false, scale:0.01,
                        range_error:"Choose between 0% and 100%." }
                    div { class:"ui-row",
                        Amount { form:form.clone(), path:"{path}/min", label:"At least",unit:"items" }
                        Amount { form:form.clone(), path:"{path}/max", label:"At most",unit:"items" }
                    }
                }
            }
        })
    };
    rsx! {
        Rows { form, path:"/drops", names, row, most:atoll_content::MAX_DROPS,
            add:"Add a drop", fresh:drop_for(&json!("")) }
    }
}
