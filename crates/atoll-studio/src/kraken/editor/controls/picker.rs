//! Choose another entry by its picture and name. Nobody types an ID. "New"
//! makes a plain one with the next save, in the same set of changes.

use atoll_ui::{
    Button, ButtonVariant, Glyph, Icon, Modal, ModalKind, SearchField, TextField, format_number,
};
use dioxus::prelude::*;
use serde_json::Value;

use super::{Changes, Face, Faces, at, problem};
use crate::kraken::{
    Cms, Picture,
    editor::{fields::Form, kinds, settle},
    kind_name,
};

/// How many rows one window shows. The search finds the others.
const SHOWN: usize = 48;

/// Name of the entry behind an ID, also of one that the next save makes.
pub(in crate::kraken::editor) fn name_of(form: &Form, family: &str, id: &str) -> Option<String> {
    if let Some((kind, name)) = settle::wished_entry(id) {
        return (kind == family).then(|| settle::label(kind, name).to_owned());
    }
    if family == super::SETTINGS && settle::wished_server(&Value::String(id.to_owned())).is_some() {
        return Some("Made with the next save".to_owned());
    }
    let choice = form.def.targets.get(family)?.iter().find(|c| c.id == id)?;
    if let Some(faces) = try_consume_context::<Faces>() {
        if let Some(face) = faces.0.read().get(id) {
            return Some(face.title.clone());
        }
        if family == "atoll.item" && faces.pending(id) {
            return Some("\u{a0}".into());
        }
    }
    Some(choice.label.clone())
}

/// A mob or a sound placement can be made before there are any models or
/// sounds in Content. Keep both changes in the editor's draft.
#[component]
pub(in crate::kraken) fn FromFile(
    id: String,
    family: String,
    on_choose: EventHandler<String>,
) -> Element {
    let (field, label, title) = match family.as_str() {
        "atoll.rig" => ("/rig", "Blockbench project", "Upload a model"),
        "atoll.sound" => ("/sound", "OGG recording", "Add a sound from a file"),
        _ => return rsx! {},
    };
    rsx! {
        details { class:"ui-disclosure",
            summary { "{title}" }
            crate::library::AssetField { id, label, field, value:Value::Null, inline_upload:true,
                on_select:move |file:Value| if let Some(wish)=settle::from_file(&family,&file) {
                    on_choose.call(wish);
                } }
        }
    }
}

pub(in crate::kraken) fn file_label(value: &Value) -> Option<String> {
    let (family, name) = settle::wished_entry(value.as_str()?)?;
    Some(settle::label(family, name).to_owned())
}

/// Read names and pictures of these entries for the page.
pub(in crate::kraken::editor) fn use_names(form: &Form, ids: Vec<String>) {
    let cms = try_use_context::<Cms>();
    let faces = use_context::<Faces>();
    let changes = use_context::<Changes>().0;
    let def = form.def.clone();
    let ids = ids
        .into_iter()
        .filter(|id| id.starts_with("cnt_"))
        .collect::<Vec<_>>();
    use_effect(use_reactive((&ids,), move |(ids,)| {
        let Some(cms) = cms else { return };
        let def = def.clone();
        spawn(async move {
            let draft = changes.peek().clone();
            faces.load(cms, &def, &draft, ids).await;
        });
    }));
}

#[component]
fn Look(family: String, face: Option<Face>) -> Element {
    let fallback = rsx! { Icon { glyph:kinds::glyph(&family), size:20 } };
    rsx! {
        span { class:"ce-look", aria_hidden:"true",
            if family == "atoll.map"
                && let Some(map) = &face
                && let (Some(world), Some(revision)) = (map.payload["world"].as_str(), map.payload["manifest"].as_str())
            {
                crate::map_picture::MapPicture { map:world.to_owned(), revision:revision.to_owned(), fallback:fallback.clone() }
            } else if let Some(Face { picture:Some(picture), schema, .. }) = face {
                Picture { schema, payload:picture }
            } else {
                {fallback}
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn map_choices_mount_the_picture_of_the_projected_world() {
    let face = Face {
        schema: "atoll.map".into(),
        payload: serde_json::json!({"world":"harbor","manifest":"frozen"}),
        ..Face::default()
    };
    let html = dioxus::ssr::render_element(rsx! { Look { family:"atoll.map",face } });
    assert!(html.contains("map-thumb-harbor-"), "{html}");
}

/// `path` leads to the ID of an entry of `family`.
#[component]
pub(in crate::kraken::editor) fn EntryPicker(
    form: Form,
    path: String,
    family: String,
    label: String,
    hint: Option<String>,
    // Use one undo step when changing the reference invalidates a second
    // field, such as a local name in the selected font.
    on_select: Option<EventHandler<String>>,
) -> Element {
    let mut body = form.body;
    let mut open = use_signal(|| false);
    let value = super::super::text(&at(&form, &path));
    // Never start a lookup for an ID outside the visible family, or show
    // a picture that a different picker cached for it.
    let visible = name_of(&form, &family, &value).is_some();
    use_names(&form, visible.then(|| value.clone()).into_iter().collect());
    let faces = use_context::<Faces>();
    // The lookup marks what it waits for, so read the name after it.
    let known = name_of(&form, &family, &value);
    let face = known
        .as_ref()
        .and_then(|_| faces.0.read().get(&value).cloned());
    let title = match known {
        Some(_) if faces.pending(&value) => "\u{a0}".into(),
        Some(name) => name,
        None if value.is_empty() => format!("Choose {}", article(&family)),
        None => "Gone. Choose another one".into(),
    };
    let id = form.id(&path);
    let error = problem(&form, &path);
    rsx! {
        div { class:"ui-field",
            span { id:"{id}-label", class:"ui-field-label", "{label}" }
            button { id:"{id}", class:"ce-choice", r#type:"button", aria_labelledby:"{id}-label {id}", aria_haspopup:"dialog",
                onclick:move |_| open.set(true),
                Look { family:family.clone(), face }
                span { "{title}" }
                Icon { glyph:Glyph::ChevronDown }
            }
            if let Some(words) = &error { span { class:"ui-field-error", "{words}" } }
            else if let Some(hint) = &hint { span { class:"ui-field-help", "{hint}" } }
        }
        if open() && form.writable {
            Choosing { form:form.clone(), id:id.clone(), family:family.clone(), selected:value,
                on_close:move |_| open.set(false),
                on_choose:move |next:String| {
                    open.set(false);
                    if let Some(select) = on_select {
                        select.call(next);
                    } else {
                        body.write().set(&path,Value::String(next));
                    }
                } }
        }
    }
}

/// "a menu", "an item", "a sound".
pub(in crate::kraken) fn article(family: &str) -> String {
    let name = kind_name(family);
    let an = name
        .chars()
        .next()
        .is_some_and(|c| "aeiouAEIOU".contains(c))
        || name.starts_with("NPC");
    format!("{} {name}", if an { "an" } else { "a" })
}

/// The window with all entries of one kind.
#[component]
pub(in crate::kraken::editor) fn Choosing(
    form: Form,
    id: String,
    family: String,
    selected: String,
    on_close: EventHandler<()>,
    on_choose: EventHandler<String>,
) -> Element {
    let mut search = use_signal(String::new);
    let mut naming = use_signal(|| None::<String>);
    let faces = use_context::<Faces>();
    let rows = form.def.targets.get(&family).cloned().unwrap_or_default();
    use_names(&form, rows.iter().map(|row| row.id.clone()).collect());
    let wanted = search().trim().to_lowercase();
    // A later name may sort first. Keep a choice from moving under a press.
    let pending = rows.iter().any(|row| faces.pending(&row.id));
    let choices = if pending { &[][..] } else { rows.as_slice() };
    let mut found = choices
        .iter()
        .map(|row| {
            let face = faces.0.read().get(&row.id).cloned();
            let name = face
                .as_ref()
                .map_or_else(|| row.label.clone(), |face| face.title.clone());
            (row.id.clone(), name, row.label.clone(), face)
        })
        .filter(|(_, name, key, _)| {
            wanted.is_empty()
                || name.to_lowercase().contains(&wanted)
                || key.to_lowercase().contains(&wanted)
        })
        .collect::<Vec<_>>();
    found.sort_by_cached_key(|row| row.1.to_lowercase());
    let more = found.len().saturating_sub(SHOWN);
    found.truncate(SHOWN);
    let can_make = kinds::start(&family, "x").is_some();
    let kind = kind_name(&family);
    let make = {
        let family = family.clone();
        use_callback(move |()| {
            let name = naming.peek().clone().unwrap_or_default();
            let name = name.trim();
            if !name.is_empty() && name.len() <= 96 {
                on_choose.call(settle::new_entry(&family, name));
            }
        })
    };
    rsx! {
        Modal { id:"{id}-choose", title:"Choose {article(&family)}", kind:ModalKind::Form, on_dismiss:on_close,
            div { class:"k-stack",
                if rows.len() > 6 {
                    SearchField { id:"{id}-find", label:"Find by name", value:search(), on_edit:move |term|search.set(term) }
                }
                if rows.is_empty() {
                    p { "There is no {kind} yet." }
                } else if pending {
                    p { class:"ui-loading", role:"status", "Looking for names…" }
                } else if found.is_empty() {
                    p { role:"status", "Nothing has this name." }
                }
                div { class:"ce-choices",
                    for (index,(entry,name,_,face)) in found.into_iter().enumerate() {
                        button { key:"{entry}", id:"{id}-pick-{index}", class:"ce-choice", r#type:"button", aria_pressed:(entry==selected).to_string(),
                            onclick:{ let entry=entry.clone(); move |_| on_choose.call(entry.clone()) },
                            Look { family:family.clone(), face }
                            span { "{name}" }
                        }
                    }
                }
                if more > 0 { p { class:"ui-field-help", "{format_number(more)} more. Search for a name to find them." } }
                if can_make {
                    if let Some(name) = naming() {
                        TextField { id:"{id}-new-name", label:"Name of the new {kind}", value:name.clone(), autofocus:true, on_edit:move |next|naming.set(Some(next)) }
                        div { class:"ui-row",
                            Button { id:"{id}-make", label:"Use this new {kind}", disabled:name.trim().is_empty(), on_press:move |_|make.call(()) }
                        }
                    } else {
                        Button { id:"{id}-new", label:"New {kind}…", icon:Glyph::Plus, variant:ButtonVariant::Quiet, on_press:move |_|naming.set(Some(String::new())) }
                    }
                } else if matches!(family.as_str(),"atoll.rig" | "atoll.sound") {
                    FromFile { id:"{id}-file", family:family.clone(), on_choose }
                } else {
                    p { class:"ui-field-help", "Make a new one in Content, then choose it here." }
                }
            }
        }
    }
}
