//! Project the registry's input schemas onto native controls. The registry still
//! validates the complete input, including constraints and cross-field rules.

use atoll_ui::{Choice, Select, TextField, TextKind};
use dioxus::prelude::*;
use serde_json::{Value, json};

#[derive(Clone, PartialEq)]
enum Kind {
    Text,
    Secret,
    Boolean,
    Choice(Vec<String>),
    Integer,
    Number,
    Json,
}

// Follow local schema references and the nullable wrappers emitted by schemars.
// Bound the walk so a recursive definition falls back to a JSON field.
fn resolve<'a>(root: &'a Value, mut schema: &'a Value) -> &'a Value {
    for _ in 0..8 {
        if let Some(path) = schema["$ref"].as_str().and_then(|s| s.strip_prefix('#'))
            && let Some(target) = root.pointer(path)
        {
            schema = target;
        } else if let Some(options) = schema["anyOf"].as_array()
            && options.len() == 2
            && options.iter().any(|o| o["type"] == "null")
            && let Some(inner) = options.iter().find(|o| o["type"] != "null")
        {
            schema = inner;
        } else {
            break;
        }
    }
    schema
}

fn kind(name: &str, schema: &Value) -> Kind {
    if matches!(
        name,
        "password"
            | "second_factor"
            | "confirmation"
            | "token"
            | "secret"
            | "api_key"
            | "approval_token"
            | "url"
    ) || schema["writeOnly"] == true
        || schema["format"] == "password"
    {
        return Kind::Secret;
    }
    let choices = schema["enum"]
        .as_array()
        .and_then(|items| {
            items
                .iter()
                .map(|item| item.as_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>()
        })
        .or_else(|| {
            schema["oneOf"]
                .as_array()?
                .iter()
                .map(|item| item["const"].as_str().map(str::to_owned))
                .collect()
        });
    if let Some(values) = choices
        && !values.is_empty()
    {
        return Kind::Choice(values);
    }
    let ty = &schema["type"];
    let name = ty.as_str().or_else(|| {
        let mut types = ty
            .as_array()?
            .iter()
            .filter_map(Value::as_str)
            .filter(|s| *s != "null");
        let first = types.next()?;
        types.next().is_none().then_some(first)
    });
    match name {
        Some("string") => Kind::Text,
        Some("boolean") => Kind::Boolean,
        Some("integer") => Kind::Integer,
        Some("number") => Kind::Number,
        _ => Kind::Json,
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct Field {
    pub name: String,
    pub raw: String,
    pub error: Option<String>,
    kind: Kind,
    required: bool,
    hint: String,
}

impl Field {
    fn new(root: &Value, name: &str, property: &Value, required: bool) -> Self {
        let schema = resolve(root, property);
        let kind = if property["writeOnly"] == true || property["format"] == "password" {
            Kind::Secret
        } else {
            kind(name, schema)
        };
        let hint = property["description"]
            .as_str()
            .or_else(|| schema["description"].as_str())
            .unwrap_or_default();
        let guidance = match kind {
            Kind::Json if schema["type"] == "array" => {
                "Enter a JSON array, for example [\"system.read\"]."
            }
            Kind::Json if name == "scope" && !required => {
                "For a limited grant, enter a scope such as {\"namespace\":\"build\"}. A blank scope applies installation-wide."
            }
            Kind::Json => "Open Input schema to check the required JSON.",
            Kind::Text if schema["format"] == "date-time" => {
                "Use an RFC 3339 date and time with a UTC offset."
            }
            _ => "",
        };
        let raw = match (&kind, &property["default"]) {
            (Kind::Secret, _) | (_, Value::Null) => String::new(),
            (Kind::Text | Kind::Choice(_), Value::String(s)) => s.clone(),
            (_, value) => value.to_string(),
        };
        Self {
            name: name.into(),
            raw,
            kind,
            required,
            error: None,
            hint: format!("{hint} {guidance}").trim().to_owned(),
        }
    }

    fn parse(&self) -> Result<Option<Value>, &'static str> {
        if self.raw.is_empty() {
            return if self.required {
                Err("Enter a value.")
            } else {
                Ok(None)
            };
        }
        let value = match self.kind {
            Kind::Text | Kind::Secret | Kind::Choice(_) => Value::String(self.raw.clone()),
            Kind::Boolean => json!(
                self.raw
                    .parse::<bool>()
                    .map_err(|_| "Select true or false.")?
            ),
            Kind::Integer | Kind::Number => {
                let number = self
                    .raw
                    .parse::<serde_json::Number>()
                    .map_err(|_| "Enter a number.")?;
                if self.kind == Kind::Integer && number.is_f64() {
                    return Err("Enter a whole number.");
                }
                Value::Number(number)
            }
            Kind::Json => serde_json::from_str(&self.raw).map_err(|_| "Enter valid JSON.")?,
        };
        Ok(Some(value))
    }

    pub(super) fn validate(&mut self) {
        self.error = self.parse().err().map(str::to_owned);
    }
}

#[derive(Default)]
pub(super) struct Form {
    pub fields: Vec<Field>,
    // Externally tagged selectors (e.g. player.resolve) take exactly one property.
    pub variant: Option<usize>,
    whole_input: bool,
    schema: Value,
}

impl Form {
    pub(super) fn clear_secrets(&mut self) {
        for field in &mut self.fields {
            if field.kind == Kind::Secret
                || (field.kind == Kind::Json
                    && serde_json::from_str::<Value>(&field.raw).is_ok_and(|value| {
                        contains_secret(&value, &self.schema, self.whole_input, &field.name)
                    }))
            {
                field.raw.clear();
            }
        }
    }

    // Missing or malformed values become placeholders without running
    // validation on the live form. Keep structured inputs out of snippets
    // when they can contain credentials at any depth.
    pub(super) fn example(&self) -> (Value, bool, bool) {
        let mut input = json!({});
        let mut template = false;
        let mut secret = false;
        for (index, field) in self.fields.iter().enumerate() {
            if self.variant.is_some_and(|v| v != index) || (!field.required && field.raw.is_empty())
            {
                continue;
            }
            let value = match field.parse() {
                Ok(Some(value))
                    if field.kind != Kind::Secret
                        && (field.kind != Kind::Json
                            || !contains_secret(
                                &value,
                                &self.schema,
                                self.whole_input,
                                &field.name,
                            )) =>
                {
                    value
                }
                other => {
                    secret |= field.kind == Kind::Secret || other.is_ok();
                    template = true;
                    json!(format!("<{}>", field.name))
                }
            };
            if self.whole_input {
                input = value;
                break;
            }
            input[&field.name] = value;
        }
        (input, template, secret)
    }

    pub(super) fn new(schema: &Value) -> Self {
        let root = resolve(schema, schema);
        if let Some(props) = root["properties"].as_object() {
            let fields = props
                .iter()
                .filter(|(_, s)| s["type"] != "null")
                .map(|(name, property)| {
                    let required = root["required"]
                        .as_array()
                        .is_some_and(|list| list.iter().any(|v| v == name));
                    Field::new(schema, name, property, required)
                })
                .collect();
            return Self {
                fields,
                schema: schema.clone(),
                ..Self::default()
            };
        }
        if root["type"] == "object" && root["additionalProperties"] == false {
            return Self::default();
        }
        if let Some(branches) = root["oneOf"].as_array()
            && !branches.is_empty()
            && let Some(fields) = branches
                .iter()
                .map(|branch| {
                    let props = branch["properties"].as_object()?;
                    let (name, property) = props.iter().next()?;
                    (props.len() == 1 && branch["required"][0] == name.as_str())
                        .then(|| Field::new(schema, name, property, true))
                })
                .collect::<Option<Vec<_>>>()
        {
            return Self {
                fields,
                variant: Some(0),
                whole_input: false,
                schema: schema.clone(),
            };
        }
        Self {
            fields: vec![Field::new(schema, "input", root, true)],
            variant: None,
            whole_input: true,
            schema: schema.clone(),
        }
    }

    pub(super) fn input(&mut self) -> Option<Value> {
        let mut input = json!({});
        let mut valid = true;
        for (index, field) in self.fields.iter_mut().enumerate() {
            if self.variant.is_some_and(|selected| selected != index) {
                continue;
            }
            field.error = None;
            match field.parse() {
                Ok(Some(value)) if self.whole_input => return Some(value),
                Ok(Some(value)) => input[&field.name] = value,
                Ok(None) => (),
                Err(issue) => {
                    field.error = Some(issue.into());
                    valid = false;
                }
            }
        }
        valid.then_some(input)
    }
}

fn contains_secret(value: &Value, schema: &Value, whole: bool, name: &str) -> bool {
    if whole {
        return public_copy(value, schema) != *value;
    }
    let input = json!({(name):value});
    public_copy(&input, schema) != input
}

/// Keep the request itself intact for the signed change. Only a separate
/// copy without credentials is eligible for display in a proposal.
pub(crate) fn public_copy(value: &Value, schema: &Value) -> Value {
    fn clean(value: &mut Value, root: &Value, schema: &Value) {
        let schema = resolve(root, schema);
        match value {
            Value::Array(values) => {
                for child in values {
                    clean(child, root, &schema["items"]);
                }
            }
            Value::Object(object) => object.retain(|name, child| {
                let property = schema["properties"]
                    .get(name.as_str())
                    .or_else(|| {
                        schema["oneOf"].as_array()?.iter().find_map(|branch| {
                            resolve(root, branch)["properties"].get(name.as_str())
                        })
                    })
                    .unwrap_or(&Value::Null);
                let inner = resolve(root, property);
                if property["writeOnly"] == true
                    || property["format"] == "password"
                    || kind(name, inner) == Kind::Secret
                {
                    return false;
                }
                clean(child, root, inner);
                true
            }),
            _ => {}
        }
    }
    let mut copy = value.clone();
    clean(&mut copy, schema, schema);
    copy
}

// Password inputs silently remove CR and LF. Inspect the native clipboard
// event before the browser updates the field. Fail closed if access is denied.
fn pasted_text(_event: &ClipboardEvent) -> Option<String> {
    #[cfg(target_arch = "wasm32")]
    {
        use dioxus::web::WebEventExt;
        use web_sys::wasm_bindgen::JsCast;
        _event
            .try_as_web_event()?
            .dyn_into::<web_sys::ClipboardEvent>()
            .ok()?
            .clipboard_data()?
            .get_data("text/plain")
            .ok()
    }
    #[cfg(not(target_arch = "wasm32"))]
    None
}

pub(super) fn check_secret_paste(text: Option<&str>) -> Result<(), &'static str> {
    match text {
        Some(text) if !text.contains(['\r', '\n']) => Ok(()),
        _ => Err(
            "Paste a single line. For multiline secrets, pipe the JSON input to the CLI with atoll ops call secret.set --plan --input - and apply the same input from stdin.",
        ),
    }
}

#[component]
pub(super) fn Control(
    field: Field,
    #[props(default)] service_secret: bool,
    disabled: bool,
    on_edit: EventHandler<String>,
    on_validate: EventHandler<()>,
) -> Element {
    let Field {
        name,
        raw,
        error,
        kind,
        required,
        hint,
    } = field;
    let mut paste_error = use_signal(|| None::<&'static str>);
    let id = format!("op-{name}");
    let hint = (!hint.is_empty()).then_some(hint);
    if matches!(kind, Kind::Boolean | Kind::Choice(_)) {
        let mut options = vec![Choice::new(
            "",
            if required {
                "Choose a value"
            } else {
                "Use default"
            },
        )];
        if let Kind::Choice(choices) = kind {
            options.extend(choices.iter().map(|s| Choice::new(s, s)));
        } else {
            options.extend([Choice::new("true", "True"), Choice::new("false", "False")]);
        }
        return rsx! { Select { id, label: name, value: raw, options, disabled, required, hint, error, on_select: on_edit } };
    }
    let kind = match kind {
        Kind::Secret => TextKind::Password,
        Kind::Integer | Kind::Number => TextKind::Number,
        Kind::Json => TextKind::Multiline,
        _ => TextKind::Text,
    };
    if service_secret && kind == TextKind::Password {
        return rsx! {
            div {
                onpaste: move |event: ClipboardEvent| {
                    if let Err(message) = check_secret_paste(pasted_text(&event).as_deref()) {
                        event.prevent_default();
                        on_edit.call(String::new());
                        paste_error.set(Some(message));
                    }
                },
                TextField { id, label: name, value: raw, kind, required, disabled, hint,
                    error: paste_error().map(str::to_owned).or(error),
                    autocomplete: "off",
                    on_edit: move |value| {
                        paste_error.set(None);
                        on_edit.call(value);
                    },
                    on_validate: move |_| on_validate.call(())
                }
            }
        };
    }
    rsx! {
        TextField { id, label: name, value: raw, kind, required, disabled, hint, error,
            autocomplete: "off", on_edit, on_validate: move |_| on_validate.call(()) }
    }
}
