//! An item belongs on the menu. A figure owns its click, so picking one
//! takes the author to that editor and leaves any existing action alone.
use atoll_ui::{Button, ButtonVariant, Glyph};
use dioxus::prelude::*;
use serde_json::Value;

use crate::kraken::{
    Cms, View,
    editor::{
        controls::{Problem, at, picker},
        fields::Form,
        kinds::grid::IconFor,
        settle,
    },
    explorer::{Sources, Start},
};

#[component]
pub(super) fn Openers(
    form: Form,
    id: String,
    draft: String,
    writable: bool,
    dirty: bool,
) -> Element {
    let cms = use_context::<Cms>();
    let mut body = form.body;
    let mut start = use_context::<Signal<Option<Start>>>();
    let mut choosing = use_signal(|| None::<String>);
    let mut notice = use_signal(String::new);
    let mut opening = use_signal(|| false);
    let items = at(&form, "/opened_by")
        .as_array()
        .cloned()
        .unwrap_or_default();
    picker::use_names(
        &form,
        items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
    );
    let pick = {
        let id = id.clone();
        let draft = draft.clone();
        use_callback(move |value: String| {
            let Some(family) = choosing.write().take() else {
                return;
            };
            notice.set(String::new());
            if !writable {
                return;
            }
            if family == "atoll.item" {
                let mut items = body.peek().payload["opened_by"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                if items.iter().any(|item| item == &value) {
                    notice.set("This item already opens the menu.".into());
                } else if items.len() < 16 {
                    items.push(Value::String(value));
                    body.write().set("/opened_by", Value::Array(items));
                }
                return;
            }
            if dirty || id.is_empty() || opening() {
                return;
            }
            let draft = draft.clone();
            if let Some((_, name)) = settle::wished_entry(&value) {
                let name = name.to_owned();
                let id = id.clone();
                opening.set(true);
                spawn(async move {
                    if let Some(seed) = Start::opener(cms, family.clone(), name, id).await {
                        let version = seed.version;
                        start.set(Some(seed));
                        cms.go(View::Entry {
                            schema: family,
                            version,
                            id: String::new(),
                            draft,
                        });
                    } else {
                        notice.set("Couldn’t open the editor. Try again.".into());
                    }
                    opening.set(false);
                });
            } else {
                cms.go(View::Entry {
                    schema: String::new(),
                    version: 0,
                    id: value,
                    draft,
                });
            }
        })
    };
    let link = |index: usize, value: &Value| {
        let item = value.as_str().unwrap_or_default();
        let name =
            picker::name_of(&form, "atoll.item", item).unwrap_or_else(|| "Missing item".into());
        let target = View::Entry {
            schema: String::new(),
            version: 0,
            id: item.into(),
            draft: draft.clone(),
        };
        rsx! {
            span {key:"{index}",class:"ce-opener",
                span {class:"ce-cell-art",aria_hidden:"true",IconFor {item:item.to_owned()}}
                if item.starts_with("cnt_") {
                    Link {to:target.route(Some(cms.network),cms.env),"{name}"}
                } else {"{name}"}
                if writable {
                    Button {label:"Remove {name}",icon:Glyph::Close,icon_only:true,variant:ButtonVariant::Quiet,
                        on_press:move |_|{
                            let mut items=body.peek().payload["opened_by"].as_array().cloned().unwrap_or_default();
                            if index<items.len() {
                                items.remove(index);
                                body.write().set("/opened_by",Value::Array(items));
                                notice.set(String::new());
                            }
                        }}
                }
            }
        }
    };
    rsx! {
        section {class:"kr-stack",aria_label:"Players open it with",
            h3 {"Players open it with"}
            if !items.is_empty() {
                div {class:"ui-row",for (index,item) in items.iter().enumerate() {{link(index,item)}}}
                p {class:"ui-field-help","Players need the item in their inventory. The lobby doesn’t give it out."}
            }
            Problem {form:form.clone(),path:"/opened_by"}
            Sources {id:id.clone(),family:"atoll.menu"}
            if writable {
                div {class:"ui-row",
                    if items.len()<16 {
                        Button {id:"kr-add-opener",label:"Add item",icon:Glyph::Plus,on_press:move |_|choosing.set(Some("atoll.item".into()))}
                    }
                    for (key,label) in [("npc","NPC"),("hologram","hologram")] {
                        Button {key:"{key}",id:"kr-add-{key}",label:"Add {label}",icon:Glyph::Plus,variant:ButtonVariant::Quiet,
                            disabled:dirty || id.is_empty() || opening(),on_press:move |_|choosing.set(Some(format!("atoll.{key}")))}
                    }
                }
                if let Some(family)=choosing() {
                    picker::Choosing {form:form.clone(),id:"kr-opener",family,selected:"",
                        on_close:move |_|choosing.set(None),on_choose:pick}
                }
                if !notice().is_empty() {p {role:"status","{notice}"}}
            }
        }
    }
}
