//! How much of something, with its unit. A word is better than a number where
//! people think in words: "from far away" and not "96".

use atoll_ui::{Choice, Select, Switch, TextField, TextKind};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{at, problem};
use crate::kraken::editor::fields::Form;

/// A word and the number that it stands for.
pub(in crate::kraken::editor) type Step = (&'static str, f64);

pub(in crate::kraken::editor) fn number(value: f64, whole: bool) -> Value {
    if whole {
        json!(value as i64)
    } else {
        json!(value)
    }
}

/// Whether two numbers mean the same, however they are written.
fn same(a: &Value, b: f64) -> bool {
    a.as_f64().is_some_and(|a| (a - b).abs() < 1e-6)
}

/// `path` leads to a number, or to nothing while `usual` holds.
#[component]
pub(in crate::kraken::editor) fn Amount(
    form: Form,
    path: String,
    label: String,
    unit: Option<String>,
    /// The number that counts while nobody chose one.
    usual: Option<f64>,
    /// Words to choose from. The own number stands behind "Other".
    #[props(default)]
    steps: Vec<Step>,
    #[props(default = true)] whole: bool,
    hint: Option<String>,
) -> Element {
    let mut body = form.body;
    let mut own = use_signal(|| false);
    let stored = at(&form, &path);
    let value = if stored.is_null() {
        usual.map_or(Value::Null, |usual| number(usual, whole))
    } else {
        stored
    };
    let step = steps.iter().position(|(_, step)| same(&value, *step));
    let other = steps.is_empty() || own() || step.is_none();
    let id = form.id(&path);
    let error = problem(&form, &path);
    rsx! {
        div { class:"kr-stack",
            if !steps.is_empty() {
                Select { id:"{id}-kind", label:label.clone(), hint:hint.clone().filter(|_|!other),
                    value:if other { "other".to_owned() } else { step.unwrap_or_default().to_string() },
                    options:steps.iter().enumerate().map(|(i,(name,_))|Choice::new(i.to_string(),*name))
                        .chain([Choice::new("other","Other…")]).collect::<Vec<_>>(),
                    on_select:{
                        let (path,steps) = (path.clone(),steps.clone());
                        move |choice:String| {
                            own.set(choice=="other");
                            if let Some((_,value)) = choice.parse::<usize>().ok().and_then(|i|steps.get(i)) {
                                body.write().set(&path,number(*value,whole));
                            }
                        }
                    } }
            }
            if other {
                TextField { id, label:if steps.is_empty() { label } else { format!("{label}: own number") }, unit, hint, error,
                    kind:TextKind::Number, value:value.as_str().map_or_else(||if value.is_null() { String::new() } else { value.to_string() },str::to_owned),
                    on_edit:move |typed:String| {
                        let value = typed.parse::<serde_json::Number>().map_or(Value::String(typed),Value::Number);
                        body.write().set(&path,value);
                    } }
            }
        }
    }
}

/// A question with yes and no. `usual` holds while nobody chose.
#[component]
pub(in crate::kraken::editor) fn YesNo(
    form: Form,
    path: String,
    label: String,
    #[props(default)] usual: bool,
    hint: Option<String>,
) -> Element {
    let mut body = form.body;
    let checked = at(&form, &path).as_bool().unwrap_or(usual);
    rsx! {
        Switch { id:form.id(&path), label, checked, hint, error:problem(&form,&path),
            on_toggle:move |yes| body.write().set(&path,Value::Bool(yes)) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_keeps_the_form_its_field_has() {
        assert_eq!(number(48., true), json!(48));
        assert_eq!(number(1.5, false), json!(1.5));
        assert!(same(&json!(48.0), 48.) && same(&json!(48), 48.));
        assert!(!same(&json!("48"), 48.));
    }
}
