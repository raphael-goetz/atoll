//! Draw only fields named by the page. A preview walks the same fields, so
//! unlisted properties survive an edit without appearing in the preview.
use std::collections::BTreeSet;

use atoll_part::page::{Field, PLAYER};
use atoll_ui::{
    Button, ButtonVariant, Checkbox, Choice, Select, TextField, TextKind,
    page::{ConnectedStep, StepList},
};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{
    data::text,
    forms::{Drafts, Edit, Form, Options},
    player::{Names, PlayerField},
};

pub(super) struct Controls<'a> {
    pub id: &'a str,
    pub form: &'a Form,
    pub drafts: Signal<Drafts>,
    pub options: &'a Options,
    pub disabled: bool,
    pub preview: bool,
}

impl Controls<'_> {
    pub(super) fn render(&self, label: &str) -> Element {
        rsx! {
            section { class:"ui-stack", h2 { "{label}" }
                if let Some(message) = &self.form.problem { p { role:"alert", "{message}" } }
                {self.fields("", "", None)}
            }
        }
    }

    fn edit(&self) -> Edit {
        Edit {
            id: self.id.to_owned(),
            drafts: self.drafts,
            base: self.form.draft.base.clone(),
        }
    }

    // Expand a wildcard only inside its concrete parent. Keep the schema
    // pointer independent of the array position, including for nested lists.
    fn fields(&self, pattern: &str, parent: &str, stable: Option<&str>) -> Element {
        let mut groups = BTreeSet::new();
        let mut elements = vec![];
        for field in &self.form.fields {
            let Some(rest) = field
                .path
                .strip_prefix(pattern)
                .and_then(|s| s.strip_prefix('/'))
            else {
                continue;
            };
            if Some(rest) == stable {
                continue;
            }
            let relative = rest.split_once("/*").map_or(rest, |(group, _)| group);
            if !groups.insert(relative) {
                continue;
            }
            let path = format!("{parent}/{relative}");
            let key = format!("{pattern}/{relative}");
            let element = if rest != relative || field.reorder_by.is_some() {
                let list = self.form.fields.iter().find(|f| f.path == key);
                self.list(&key, &path, list)
            } else {
                self.input(field, path)
            };
            elements.push((key, element));
        }
        rsx! { for (key,element) in elements { div { key:"{key}", {element} } } }
    }

    fn list(&self, pattern: &str, path: &str, field: Option<&Field>) -> Element {
        let label = field.map_or("Items", |f| f.label.as_str());
        let stable = field.and_then(|f| f.reorder_by.as_deref());
        let schema = self.form.definition.field(pattern).unwrap_or(&Value::Null);
        let rows = self
            .form
            .draft
            .value
            .pointer(path)
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        let mut seen = BTreeSet::new();
        if let Some(key) = stable
            && !rows.iter().all(|row| {
                row[key]
                    .as_str()
                    .is_some_and(|s| !s.is_empty() && seen.insert(s))
            })
        {
            return rsx! { p { role:"alert", "Each item in {label} needs a different {key}." } };
        }
        let max = schema["maxItems"].as_u64().unwrap_or(u64::MAX);
        let min = schema["minItems"].as_u64().unwrap_or_default();
        let child = format!("{pattern}/*");
        let disabled = self.disabled;
        let item_label = self
            .form
            .fields
            .iter()
            .find(|f| f.path.starts_with(&format!("{child}/")) && f.picker.is_none());
        let mut edit = self.edit();
        let target = path.to_owned();
        let add = stable.map(str::to_owned);
        rsx! {
            section { class:"ui-stack", h3 { "{label}" }
                if rows.is_empty() { p { class:"ui-caption", "No items yet." } }
                StepList { label:label.to_owned(),
                    for (i,row) in rows.iter().enumerate() {
                        {
                            let key = stable.and_then(|id|row[id].as_str()).map_or_else(||i.to_string(), str::to_owned);
                            let name = item_label.and_then(|f|row.pointer(f.path.strip_prefix(&child)?)).and_then(Value::as_str)
                                .map_or_else(||format!("Item {}",i+1),str::to_owned);
                            let content = self.fields(&child, &format!("{path}/{i}"), stable);
                            if self.preview {
                                rsx! { li { key:"{key}", {content} } }
                            } else {
                                rsx! { ConnectedStep { key:"{key}", number:i+1, sentence:name,
                                    {content}
                                    if stable.is_some() {
                                        div { class:"ui-row",
                                            {self.move_button(path,i,Move::Up,i == 0)}
                                            {self.move_button(path,i,Move::Down,i+1 == rows.len())}
                                            {self.move_button(path,i,Move::Remove,rows.len() as u64 <= min)}
                                        }
                                    }
                                } }
                            }
                        }
                    }
                }
                if !self.preview && let Some(key) = add {
                    Button { label:"Add item", variant:ButtonVariant::Secondary,
                        disabled:disabled || rows.len() as u64 >= max,
                        on_press:move |_| edit.modify_list(&target, |rows| {
                            if rows.len() as u64 >= max { return; }
                            let used = rows.iter().filter_map(|row|row[&key].as_str()).collect::<BTreeSet<_>>();
                            if let Some(id) = (1..=rows.len()+1).map(|i|format!("item_{i}")).find(|id|!used.contains(id.as_str())) {
                                rows.push(json!({(key.clone()):id}));
                            }
                        }) }
                }
            }
        }
    }

    fn move_button(&self, path: &str, index: usize, direction: Move, limit: bool) -> Element {
        let label = match direction {
            Move::Up => "Move up",
            Move::Down => "Move down",
            Move::Remove => "Remove",
        };
        let mut edit = self.edit();
        let target = path.to_owned();
        let disabled = self.disabled || limit;
        rsx! {
            Button { label, variant:ButtonVariant::Quiet, disabled,
                on_press:move |_| {
                    if disabled { return; }
                    edit.modify_list(&target, |rows| {
                        if index >= rows.len() { return; }
                        match direction {
                            Move::Up if index > 0 => rows.swap(index,index-1),
                            Move::Down if index+1 < rows.len() => rows.swap(index,index+1),
                            Move::Remove => { rows.remove(index); }
                            _ => (),
                        }
                    });
                }
            }
        }
    }

    fn input(&self, field: &Field, path: String) -> Element {
        let label = field.label.clone();
        let value = self.form.draft.value.pointer(&path).unwrap_or(&Value::Null);
        let Some(schema) = self.form.definition.field(&field.path) else {
            return rsx! { p { role:"alert", "The field {label} is unavailable." } };
        };
        let id = format!(
            "part-field-{}-{}",
            self.id,
            blake3::hash(path.as_bytes()).to_hex()
        );
        let disabled = self.disabled;
        let mut edit = self.edit();
        let current = if value.is_null() {
            String::new()
        } else {
            text(value)
        };
        if value.is_array() || value.is_object() {
            return rsx! { p { role:"alert", "Choose individual fields inside {label}." } };
        }
        if field.picker.as_deref() == Some(PLAYER)
            && matches!(self.options.get(PLAYER), Some(Ok(_)))
        {
            let value = value.as_str().map(str::to_owned);
            if self.preview {
                let name = value.and_then(|id| consume_context::<Names>().get(&id));
                return rsx! { if let Some(name) = name { p { strong { "{label} " } "{name}" } } };
            }
            return rsx! { PlayerField { id, label, value, disabled,
            on_choose:move |next:Option<String>| match next {
                Some(reference) => edit.set(&path,json!(reference)),
                None => edit.clear(&path),
            } } };
        }
        let choices = if let Some(family) = &field.picker {
            match self.options.get(family) {
                Some(Ok(items)) => Some(
                    items
                        .iter()
                        .map(|item| (Value::String(item.id.clone()), item.label.clone()))
                        .collect::<Vec<_>>(),
                ),
                Some(Err(_)) => {
                    return rsx! { p { role:"status", "Couldn’t load choices for {label}. Check your access and refresh." } };
                }
                None => return rsx! { p { role:"status", "Loading choices for {label}…" } },
            }
        } else {
            schema["enum"].as_array().map(|items| {
                items
                    .iter()
                    .map(|item| (item.clone(), text(item)))
                    .collect()
            })
        };
        if self.preview {
            if value.is_null() {
                return rsx! {};
            }
            let display = choices.as_ref().map_or_else(
                || current,
                |items| {
                    items
                        .iter()
                        .find(|(v, _)| v == value)
                        .map_or_else(|| "Unavailable".to_owned(), |(_, name)| name.clone())
                },
            );
            return rsx! { p { strong { "{label} " } "{display}" } };
        }
        if let Some(items) = choices {
            let selected = items.iter().position(|(v, _)| v == value);
            let mut options = vec![Choice {
                id: String::new(),
                disabled: true,
                label: if value.is_null() {
                    "Choose an option"
                } else {
                    "Current choice unavailable"
                }
                .into(),
            }];
            options.extend(
                items
                    .iter()
                    .enumerate()
                    .map(|(i, (_, name))| Choice::new(i.to_string(), name)),
            );
            return rsx! { Select { id, label, value:selected.map(|i|i.to_string()).unwrap_or_default(), options, disabled,
            on_select:move |next:String| {
                if let Some((value,_)) = next.parse::<usize>().ok().and_then(|i|items.get(i)) {
                    edit.set(&path,value.clone());
                }
            } } };
        }
        let kind = schema["type"]
            .as_str()
            .or_else(|| {
                let mut types = schema["type"]
                    .as_array()?
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|ty| *ty != "null");
                let kind = types.next()?;
                types.next().is_none().then_some(kind)
            })
            .unwrap_or_default();
        match kind {
            "boolean" => rsx! { Checkbox { id,label,checked:value == true,disabled,
            on_toggle:move |checked:bool|edit.set(&path,json!(checked)) } },
            "string" | "number" | "integer" => {
                let number = kind != "string";
                let integer = kind == "integer";
                let invalid = !value.is_null()
                    && number
                    && (!value.is_number() || integer && !(value.is_u64() || value.is_i64()));
                rsx! { TextField { id,label,value:current,disabled,
                kind:if number { TextKind::Number } else { TextKind::Text },
                error:invalid.then(||if integer { "Enter a whole number.".to_owned() } else { "Enter a number.".to_owned() }),
                on_edit:move |next:String| {
                    let value = if number {
                        next.parse::<serde_json::Number>().map(Value::Number).unwrap_or(Value::String(next))
                    } else { Value::String(next) };
                    edit.set(&path,value);
                } } }
            }
            _ => rsx! { p { role:"alert", "Choose individual fields inside {label}." } },
        }
    }
}

#[derive(Clone, Copy)]
enum Move {
    Up,
    Down,
    Remove,
}
