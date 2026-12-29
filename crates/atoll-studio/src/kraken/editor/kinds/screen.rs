//! An editable line in the picture and the host's saved language comparison.

use std::collections::BTreeMap;

use atoll_content::rich_text::{Kind, Template, Value as Sample, Values};
use atoll_ui::{Button, ButtonVariant, ControlSize};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::Page;
use crate::kraken::editor::{
    Preview, child,
    controls::{Languages, MoreOptions, TextBox, problem},
    fields::{Definition, Errors, Form},
};

pub(super) fn bindings(def: &Definition) -> BTreeMap<String, Kind> {
    serde_json::from_value(def.schema["json_schema"]["x-atoll-bindings"].clone())
        .unwrap_or_default()
}

/// Like the host, reject a line that cannot fit even with the shortest
/// substitutions. Blank lines are allowed, for example between two scores.
pub(super) fn check_text(
    def: &Definition,
    document: &Value,
    path: &str,
    (lines, units, pixels): (usize, usize, usize),
    errors: &mut Errors,
) {
    let Some(text) = document.pointer(path) else {
        return;
    };
    let types = bindings(def);
    let minimum: Values = types
        .iter()
        .map(|(name, kind)| {
            let sample = match kind {
                Kind::Int => Sample::Int(0),
                Kind::Text => Sample::Text(String::new()),
                Kind::Bool => Sample::Bool(true),
            };
            (name.clone(), sample)
        })
        .collect();
    let mut check = |at: String, source: &Value| {
        let Ok(template) = Template::parse(source.as_str().unwrap_or_default()) else {
            // The shared form reports unfinished markup.
            return;
        };
        let Ok(line) = template.render(&minimum) else {
            errors.insert(
                at,
                "Use Insert to choose a value the game can show here.".into(),
            );
            return;
        };
        if line.plain.split('\n').count() > lines {
            errors.insert(
                at,
                if lines == 1 {
                    "Keep this on one line.".into()
                } else {
                    format!("Use at most {lines} lines.")
                },
            );
        } else if line.pixels > pixels
            || line
                .plain
                .split('\n')
                .any(|s| s.encode_utf16().count() > units)
        {
            errors.insert(at, "This line is too wide for the game. Shorten it.".into());
        }
    };
    check(format!("{path}/packaged"), &text["packaged"]);
    for (code, source) in text["translations"].as_object().into_iter().flatten() {
        check(child(&format!("{path}/translations"), code), source);
    }
}

/// Keep the rendered line in view above its open text box. Tabbing to
/// another line or pressing Escape never commits or discards edits.
#[component]
pub(super) fn Line(
    form: Form,
    path: String,
    label: String,
    mut selected: Signal<String>,
    writable: bool,
    #[props(default = 1)] rows: u16,
    children: Element,
) -> Element {
    let active = selected() == path;
    let id = form.id(&path);
    let button = format!("{id}-pick");
    let close = {
        let button = button.clone();
        move || {
            selected.set(String::new());
            crate::maps::focus(&button);
        }
    };
    let mut escape = close.clone();
    let mut done = close;
    let focus = id.clone();
    use_effect(use_reactive((&active,), move |(active,)| {
        if active {
            crate::maps::focus(&focus);
        }
    }));
    rsx! {
        div { class:"ce-screen-line", "data-invalid":problem(&form,&path).is_some().to_string(),
            button { id:button, class:"ce-screen-pick", r#type:"button",
                aria_expanded:active.to_string(), title:"Edit {label}", disabled:!writable,
                onclick:{
                    let path=path.clone();
                    move |_| if active { crate::maps::focus(&id); } else { selected.set(path.clone()); }
                },
                span { class:"ui-sr-only", "{label} " }
                {children}
            }
            if active && writable {
                div { class:"ce-screen-write",
                    onkeydown:move |event| if event.key() == Key::Escape {
                        event.stop_propagation();
                        escape();
                    },
                    TextBox { form:form.clone(), path:path.clone(), label:label.clone(), rows }
                    Button { label:"Done", size:ControlSize::Small, variant:ButtonVariant::Quiet, on_press:move |_| done() }
                }
            }
        }
    }
}

#[component]
pub(super) fn Options(form: Form) -> Element {
    rsx! {
        MoreOptions { form:form.clone(), paths:vec!["/locales".to_owned()],
            Languages { form }
        }
    }
}

/// Ask the host for sample values and conditional visibility only on demand.
/// Keep the comparison tied to a single saved version across autosaves.
#[component]
pub(super) fn Saved(page: Page) -> Element {
    let mut open = use_signal(|| false);
    let Page {
        saved,
        version,
        dirty,
        form,
        ..
    } = page;
    if !saved.staged {
        return rsx! {};
    }
    rsx! {
        details { class:"ui-disclosure", open:open(),
            summary { id:"kr-screen-compare", onclick:move |event| {event.prevent_default();open.toggle();},
                "Language preview" }
            if open() {
                div { key:"{saved.draft}/{saved.id}/{saved.expected}", class:"kr-stack",
                    if dirty { p { "Last saved version" } }
                    Preview { draft:saved.draft.clone(), id:saved.id.clone(),
                        entry:json!({"id":saved.id,"key":saved.key,"schema":form.def.id(),"schema_version":version,"payload":saved.base}) }
                }
            }
        }
    }
}
