//! The whole board and each row can have their own audience.

use atoll_content::rich_text::Kind as Binding;
use atoll_ui::{Button, ButtonVariant, Choice, ControlSize, Glyph, Select, TextField, TextKind};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{Kind, Page, screen};
use crate::kraken::editor::{
    Fields,
    controls::{at, list::moved, problem, text as words},
    fields::{Definition, Errors, Form},
};

pub(super) const KIND: Kind = Kind {
    schema: "atoll.sidebar",
    page: |page| rsx! { Sidebar { page } },
    check,
    name,
    shown: &[
        "/title",
        "/visible_if",
        "/lines/*/text",
        "/lines/*/visible_if",
    ],
    more: &["/locales"],
    technical: &["/refresh_ticks"],
};

fn name(_: &Value, path: &str) -> Option<String> {
    let mut parts = path.split('/').skip(1);
    Some(match parts.next()? {
        "title" => "Title".into(),
        "lines" => {
            let number = parts.next()?.parse::<usize>().ok()? + 1;
            if parts.next() == Some("visible_if") {
                format!("When to show line {number}")
            } else {
                format!("Line {number}")
            }
        }
        "visible_if" => "When to show the sidebar".into(),
        _ => return None,
    })
}

fn check(def: &Definition, value: &Value) -> Errors {
    let mut errors = Errors::new();
    let types = screen::bindings(def);
    let condition = |path: &str, errors: &mut Errors| {
        let Some(rule) = value.pointer(path).filter(|v| !v.is_null()) else {
            return;
        };
        let equals = &rule["equals"];
        let issue = match rule["binding"].as_str().and_then(|b| types.get(b)) {
            Some(Binding::Bool) if !equals.is_boolean() => "Choose yes or no.",
            Some(Binding::Int) if !equals.is_i64() => "Enter a whole number.",
            Some(Binding::Text)
                if !equals
                    .as_str()
                    .is_some_and(|s| s.len() <= 64 && !s.chars().any(char::is_control)) =>
            {
                "Use a short name without line breaks."
            }
            None => "Choose when to show it.",
            _ => return,
        };
        errors.insert(path.to_owned(), issue.into());
    };
    screen::check_text(def, value, "/title", (1, 64, 192), &mut errors);
    condition("/visible_if", &mut errors);
    for index in 0..value["lines"].as_array().map_or(0, Vec::len) {
        screen::check_text(
            def,
            value,
            &format!("/lines/{index}/text"),
            (1, 64, 240),
            &mut errors,
        );
        condition(&format!("/lines/{index}/visible_if"), &mut errors);
    }
    errors
}

fn comparison(name: &str, kind: Binding) -> Value {
    let equals = match kind {
        Binding::Bool => json!(true),
        Binding::Int => json!(0),
        Binding::Text if name == "rank" => json!("member"),
        Binding::Text => json!(""),
    };
    json!({"binding":name,"equals":equals})
}

#[component]
fn Audience(form: Form, path: String, label: String) -> Element {
    let mut body = form.body;
    let condition = at(&form, &path);
    let binding = condition["binding"].as_str().unwrap_or_default();
    let types = screen::bindings(&form.def);
    let kind = types.get(binding).copied();
    let id = form.id(&path);
    let equals = &condition["equals"];
    let at = format!("{path}/equals");
    let options = std::iter::once(Choice::new("", "Always"))
        .chain(
            types
                .keys()
                .map(|name| Choice::new(name, words::insert_name(name))),
        )
        .collect::<Vec<_>>();
    rsx! {
        div { class:"kr-stack",
            Select { id:id.clone(), label, value:binding.to_owned(), options,
                error:problem(&form,&path),
                on_select:move |next:String| {
                    let rule = types.get(&next).map_or(Value::Null,|kind|comparison(&next,*kind));
                    body.write().set(&path,rule);
                } }
            if kind == Some(Binding::Bool) {
                Select { id:"{id}-equals", label:"Show it when this is", value:equals.to_string(),
                    options:vec![Choice::new("true","Yes"),Choice::new("false","No")],
                    on_select:move |next:String| body.write().set(&at,json!(next=="true")) }
            } else if let Some(kind) = kind {
                TextField { id:"{id}-equals", label:"Is exactly", value:crate::kraken::editor::display(equals),
                    kind:if kind == Binding::Int { TextKind::Number } else { TextKind::Text },
                    on_edit:move |next:String| {
                        let value = if kind == Binding::Int {
                            next.parse::<i64>().map_or_else(|_|Value::String(next),|n|json!(n))
                        } else { Value::String(next) };
                        body.write().set(&at,value);
                    } }
            }
        }
    }
}

fn line(index: usize) -> String {
    format!("/lines/{index}/text")
}

#[component]
fn Sidebar(page: Page) -> Element {
    let form = page.form.clone();
    let mut body = form.body;
    let writable = page.writable;
    let mut selected = use_signal(String::new);
    let mut lifted = use_signal(|| None::<usize>);
    let rows = at(&form, "/lines").as_array().cloned().unwrap_or_default();
    let count = rows.len();
    let current = (0..count).find(|&index| selected() == line(index));
    let shift = use_callback(move |(from, to): (usize, usize)| {
        if !writable || from == to {
            return;
        }
        let next = {
            let body = body.peek();
            let Some(rows) = body.payload["lines"].as_array() else {
                return;
            };
            if from >= rows.len() || to >= rows.len() {
                return;
            }
            moved(rows, from, to)
        };
        body.write().set("/lines", Value::Array(next));
        selected.set(line(to));
    });
    let remove = use_callback(move |index: usize| {
        let mut rows = rows.clone();
        if writable && rows.len() > 1 && index < rows.len() {
            rows.remove(index);
            body.write().set("/lines", Value::Array(rows));
            selected.set(String::new());
            crate::maps::focus("kr-add-line");
        }
    });
    let texts = (0..count)
        .map(|i| (i, words::shown(&form, &line(i))))
        .collect::<Vec<_>>();
    let title = words::shown(&form, "/title");
    rsx! {
        aside { class:"ce-preview-column k-stack", aria_label:"Sidebar with example values",
            words::LanguageTabs { form:form.clone() }
            div { class:"ce-sky ce-screen", "data-theme":"dark",
                div { class:"ce-scoreboard",
                    screen::Line { form:form.clone(), path:"/title", label:"Title", selected, writable, {words::drawn(&title)} }
                    for (index,source) in texts {
                        div { key:"{index}", draggable:(writable && count > 1 && selected()!=line(index)).to_string(),
                            ondragstart:move |_| lifted.set(Some(index)), ondragend:move |_|lifted.set(None),
                            ondragover:move |event| if lifted().is_some() { event.prevent_default(); },
                            ondrop:move |event| {
                                let from=lifted.write().take();
                                if let Some(from)=from { event.prevent_default(); shift.call((from,index)); }
                            },
                            screen::Line { form:form.clone(), path:line(index), label:format!("Line {}",index+1), selected, writable,
                                {words::drawn(&source)}
                            }
                        }
                    }
                }
            }
            if writable {
                p { class:"ui-field-help", "Choose the title or a line to edit it. Drag a line to move it." }
            }
            screen::Saved { page:page.clone() }
        }
        Fields { writable,
            div { class:"ce-screen-tools",
                Button { id:"kr-add-line", label:"Add a line", icon:Glyph::Plus, disabled:count>=15,
                    on_press:move |_| {
                        let document=body.peek().payload.clone();
                        let mut rows=document["lines"].as_array().cloned().unwrap_or_default();
                        if rows.len()<15 {
                            let path=line(rows.len());
                            rows.push(json!({"text":words::fresh(&document,"New line")}));
                            body.write().set("/lines",Value::Array(rows));
                            selected.set(path);
                        }
                    } }
                if let Some(index)=current && count>1 {
                    Button { id:"kr-line-up", label:"Move line up", icon:Glyph::ArrowUp, icon_only:true,
                        disabled:index==0, on_press:move |_|shift.call((index,index.saturating_sub(1))) }
                    Button { id:"kr-line-down", label:"Move line down", icon:Glyph::ArrowDown, icon_only:true,
                        disabled:index+1>=count, on_press:move |_|shift.call((index,index+1)) }
                    Button { id:"kr-line-remove", label:"Remove line", size:ControlSize::Small, variant:ButtonVariant::Quiet,
                        on_press:move |_|remove.call(index) }
                }
            }
            if let Some(index)=current {
                Audience { key:"{index}", form:form.clone(), path:format!("/lines/{index}/visible_if"),
                    label:format!("Only show line {} when",index+1) }
            }
            Audience { form:form.clone(), path:"/visible_if", label:"Only show the sidebar when" }
            screen::Options { form }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserve_blank_rows_but_reject_wrong_conditions_and_wide_titles() {
        let mut value = super::super::start("atoll.sidebar", &"W".repeat(90)).unwrap();
        value["lines"][0]["text"] = super::super::text("");
        let def = Definition {
            schema: json!({"json_schema":{"x-atoll-bindings":{"online":"int"}}}),
            ..Definition::default()
        };
        assert!(check(&def, &value).is_empty());
        value["lines"][0]["visible_if"] = json!({"binding":"online","equals":"1"});
        value["title"]["packaged"] = json!("W".repeat(80));
        let errors = check(&def, &value);
        assert!(errors.contains_key("/title/packaged"));
        assert!(errors.contains_key("/lines/0/visible_if"));
    }
}
