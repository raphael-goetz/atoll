//! A font is a map. Its names are stable references in menus and HUDs.
//! The pack compiler owns characters, including the reservations for
//! deleted glyphs. Never guess a code point from the current sort order.

use atoll_content::{Font, RegisteredFont, Severity};
use atoll_ui::{Button, ButtonVariant, ControlSize};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{Kind, Page};
use crate::{
    kraken::{
        Cms, Picture,
        editor::{
            Fields, child,
            controls::{Amount, MoreOptions, Problem, at, problem},
            fields::{Definition, Errors, Form},
            slug,
        },
    },
    library::AssetField,
};

pub(super) const KIND: Kind = Kind {
    schema: "atoll.font",
    page: |page| rsx! {FontEditor {page}},
    check,
    name,
    shown: &["/glyphs/*/kind", "/glyphs/*/source", "/glyphs/*/advance"],
    more: &["/glyphs/*/height", "/glyphs/*/ascent"],
    // Bitmap advance is a legacy hint. The compiler measures the PNG.
    technical: &["/glyphs/*/advance"],
};

fn name(_: &Value, path: &str) -> Option<String> {
    let key = path.strip_prefix("/glyphs/")?.split('/').next()?;
    Some(format!(
        "Sign {}",
        key.replace("~1", "/").replace("~0", "~")
    ))
}

fn check(_: &Definition, document: &Value) -> Errors {
    let Ok(font) = serde_json::from_value::<Font>(document.clone()) else {
        return Errors::new();
    };
    font.analyze()
        .1
        .into_iter()
        .filter(|d| d.severity == Severity::Error)
        .map(|d| {
            let message = if d.path.ends_with("/ascent") {
                "Pixels above the line cannot exceed the picture height.".to_owned()
            } else {
                d.message
            };
            (d.path, message)
        })
        .collect()
}

fn free_name(glyphs: &Value, source: &Value) -> String {
    let base = source["path"]
        .as_str()
        .and_then(|path| path.rsplit(['/', ':']).next())
        .and_then(|file| slug(file.strip_suffix(".png").unwrap_or(file), 48))
        .unwrap_or_else(|| if source.is_null() { "space" } else { "picture" }.to_owned());
    let mut name = base.clone();
    let mut index = 2;
    while glyphs.get(&name).is_some() {
        name = format!("{base}_{index}");
        index += 1;
    }
    name
}

fn insert(form: &Form, mut picked: Signal<String>, source: Value) {
    let mut body = form.body;
    let mut glyphs = at(form, "/glyphs");
    let key = free_name(&glyphs, &source);
    let value = if source.is_null() {
        json!({"kind":"space","advance":4})
    } else {
        json!({"kind":"bitmap","source":source,"height":8,"ascent":7})
    };
    glyphs[&key] = value;
    body.write().set("/glyphs", glyphs);
    picked.set(key);
}

/// Only the active release of this environment is relevant. Its assignments
/// remain meaningful for an edited image with the same stable sign name.
async fn published(cms: Cms, id: &str) -> Option<RegisteredFont> {
    if id.is_empty() {
        return None;
    }
    let history = cms
        .read(
            "release.history",
            json!({"environment":cms.environment(),"limit":1}),
        )
        .await
        .ok()?;
    let release = history["items"][0]["release_id"].as_str()?;
    crate::instances::read::<RegisteredFont>(
        &(cms.session.client)(),
        "font.get",
        &json!({"release":release,"id":id}),
    )
    .await
    .ok()
}

fn character(font: Option<&RegisteredFont>, name: &str) -> Option<String> {
    let sign = font?.glyphs.get(name)?.character;
    Some(format!("U+{:04X}", u32::from(sign)))
}

const BATCH: usize = 24;

#[component]
fn Sheet(
    form: Form,
    id: String,
    mut picked: Signal<String>,
    active: String,
    writable: bool,
) -> Element {
    let cms = use_context::<Cms>();
    let can_read =
        crate::content::use_allowed(cms.session.catalog, &["kraken.release.history", "font.get"]);
    let published_font = use_resource(use_reactive((&id,), move |(id,)| async move {
        if can_read() {
            published(cms, &id).await
        } else {
            None
        }
    }));
    let latest = published_font.read();
    let font = latest.as_ref().and_then(Option::as_ref);
    let glyphs = at(&form, "/glyphs");
    let Some(map) = glyphs.as_object() else {
        return rsx! {};
    };
    let names = map.keys().collect::<Vec<_>>();
    let index = names
        .iter()
        .position(|key| key.as_str() == active)
        .unwrap_or_default();
    let start = index / BATCH * BATCH;
    let end = (start + BATCH).min(names.len());
    let before = start.checked_sub(1).map(|i| names[i].to_string());
    let after = names.get(end).map(|key| key.to_string());
    rsx! {
        aside {class:"ce-preview-column k-stack",aria_label:"Font signs",
            div {class:"ce-signs",
                for key in &names[start..end] {
                    {
                        let key=key.to_string();
                        let glyph=&glyphs[&key];
                        let point=character(font,&key);
                        let advance=glyph["advance"].as_i64().unwrap_or_default();
                        let path=child("/glyphs",&key);
                        rsx!{
                            button {key:"{key}",id:format!("{}-pick",form.id(&path)),r#type:"button",class:"ce-sign",
                                aria_pressed:(key==active).to_string(),
                                onclick:{let key=key.clone();move |_|picked.set(key.clone())},
                                if glyph["kind"]=="bitmap" {
                                    Picture {schema:"atoll.font",payload:json!({"glyphs":{"sign":glyph}})}
                                }else{
                                    span {class:"ce-sign-space","{advance} px"}
                                }
                                strong {"{key}"}
                                if let Some(point)=point {small {"{point}"}}
                            }
                        }
                    }
                }
            }
            if names.len()>BATCH{
                div {class:"ui-row",
                    if let Some(prev)=before{
                        Button {label:"Previous signs",size:ControlSize::Small,on_press:move |_|picked.set(prev.clone())}
                    }
                    span {"{start+1}–{end} of {names.len()}"}
                    if let Some(next)=after {
                        Button {label:"Next signs",size:ControlSize::Small,on_press:move |_|picked.set(next.clone())}
                    }
                }
            }
            p {class:"ui-field-help","Use the sign name in a display. The pack assigns a free character automatically. Codes shown here are from the current published pack."}
            if font.is_none(){
                p {class:"ui-field-help","No published character codes available."}
            }
            if writable {
                AssetField {key:"{names.len()}",id:"kr-add-picture",label:"Add a picture",field:"/glyphs/new/source",value:Value::Null,
                    on_select:move |source|insert(&form,picked,source)}
            }
        }
    }
}

#[component]
fn Sign(form: Form, active: String, mut picked: Signal<String>, removable: bool) -> Element {
    let mut body = form.body;
    let path = child("/glyphs", &active);
    let glyph = at(&form, &path);
    let source = format!("{path}/source");
    let height = format!("{path}/height");
    let ascent = format!("{path}/ascent");
    rsx! {
        h3 {"{active}"}
        if glyph["kind"]=="bitmap"{
            AssetField {id:form.id(&source),label:"Picture",field:source.clone(),value:glyph["source"].clone(),
                error:problem(&form,&source),
                on_select:move |file:Value|body.write().set(&source,file)}
            MoreOptions {form:form.clone(),paths:vec![height.clone(),ascent.clone()],
                Amount {form:form.clone(),path:height,label:"Picture height",unit:"px"}
                Amount {form:form.clone(),path:ascent,label:"Pixels above the line",unit:"px",hint:"Use a negative value to lower the picture."}
            }
        }else{
            Amount {form:form.clone(),path:format!("{path}/advance"),label:"Space",unit:"px",hint:"A negative space moves the next sign to the left."}
        }
        if removable{
            p {class:"ui-field-help","Change displays and menus that use this sign before removing it."}
            Button {id:"kr-remove-sign",label:"Remove sign",variant:ButtonVariant::Quiet,
                on_press:move |_|{
                    body.write().remove("/glyphs",&active);
                    picked.set(String::new());
                }}
        }
    }
}

#[component]
fn FontEditor(page: Page) -> Element {
    let form = page.form;
    let picked = use_signal(String::new);
    let glyphs = at(&form, "/glyphs");
    let active = glyphs
        .as_object()
        .and_then(|map| map.get_key_value(&picked()).or_else(|| map.iter().next()))
        .map(|(key, _)| key.clone());
    let removable = glyphs.as_object().is_some_and(|map| map.len() > 1);
    rsx! {
        Sheet {form:form.clone(),id:page.saved.id,picked,active:active.clone().unwrap_or_default(),writable:page.writable}
        Fields {writable:page.writable,
            if let Some(active)=active{
                Sign {key:"{active}",form:form.clone(),active:active.clone(),picked,removable}
            }
            Problem {form:form.clone(),path:"/glyphs"}
            Button {id:"kr-add-space",label:"Add a space",variant:ButtonVariant::Quiet,
                on_press:move |_|insert(&form,picked,Value::Null)}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn characters_come_only_from_the_matching_published_sign() {
        let font: RegisteredFont = serde_json::from_value(json!({
            "id":atoll_types::ContentId::generate(), "key":"dock:signs",
            "glyphs":{"gap":{"character":"\u{e017}","advance":-4,"glyph":{"kind":"space","advance":-4}}}
        })).unwrap();
        assert_eq!(character(Some(&font), "gap").as_deref(), Some("U+E017"));
        assert_eq!(character(Some(&font), "new"), None);
        assert_eq!(character(None, "gap"), None);
    }

    #[test]
    fn adding_another_picture_never_replaces_a_sign() {
        let glyphs = json!({"shell":{},"shell_2":{},"space":{}});
        assert_eq!(
            free_name(&glyphs, &json!({"path":"ui:art/shell.png"})),
            "shell_3"
        );
        assert_eq!(free_name(&glyphs, &Value::Null), "space_2");
    }
}
