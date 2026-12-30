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

/// Keep incomplete input in the document. In particular, never silently
/// round an off-grid time to the next tick.
fn stored(typed: String, scale: f64, whole: bool) -> Value {
    if scale == 1. {
        return typed
            .parse::<serde_json::Number>()
            .map_or(Value::String(typed), Value::Number);
    }
    if let Ok(value) = typed.parse::<f64>() {
        let value = if scale < 1. {
            value / scale.recip()
        } else {
            value * scale
        };
        if value.is_finite() && !whole {
            return json!(value);
        }
        if (value - value.round()).abs() < 1e-7 && value.abs() <= f64::from(u32::MAX) {
            return json!(value.round() as i64);
        }
    }
    Value::String(typed)
}

fn displayed(value: f64, scale: f64) -> String {
    let n = value / scale;
    // Hide binary noise in decimal percentages and speeds without rounding
    // meaningful small values, such as a rare drop.
    let clean = (n * 1e9).round() / 1e9;
    if (clean - n).abs() <= 2. * f64::EPSILON * n.abs() {
        clean.to_string()
    } else {
        n.to_string()
    }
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
    /// Stored units per displayed unit, e.g. two hit points per heart.
    #[props(default = 1.)]
    scale: f64,
    /// Bounds in the displayed unit when the schema reports a numeric error.
    range_error: Option<String>,
    hint: Option<String>,
) -> Element {
    let mut body = form.body;
    let mut own = use_signal(|| false);
    let raw = at(&form, &path);
    let value = if raw.is_null() {
        usual.map_or(Value::Null, |usual| number(usual, whole))
    } else {
        raw
    };
    let shown = match value.as_f64() {
        Some(n) if scale != 1. => displayed(n, scale),
        _ if value.is_null() => String::new(),
        _ => value
            .as_str()
            .map_or_else(|| value.to_string(), str::to_owned),
    };
    let step = steps.iter().position(|(_, step)| same(&value, *step));
    let other = steps.is_empty() || own() || step.is_none();
    let id = form.id(&path);
    let error = problem(&form, &path).map(|message| {
        if value.is_number() {
            range_error.unwrap_or(message)
        } else if scale == 20. && whole && value.as_str().is_some_and(|s| !s.is_empty()) {
            "Use steps of 0.05 seconds.".to_owned()
        } else {
            message
        }
    });
    rsx! {
        div { class:"kr-stack",
            if !steps.is_empty() {
                Select { id:"{id}-kind", label:label.clone(), hint:hint.clone().filter(|_|!other),
                    error:error.clone().filter(|_|!other),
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
                    kind:TextKind::Number, value:shown,
                    on_edit:move |typed:String| {
                        let value = stored(typed,scale,whole);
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
    fn game_units_preserve_half_hearts_percentages_and_single_ticks() {
        assert_eq!(stored("2.5".into(), 2., false), json!(5.0));
        assert_eq!(stored("25".into(), 0.01, false), json!(0.25));
        assert_eq!(stored("29".into(), 0.01, false), json!(0.29));
        assert_eq!(displayed(0.29, 0.01), "29");
        assert_eq!(displayed(0.3, 0.05), "6");
        assert_eq!(displayed(1e-14, 0.01), "0.000000000001");
        assert_eq!(stored("0.05".into(), 20., true), json!(1));
        assert_eq!(stored("0.051".into(), 20., true), json!("0.051"));
        assert_eq!(stored("".into(), 2., false), json!(""));
    }

    #[test]
    fn a_number_keeps_the_form_its_field_has() {
        assert_eq!(number(48., true), json!(48));
        assert_eq!(number(1.5, false), json!(1.5));
        assert!(same(&json!(48.0), 48.) && same(&json!(48), 48.));
        assert!(!same(&json!("48"), 48.));
    }
}
