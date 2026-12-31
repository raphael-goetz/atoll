//! Schema-driven form controls. Only local references are resolved. Draft
//! writes still pass through Kraken's authoritative schema and graph checks.

use super::*;
use atoll_content::rich_text::{Kind, Template, Value as Binding};
use atoll_ui::{DropdownMenu, Toolbar, ToolbarAction, ToolbarPriority};
use std::rc::Rc;

#[derive(Clone, Default, PartialEq)]
pub(super) struct Definition {
    pub schema: Value,
    pub targets: BTreeMap<String, Vec<Choice>>,
    /// Entries that only the open draft has. They are read from there.
    pub staged: BTreeSet<String>,
}

impl Definition {
    pub(super) fn id(&self) -> &str {
        self.schema["id"].as_str().unwrap_or_default()
    }

    /// Offer an entry that a save just made.
    pub(super) fn learn(&mut self, family: &str, id: &str, name: &str) {
        let rows = self.targets.entry(family.to_owned()).or_default();
        if !rows.iter().any(|row| row.id == id) {
            self.staged.insert(id.to_owned());
            rows.push(Choice::new(id, name));
        }
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct Body {
    pub payload: Value,
    pub tick: u64,
    pub undo: undo::Stack,
    pub(super) form: FormState,
}

// Nothing here is written to Kraken. Keep these paths together with the
// document in undo history, even if a move exchanges two equal JSON values.
#[derive(Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct FormState {
    next: u64,
    keys: BTreeMap<String, u64>,
    pub(super) empty: BTreeMap<String, Value>,
    pub(super) touched: BTreeSet<String>,
}

fn under<'a>(path: &'a str, parent: &str) -> Option<&'a str> {
    path.strip_prefix(parent)
        .filter(|tail| tail.is_empty() || tail.starts_with('/'))
}

impl FormState {
    // IDs belong to list members, never to the entry a member points at.
    fn index(&mut self, path: &str, value: &Value) {
        match value {
            Value::Array(rows) => {
                for (i, row) in rows.iter().enumerate() {
                    let at = format!("{path}/{i}");
                    self.keys.entry(at.clone()).or_insert_with(|| {
                        self.next += 1;
                        self.next
                    });
                    self.index(&at, row);
                }
            }
            Value::Object(map) => {
                for (name, field) in map {
                    self.index(&child(path, name), field);
                }
            }
            _ => {}
        }
    }

    fn relocate(&mut self, list: &str, from: usize, to: Option<usize>) {
        let shift = |path: String| {
            let Some(tail) = under(&path, list).and_then(|s| s.strip_prefix('/')) else {
                return Some(path);
            };
            let (index, rest) = tail.split_at(tail.find('/').unwrap_or(tail.len()));
            let index = super::controls::list::after_move(index.parse().ok()?, from, to)?;
            Some(format!("{list}/{index}{rest}"))
        };
        self.keys = std::mem::take(&mut self.keys)
            .into_iter()
            .filter_map(|(path, key)| Some((shift(path)?, key)))
            .collect();
        self.empty = std::mem::take(&mut self.empty)
            .into_iter()
            .filter_map(|(path, value)| Some((shift(path)?, value)))
            .collect();
        self.touched = std::mem::take(&mut self.touched)
            .into_iter()
            .filter_map(shift)
            .collect();
    }
}

fn needs_input(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(s) => s.is_empty(),
        Value::Array(values) => values.iter().any(needs_input),
        Value::Object(fields) => fields.values().any(needs_input),
        _ => false,
    }
}

impl Body {
    pub(super) fn new(payload: Value) -> Self {
        let mut form = FormState::default();
        form.index("", &payload);
        Self {
            payload,
            tick: 0,
            undo: undo::Stack::default(),
            form,
        }
    }

    /// Whether a problem at this place comes from what somebody did there.
    /// A place that was only just opened is still missing, not wrong.
    pub(super) fn wrong(&self, path: &str) -> bool {
        self.form.touched.iter().any(|touched| {
            touched
                .strip_prefix(path)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
    }

    /// Put in what a save made, also in the steps that undo goes back to.
    /// This is no change of its own.
    pub(super) fn settle(&mut self, made: &super::settle::Made) {
        made.fill(&mut self.payload);
        self.form
            .empty
            .values_mut()
            .for_each(|value| made.fill(value));
        self.undo.change(&|value| made.fill(value));
    }

    pub(super) fn step(&mut self, redo: bool) {
        if self.undo.step(&mut self.payload, &mut self.form, redo) {
            self.tick += 1;
        }
    }

    pub(super) fn set(&mut self, path: &str, value: Value) {
        if self.payload.pointer(path) == Some(&value) {
            return;
        }
        self.undo.remember(&self.payload, &self.form);
        if !path.is_empty() {
            self.form.touched.insert(path.to_owned());
        }
        if let Some((parent, name)) = path.rsplit_once('/')
            && let Some(map) = self
                .payload
                .pointer_mut(parent)
                .and_then(Value::as_object_mut)
        {
            map.insert(name.replace("~1", "/").replace("~0", "~"), value);
        } else if let Some(field) = self.payload.pointer_mut(path) {
            *field = value;
        }
        if let Some(value) = self.payload.pointer(path) {
            self.form.index(path, value);
        }
        self.form
            .keys
            .retain(|p, _| self.payload.pointer(p).is_some());
        self.form
            .empty
            .retain(|p, _| self.payload.pointer(p).is_some());
        self.tick += 1;
    }

    pub(super) fn row_key(&self, list: &str, index: usize) -> u64 {
        self.form
            .keys
            .get(&format!("{list}/{index}"))
            .copied()
            .unwrap_or_default()
    }

    pub(super) fn move_row(&mut self, list: &str, from: usize, to: Option<usize>) {
        let Some(Value::Array(rows)) = self.payload.pointer(list) else {
            return;
        };
        if from >= rows.len() || to.is_some_and(|i| i >= rows.len() || i == from) {
            return;
        }
        self.undo.remember(&self.payload, &self.form);
        if let Some(Value::Array(rows)) = self.payload.pointer_mut(list) {
            let row = rows.remove(from);
            if let Some(to) = to {
                rows.insert(to, row);
            }
            self.form.relocate(list, from, to);
            self.form.touched.insert(list.into());
            self.tick += 1;
        }
    }

    fn copy_row(&mut self, path: &str, from: usize, definition: &Value, schema: &Value) {
        let Some(Value::Array(mut rows)) = self.payload.pointer(path).cloned() else {
            return;
        };
        let Some(mut row) = rows.get(from).cloned() else {
            return;
        };
        let source = format!("{path}/{from}");
        let at = format!("{path}/{}", rows.len());
        let node = resolve(&definition["json_schema"], item(schema, rows.len()), &row).0;
        if row.is_object() && row_identity(definition, node, &at) {
            row["id"] = Value::String(super::kinds::fresh_id("row").to_ascii_lowercase());
        }
        let pending = self
            .form
            .empty
            .iter()
            .filter_map(|(name, initial)| {
                let tail = under(name, &source)?;
                let initial = if tail.is_empty() && initial == &rows[from] {
                    &row
                } else {
                    initial
                };
                Some((format!("{at}{tail}"), initial.clone()))
            })
            .collect::<Vec<_>>();
        rows.push(row);
        self.set(path, Value::Array(rows));
        self.form.empty.extend(pending);
    }

    /// The same as `set`. The name says that the place is a row of a list.
    pub(super) fn set_row(&mut self, path: &str, value: Value) {
        self.set(path, value);
    }

    // Use this same document for validation, dirty state, preview and save.
    // An untouched picker must not hold up an unrelated change.
    pub(super) fn document(&self) -> Value {
        let mut doc = self.payload.clone();
        let mut arrays = BTreeMap::<String, Vec<usize>>::new();
        for (path, initial) in &self.form.empty {
            if self.payload.pointer(path) != Some(initial) {
                continue;
            }
            let Some((parent, name)) = path.rsplit_once('/') else {
                continue;
            };
            match doc.pointer_mut(parent) {
                Some(Value::Object(map)) => {
                    map.remove(&name.replace("~1", "/").replace("~0", "~"));
                    if parent == "/components"
                        && map.is_empty()
                        && let Some(root) = doc.as_object_mut()
                    {
                        root.remove("components");
                    }
                }
                Some(Value::Array(_)) => {
                    if let Ok(index) = name.parse() {
                        arrays.entry(parent.to_owned()).or_default().push(index);
                    }
                }
                _ => {}
            }
        }
        for (parent, mut indices) in arrays.into_iter().rev() {
            if let Some(Value::Array(items)) = doc.pointer_mut(&parent) {
                indices.sort_unstable();
                indices.dedup();
                for index in indices.into_iter().rev() {
                    items.remove(index);
                }
            }
        }
        doc
    }

    pub(super) fn remember_empty(&mut self, path: &str, value: &Value) {
        if needs_input(value) {
            self.form.empty.insert(path.to_owned(), value.clone());
        }
    }

    // The first item property creates its container in the same undo step.
    pub(super) fn add(&mut self, path: &str, value: Value) {
        let initial = value.clone();
        if let Some(name) = path.strip_prefix("/components/")
            && !name.contains('/')
            && self.payload["components"].is_null()
        {
            self.set("/components", json!({ (name): value }));
        } else {
            self.set(path, value);
        }
        self.remember_empty(path, &initial);
    }

    pub(super) fn remove(&mut self, parent: &str, name: &str) {
        self.undo.remember(&self.payload, &self.form);
        if let Some(map) = self
            .payload
            .pointer_mut(parent)
            .and_then(Value::as_object_mut)
        {
            map.remove(name);
            let field = child(parent, name);
            self.form.empty.retain(|p, _| under(p, &field).is_none());
            self.form.keys.retain(|p, _| under(p, &field).is_none());
            self.tick += 1;
        }
    }
}

pub(super) fn tag(branch: &Value) -> Option<&str> {
    branch["properties"]["kind"]["const"].as_str()
}

// Keep the branches for the selector. An unset value starts on the first
// branch, while an existing entry keeps the fields of its own kind.
pub(super) fn resolve<'a>(
    root: &'a Value,
    mut schema: &'a Value,
    value: &Value,
) -> (&'a Value, Option<&'a [Value]>) {
    let mut branches = None;
    for _ in 0..24 {
        if let Some(path) = schema["$ref"].as_str().and_then(|s| s.strip_prefix('#'))
            && let Some(target) = root.pointer(path)
        {
            schema = target;
        } else if let Some(choices) = schema["anyOf"]
            .as_array()
            .or_else(|| schema["oneOf"].as_array())
            && let Some(first) = choices.iter().find(|schema| schema["type"] != "null")
        {
            if choices.iter().all(|branch| tag(branch).is_some()) {
                branches = Some(choices.as_slice());
                schema = choices
                    .iter()
                    .find(|branch| tag(branch) == value["kind"].as_str())
                    .unwrap_or(first);
            } else {
                // A text span and a HUD use alternatives to require at least
                // one field. Their editable fields live on the object itself.
                if schema["properties"].is_object() {
                    break;
                }
                // A kit slot can name equipment through a local enum. A HUD
                // number can instead name a value supplied by the game.
                schema = choices
                    .iter()
                    .find(|branch| {
                        let target = branch["$ref"]
                            .as_str()
                            .and_then(|path| path.strip_prefix('#'))
                            .and_then(|path| root.pointer(path))
                            .unwrap_or(branch);
                        // The branch can allow fewer names than its type has.
                        let options = [*branch, target]
                            .into_iter()
                            .find_map(|schema| schema["enum"].as_array());
                        if let Some(options) = options {
                            return options.contains(value);
                        }
                        match target["type"].as_str() {
                            Some("string") => value.is_string(),
                            Some("integer" | "number") => value.is_number(),
                            Some("boolean") => value.is_boolean(),
                            _ => false,
                        }
                    })
                    .unwrap_or(first);
            }
        } else {
            break;
        }
    }
    (schema, branches)
}

fn kind(schema: &Value) -> &str {
    schema["type"]
        .as_str()
        .or_else(|| {
            schema["type"]
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .find(|ty| *ty != "null")
        })
        .unwrap_or_else(|| {
            if schema["properties"].is_object() {
                "object"
            } else {
                "string"
            }
        })
}

// Schemars uses an untagged union for condition values. A text input alone
// would turn a boolean or integer comparison into a string on the next edit.
fn scalar_kinds<'a>(root: &'a Value, mut node: &'a Value) -> Vec<&'a str> {
    for _ in 0..24 {
        let Some(target) = node["$ref"]
            .as_str()
            .and_then(|s| s.strip_prefix('#'))
            .and_then(|path| root.pointer(path))
        else {
            break;
        };
        node = target;
    }
    let types: Vec<_> = if let Some(types) = node["type"].as_array() {
        types.iter().filter_map(Value::as_str).collect()
    } else {
        node["anyOf"]
            .as_array()
            .or_else(|| node["oneOf"].as_array())
            .into_iter()
            .flatten()
            .filter_map(|s| s["type"].as_str())
            .collect()
    };
    types
        .into_iter()
        .filter(|ty| matches!(*ty, "integer" | "boolean" | "string" | "number"))
        .collect()
}

fn item(schema: &Value, index: usize) -> &Value {
    schema["prefixItems"].get(index).unwrap_or(&schema["items"])
}

fn property<'a>(schema: &'a Value, name: &str) -> &'a Value {
    schema["properties"]
        .get(name)
        .unwrap_or(&schema["additionalProperties"])
}

fn initial(
    definition: &Value,
    node: &Value,
    path: &str,
    depth: usize,
    budget: &mut usize,
) -> Value {
    if depth >= 16 || *budget == 0 {
        return Value::Null;
    }
    *budget -= 1;
    let schema = resolve(&definition["json_schema"], node, &Value::Null).0;
    if let Some(v) = schema
        .get("default")
        .filter(|v| !v.is_null())
        .or_else(|| schema.get("const"))
        .or_else(|| schema["enum"].get(0))
    {
        return v.clone();
    }
    match kind(schema) {
        "object"
            if schema["properties"]["text"].is_object()
                && schema["properties"]["translate"].is_object()
                && schema["oneOf"].is_array() =>
        {
            json!({"text":""})
        }
        "object"
            if schema["properties"]["translations"].is_object()
                && schema["properties"]["packaged"].is_object() =>
        {
            json!({"translations":{"en":""},"packaged":""})
        }
        "object"
            if schema["properties"]["network_default"].is_object()
                && schema["properties"]["required"].is_object() =>
        {
            json!({"network_default":"en","required":["en"]})
        }
        "object" => {
            let mut fields = serde_json::Map::new();
            for key in schema["required"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                if *budget == 0 {
                    break;
                }
                fields.insert(
                    key.into(),
                    initial(
                        definition,
                        property(schema, key),
                        &child(path, key),
                        depth + 1,
                        budget,
                    ),
                );
            }
            Value::Object(fields)
        }
        "array" => {
            let count = schema["minItems"].as_u64().unwrap_or_default().min(64) as usize;
            Value::Array(
                (0..count)
                    .map(|i| {
                        initial_row(
                            definition,
                            item(schema, i),
                            &format!("{path}/{i}"),
                            depth + 1,
                            budget,
                        )
                    })
                    .collect(),
            )
        }
        "boolean" => Value::Bool(false),
        "integer" | "number" => schema.get("minimum").cloned().unwrap_or_else(|| json!(0)),
        _ => Value::String(String::new()),
    }
}

/// Only assign a row identity when the type declares one. In particular a
/// closed object cannot acquire an extra field, and an ID that points to
/// another entry must stay empty until the author chooses the entry.
fn row_identity(definition: &Value, schema: &Value, path: &str) -> bool {
    let id = &schema["properties"]["id"];
    if !required(schema, "id")
        || id["type"] != "string"
        || definition["id"]
            .as_str()
            .and_then(super::kinds::find)
            .is_some()
    {
        return false;
    }
    let field = child(path, "id");
    !definition["references"]
        .as_object()
        .into_iter()
        .flatten()
        .any(|(pattern, _)| super::references::matches(pattern, &field))
}

fn initial_row(
    definition: &Value,
    node: &Value,
    path: &str,
    depth: usize,
    budget: &mut usize,
) -> Value {
    let mut row = initial(definition, node, path, depth, budget);
    if row["id"] == ""
        && row_identity(
            definition,
            resolve(&definition["json_schema"], node, &row).0,
            path,
        )
    {
        row["id"] = Value::String(super::kinds::fresh_id("row").to_ascii_lowercase());
    }
    row
}

pub(super) fn seed(definition: &Value, node: &Value, path: &str) -> Value {
    initial(definition, node, path, 0, &mut 1024)
}

fn rich(schema: &Value, path: &str) -> bool {
    schema["x-atoll-editor"] == "rich"
        || path.ends_with("/packaged")
        || path.contains("/translations/")
}

/// The family that an ID at this place belongs to, if the page knows which
/// entries there are.
fn reference(def: &Definition, payload: &Value, path: &str) -> Option<String> {
    super::references::declared(&def.schema["references"], path, payload)
        .map(str::to_owned)
        .or_else(|| {
            super::references::family(def.id(), path, payload)
                .filter(|family| def.targets.contains_key(family))
        })
}

/// Keep every offending position visible, including two fields in one row.
pub(super) fn reference_summary(
    def: &Definition,
    errors: &Errors,
    payload: &Value,
) -> Option<String> {
    let issues = errors
        .keys()
        .filter_map(|path| {
            let family = super::references::declared(&def.schema["references"], path, payload)?;
            let target = super::controls::picker::article(family);
            let location = place(def.id(), path, payload);
            let label = match location.rsplit_once(", ") {
                Some((row, field)) if !field.ends_with(|c: char| c.is_ascii_digit()) => {
                    format!("{row}, the {field}")
                }
                _ => location,
            };
            Some(format!("{label} needs {target}."))
        })
        .collect::<Vec<_>>();
    (!issues.is_empty()).then(|| issues.join(" "))
}

/// Whether the value names an entry of this family, or one that the next save
/// makes.
fn found(def: &Definition, family: &str, value: &Value) -> bool {
    let Some(id) = value.as_str() else {
        return false;
    };
    super::settle::wished_entry(id).is_some_and(|(wish, _)| wish == family)
        || family == super::references::SETTINGS && super::settle::wished_server(value).is_some()
        || def
            .targets
            .get(family)
            .is_some_and(|rows| rows.iter().any(|row| row.id == id))
}

/// The type counts some places from zero. People count from one.
fn zero_based(node: &Value) -> bool {
    node["description"]
        .as_str()
        .is_some_and(|words| words.contains("Zero-based"))
}

pub(super) type Errors = BTreeMap<String, String>;

fn inspect(
    def: &Definition,
    whole: &Value,
    node: &Value,
    value: &Value,
    path: &str,
    errors: &mut Errors,
) {
    let root = &def.schema["json_schema"];
    let (schema, branches) = resolve(root, node, value);
    // What a click does, for example, may stay empty.
    let nothing = |one: &Value| one["type"] == "null";
    let choices = node["anyOf"].as_array();
    let empty = value.is_null() && choices.is_some_and(|all| all.iter().any(nothing));
    if !empty && branches.is_some() && tag(schema) != value["kind"].as_str() {
        errors.insert(child(path, "kind"), "Choose one from the list.".into());
    }
    let error = match value {
        Value::Array(items) => {
            let mut ids = BTreeSet::new();
            for (i, row) in items.iter().enumerate() {
                let at = format!("{path}/{i}");
                let node = item(schema, i);
                inspect(def, whole, node, row, &at, errors);
                if let Some(id) = row["id"].as_str()
                    && row_identity(&def.schema, resolve(root, node, row).0, &at)
                    && (id.is_empty() || !ids.insert(id))
                {
                    errors.insert(child(&at, "id"), "Give each row a different ID.".into());
                }
            }
            if schema["minItems"]
                .as_u64()
                .is_some_and(|min| (items.len() as u64) < min)
            {
                Some(match schema["minItems"].as_u64() {
                    Some(1) | None => "Add at least one.".into(),
                    Some(n) => format!("Add at least {n}."),
                })
            } else if schema["maxItems"]
                .as_u64()
                .is_some_and(|max| items.len() as u64 > max)
            {
                Some(format!("Keep at most {}.", schema["maxItems"]))
            } else if schema["uniqueItems"] == true
                && items
                    .iter()
                    .map(Value::to_string)
                    .collect::<BTreeSet<_>>()
                    .len()
                    != items.len()
            {
                Some("This is there twice. Take one away.".into())
            } else {
                None
            }
        }
        Value::Object(map) => {
            for name in schema["required"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                if !map.contains_key(name) {
                    errors.insert(child(path, name), "This is missing.".into());
                }
            }
            for (key, field) in map {
                inspect(
                    def,
                    whole,
                    property(schema, key),
                    field,
                    &child(path, key),
                    errors,
                );
            }
            if schema["minProperties"]
                .as_u64()
                .is_some_and(|n| (map.len() as u64) < n)
            {
                Some("Add at least one.".into())
            } else {
                None
            }
        }
        _ if !value.is_null()
            && reference(def, whole, path).is_some_and(|family| !found(def, &family, value)) =>
        {
            Some(if value == "" {
                "Choose one.".into()
            } else {
                "This is gone. Choose another one.".into()
            })
        }
        _ if schema["enum"]
            .as_array()
            .is_some_and(|options| !options.contains(value)) =>
        {
            Some("Choose one from the list.".into())
        }
        _ if matches!(kind(schema), "integer" | "number") && !value.is_null() => {
            let shift = i64::from(zero_based(node) || zero_based(schema));
            if let Some(number) = value.as_f64() {
                if schema["minimum"].as_f64().is_some_and(|n| number < n) {
                    Some(format!(
                        "Enter at least {}.",
                        counted(&schema["minimum"], shift)
                    ))
                } else if schema["maximum"].as_f64().is_some_and(|n| number > n) {
                    Some(format!(
                        "Enter at most {}.",
                        counted(&schema["maximum"], shift)
                    ))
                } else if kind(schema) == "integer" && number.fract() != 0. {
                    Some("Enter a whole number.".into())
                } else {
                    None
                }
            } else {
                Some("Enter a number.".into())
            }
        }
        Value::String(s)
            if schema["minLength"]
                .as_u64()
                .is_some_and(|min| (s.chars().count() as u64) < min) =>
        {
            Some(if s.is_empty() {
                "This is empty. Write something.".into()
            } else {
                format!("Use at least {} letters.", schema["minLength"])
            })
        }
        Value::String(s)
            if schema["maxLength"]
                .as_u64()
                .is_some_and(|max| s.chars().count() as u64 > max) =>
        {
            Some(format!("Use at most {} letters.", schema["maxLength"]))
        }
        Value::String(s) if rich(schema, path) => Template::parse(s)
            .err()
            .map(|error| super::refusal::words(&error.to_string())),
        _ => None,
    };
    if let Some(problem) = error {
        errors.insert(path.to_owned(), problem);
    }
}

fn counted(value: &Value, shift: i64) -> Value {
    value
        .as_i64()
        .map_or_else(|| value.clone(), |n| json!(n + shift))
}

pub(super) fn validate(def: &Definition, value: &Value) -> Errors {
    let mut errors = Errors::new();
    let root = &def.schema["json_schema"];
    inspect(def, value, root, value, "", &mut errors);
    if let Some(required) = value["locales"]["required"].as_array() {
        for_each_locale(value, "", required, &mut errors);
    }
    errors
}

fn for_each_locale(value: &Value, path: &str, required: &[Value], errors: &mut Errors) {
    if let Some(map) = value.as_object() {
        if let Some(translations) = value["translations"].as_object() {
            for locale in required.iter().filter_map(Value::as_str) {
                if !translations.contains_key(locale) {
                    errors.insert(
                        child(path, "translations"),
                        format!(
                            "Write this text in {}.",
                            super::controls::text::language_name(locale)
                        ),
                    );
                }
            }
        }
        for (key, field) in map {
            for_each_locale(field, &child(path, key), required, errors);
        }
    } else if let Some(items) = value.as_array() {
        for (i, item) in items.iter().enumerate() {
            for_each_locale(item, &format!("{path}/{i}"), required, errors);
        }
    }
}

fn preview(source: &str) -> Element {
    let Ok(template) = Template::parse(source) else {
        return rsx! {};
    };
    let samples = template
        .placeholders()
        .map(|(name, kind)| {
            (
                name.to_owned(),
                match kind {
                    Kind::Text => Binding::Text(format!("[{name}]")),
                    Kind::Int => Binding::Int(1),
                    Kind::Bool => Binding::Bool(true),
                },
            )
        })
        .collect();
    match template.render(&samples) {
        Ok(rendered) => super::super::review::rich(&rendered.component),
        Err(error) => rsx! { p { class: "ui-field-error", "{error}" } },
    }
}

#[component]
fn RichText(
    id: String,
    label: String,
    value: String,
    error: Option<String>,
    on_edit: EventHandler<String>,
) -> Element {
    // These are template tags. Markdown shortcuts would change the stored value.
    let actions = [
        ("Bold", "bold", "bold", ToolbarPriority::Primary),
        ("Italic", "italic", "italic", ToolbarPriority::Secondary),
        ("Gold", "color:gold", "color", ToolbarPriority::Secondary),
        (
            "Help link",
            "click:help",
            "click",
            ToolbarPriority::Secondary,
        ),
    ]
    .into_iter()
    .map(|(caption, open, close, priority)| {
        let old = value.clone();
        ToolbarAction::new(caption, priority, move || {
            on_edit.call(format!("<{open}>{old}</{close}>"));
        })
    })
    .collect();
    rsx! {
        div { class: "k-stack",
            Toolbar { label: "Format {label}", actions }
            TextField { id, label: label.clone(), value: value.clone(), error, kind: TextKind::Multiline,
                hint: "Formatting applies to the whole text. You can also edit the tags.", on_edit }
            if !value.is_empty() { div { aria_label: "Formatted sample", {preview(&value)} } }
        }
    }
}

/// An `AssetRef` binding: exactly a path and a hash.
fn asset_ref(node: &Value) -> bool {
    node["properties"]
        .as_object()
        .is_some_and(|p| p.len() == 2 && p.contains_key("path") && p.contains_key("hash"))
}

/// Schema descriptions come from Rust doc comments. Show authors only what
/// helps them: replace known internal notes and drop sentences about code.
pub(super) fn author_help(description: &str) -> Option<String> {
    if description.starts_with("Namespaced identifier")
        || description.contains("No implicit namespace")
    {
        return Some("A namespaced name such as mynetwork:lantern. Use lowercase letters, digits, dots, dashes and underscores.".into());
    }
    if description.contains("BLAKE3") {
        return Some("Filled in when you choose a file from the asset library.".into());
    }
    let kept: Vec<&str> = description
        .split_inclusive(". ")
        .filter(|sentence| {
            ![
                "crate",
                "serde",
                "Rust",
                "wire",
                "struct",
                "enum",
                "JSON Pointer",
                // Links between the parts of the program.
                "::",
                "[",
                "Zero-based",
            ]
            .iter()
            .any(|word| sentence.contains(word))
        })
        .collect();
    let text = kept.concat().replace('`', "").trim().to_owned();
    (!text.is_empty()).then_some(text)
}

#[derive(Clone, PartialEq)]
pub(super) struct Form {
    pub def: Rc<Definition>,
    pub body: Signal<Body>,
    pub errors: Rc<Errors>,
    /// Drag handles are not disabled by a surrounding fieldset.
    pub writable: bool,
    /// The form behind the technical details of a kind with an editor. Its
    /// controls stand beside those of the editor, so they need other IDs.
    pub raw: bool,
}

impl Form {
    /// The ID of the control for a place. Tests and labels rely on it.
    pub(super) fn id(&self, path: &str) -> String {
        let id = field_id(path);
        if self.raw {
            id.replacen("kr-value", "kr-raw", 1)
        } else {
            id
        }
    }
}

#[component]
fn MapAdd(form: Form, path: String, id: String, node: Value) -> Element {
    let mut name = use_signal(String::new);
    let mut body = form.body;
    let duplicate = body
        .read()
        .payload
        .pointer(&path)
        .is_some_and(|map| map.get(name()).is_some());
    let locale = path.ends_with("/translations");
    rsx! {
        div { class: "k-grid",
            TextField { id: "{id}-key", label: if locale { "Language code" } else { "Name of a new one" },
                value: name(), placeholder: if locale { "de" } else { "name" },
                error: duplicate.then(|| "This name is there already.".to_owned()),
                on_edit: move |s| name.set(s) }
            div { class: "ui-row",
                Button { label: if locale { "Add translation" } else { "Add" }, size: ControlSize::Small,
                    disabled: name().trim().is_empty() || duplicate, on_press: move |_| {
                        let value = seed(&form.def.schema, &node, &child(&path, &name()));
                        body.write().add(&child(&path, &name()), value);
                        name.set(String::new());
                    }
                }
            }
        }
    }
}

fn field_id(path: &str) -> String {
    let mut result = String::from("kr-value");
    for byte in path.bytes() {
        use std::fmt::Write;
        let _ = write!(&mut result, "{byte:02x}");
    }
    result
}

fn caption(name: &str) -> String {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => format!(
            "{}{}",
            first.to_uppercase(),
            chars.as_str().replace('_', " ")
        ),
        None => "Value".into(),
    }
}

/// What one thing of a list is called. Nobody calls it "Item 1".
fn singular(path: &str) -> String {
    let name = path
        .rsplit('/')
        .find(|part| part.parse::<usize>().is_err())
        .unwrap_or_default();
    match name {
        "lore" => return "line".into(),
        "display_name" => return "part".into(),
        "entries" => return "thing".into(),
        "required" => return "language".into(),
        "dialogue" => return "step".into(),
        "position" => return "number".into(),
        _ => {}
    }
    let name = name.replace('_', " ");
    if let Some(stem) = name.strip_suffix("ies") {
        format!("{stem}y")
    } else if ["ches", "shes", "sses", "xes"]
        .iter()
        .any(|end| name.ends_with(end))
    {
        name[..name.len() - 2].to_owned()
    } else {
        match name.strip_suffix('s') {
            Some(stem) if !stem.ends_with('s') && !stem.is_empty() => stem.to_owned(),
            _ if name.is_empty() => "part".into(),
            _ => name,
        }
    }
}

/// "Page 1: Games", from the name or the first text of the thing.
fn row_label(path: &str, index: usize, row: &Value) -> String {
    let words = ["name", "title", "label", "text", "id"]
        .iter()
        .find_map(|name| {
            row[*name]["packaged"]
                .as_str()
                .or_else(|| row[*name].as_str().filter(|_| *name != "id"))
        })
        .or_else(|| row["packaged"].as_str())
        .filter(|words| !words.is_empty())
        .map(super::controls::text::plain);
    let name = format!("{} {}", caption(&singular(path)), index + 1);
    match words {
        Some(words) => format!("{name}: {words}"),
        None => name,
    }
}

/// Where something is, in words: "Page 1, slot 3, item". Languages and other
/// parts that only the document has are left out.
pub(super) fn place(schema: &str, path: &str, payload: &Value) -> String {
    if let Some(words) = super::kinds::find(schema).and_then(|kind| (kind.name)(payload, path)) {
        return words;
    }
    let parts = path
        .split('/')
        .skip(1)
        .map(|part| part.replace("~1", "/").replace("~0", "~"))
        .collect::<Vec<_>>();
    let mut words = Vec::new();
    let mut skip = false;
    for (at, part) in parts.iter().enumerate() {
        if std::mem::take(&mut skip) || part.parse::<usize>().is_ok() {
            continue;
        }
        if part == "translations" {
            skip = true;
        } else if let Some(index) = parts
            .get(at + 1)
            .and_then(|next| next.parse::<usize>().ok())
        {
            words.push(format!("{} {}", singular(part), index + 1));
        } else if !matches!(part.as_str(), "packaged" | "hash" | "path" | "kind") {
            words.push(field_label("", &words_of(part)).to_lowercase());
        }
    }
    caption_or_empty(&words.join(", "))
}

fn words_of(name: &str) -> String {
    name.rsplit(':').next().unwrap_or(name).to_owned()
}

fn caption_or_empty(name: &str) -> String {
    if name.is_empty() {
        String::new()
    } else {
        caption(name)
    }
}

/// Keep the data and the schema intact. Group only controls a person sees.
/// A required option, or one with a problem, always stays in reach.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Group {
    Plain,
    Looks,
    Name,
    Behavior,
    Origin,
    More,
}

impl Group {
    fn title(self) -> &'static str {
        match self {
            Self::Plain => "",
            Self::Looks => "Looks",
            Self::Name => "Name and description",
            Self::Behavior => "What it does",
            Self::Origin => "Where it comes from",
            Self::More => "More options",
        }
    }

    fn for_field(path: &str, name: &str, required: bool, present: bool) -> Self {
        if !path.is_empty() {
            if !required
                && !present
                && !path.ends_with("/translations")
                && !matches!(
                    name,
                    "max_stack_size" | "rarity" | "durability" | "model" | "color"
                )
            {
                return Self::More;
            }
            return Self::Plain;
        }
        match name {
            "translations" | "components" if !required && !present => Self::More,
            "material" | "model" | "shape" | "textures" | "display" | "skin" | "icon"
            | "animations" | "glyphs" | "color" | "background" | "font" | "image" => Self::Looks,
            "display_name" | "name" | "description" | "lore" | "title" | "text" | "lines"
            | "translations" | "locales" | "header" | "footer" | "message" => Self::Name,
            "item" | "source" | "spawn_rules" | "drops" | "files" | "sounds" | "asset" => {
                Self::Origin
            }
            "tags" | "permission" | "fallback" | "variants" | "properties" | "orientation"
            | "rotation"
                if !required =>
            {
                Self::More
            }
            "components" | "stats" | "goals" | "hardness" | "events" | "actions" | "slots"
            | "tracks" | "pages" | "collision" | "hitboxes" | "light" => Self::Behavior,
            _ if !required && !present => Self::More,
            _ => Self::Behavior,
        }
    }
}

fn field_label(path: &str, name: &str) -> String {
    if path.ends_with("/translations") {
        return name.into();
    }
    match name {
        "lore" => "Description".into(),
        "components" => "Item properties".into(),
        "material" => "Base item".into(),
        "max_stack_size" => "Stack limit".into(),
        "carrier" => "Base block".into(),
        _ => caption(name),
    }
}

/// The type's own word for a field, or the editor's.
fn label_in(form: &Form, node: &Value, path: &str, name: &str) -> String {
    wording::title(&form.def.schema["json_schema"], property(node, name))
        .unwrap_or_else(|| field_label(path, name))
}

fn property_control(form: &Form, node: &Value, path: &str, value: &Value, name: &str) -> Element {
    let mut body = form.body;
    let key = child(path, name);
    let label = label_in(form, node, path, name);
    let required = required(node, name);
    let schema = property(node, name);
    let present = value.get(name).is_some_and(|v| !v.is_null());
    let item = form.def.id() == "atoll.item";
    let compact = item && present && !required;
    let label = if required || item || path.ends_with("/translations") {
        label
    } else {
        format!("{label} (optional)")
    };
    let action = if path.ends_with("/translations") {
        name.to_owned()
    } else {
        label_in(form, node, path, name).to_lowercase()
    };
    rsx! {
        div { class: if compact { "ce-removable" } else { "kr-stack" },
            if present {
                div { class: "kr-stack",
                    Node { form: form.clone(), node: schema.clone(), path: key.clone(), label, required }
                }
                if !required {
                    div { class: "ui-row",
                        Button { id:format!("{}-remove",form.id(&key)), label: "Remove {action}", variant: ButtonVariant::Quiet, size: ControlSize::Small,
                            icon:compact.then_some(Glyph::Close), icon_only:compact,
                            on_press: {
                                let path = path.to_owned();
                                let name = name.to_owned();
                                move |_| {
                                    let mut body = body.write();
                                    if compact && path=="/components" && body.payload["components"].as_object().is_some_and(|fields|fields.len()==1) {
                                        body.remove("","components");
                                    } else {
                                        body.remove(&path,&name);
                                    }
                                }
                            }
                        }
                    }
                }
            } else {
                div { class: "ui-row",
                    Button { id: format!("{}-add", form.id(&key)), label: "Add {action}", size: ControlSize::Small,
                        on_press: {
                            let initial = seed(&form.def.schema,schema,&key);
                            let key = key.clone();
                            move |_| body.write().add(&key,initial.clone())
                        }
                    }
                    if let Some(error) = form.errors.get(&key) { span { class: "ui-field-error", "{error}" } }
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Property<'a> {
    node: &'a Value,
    path: &'a str,
    value: &'a Value,
    name: &'a str,
}

impl Property<'_> {
    fn key(self) -> String {
        child(self.path, self.name)
    }
}

fn properties<'a>(
    node: &'a Value,
    path: &'a str,
    value: &'a Value,
) -> impl Iterator<Item = Property<'a>> {
    node["properties"]
        .as_object()
        .into_iter()
        .flat_map(|map| map.keys())
        .chain(value.as_object().into_iter().flat_map(|map| map.keys()))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(move |name| Property {
            node,
            path,
            value,
            name,
        })
}

fn add_fields(form: &Form, path: &str, mut fields: Vec<Property<'_>>) -> Element {
    if fields.is_empty() {
        return rsx! {};
    }
    let first = ["model", "lore", "durability", "max_stack_size", "rarity"];
    fields.sort_by_key(|field| {
        first
            .iter()
            .position(|name| *name == field.name)
            .unwrap_or(first.len())
    });
    let mut body = form.body;
    let mut initial = BTreeMap::new();
    let mut choices = Vec::new();
    for field in fields {
        let key = field.key();
        let value = match key.as_str() {
            "/lore" => json!([[{"text":""}]]),
            _ => seed(&form.def.schema, property(field.node, field.name), &key),
        };
        let label = label_in(form, field.node, field.path, field.name);
        choices.push(MenuItem::new(&key, label));
        initial.insert(key, value);
    }
    let id = if path.is_empty() {
        (if form.raw { "kr-raw-add" } else { "kr-add" }).to_owned()
    } else {
        format!("{}-options", form.id(path))
    };
    rsx! {
        div { class:"ui-row",
            DropdownMenu { id, label:"Add…", icon:Glyph::Plus, items:choices,
                on_select:move |key:String| {
                    if let Some(value) = initial.get(&key) { body.write().add(&key,value.clone()); }
                }
            }
        }
    }
}

#[component]
fn ObjectFields(form: Form, node: Value, path: String, value: Value, tagged: bool) -> Element {
    let item = form.def.schema["id"] == "atoll.item";
    let parts = &value["components"];
    let components = resolve(
        &form.def.schema["json_schema"],
        property(&node, "components"),
        parts,
    )
    .0;
    let flatten = item
        && path.is_empty()
        && components["properties"].is_object()
        && (parts.is_object() || parts.is_null());
    let mut sections = BTreeMap::<Group, Vec<Property<'_>>>::new();
    let mut missing = Vec::new();
    let fields = properties(&node, &path, &value)
        .filter(|field| !(tagged && field.name == "kind" || flatten && field.name == "components"))
        .chain(
            flatten
                .then(|| properties(components, "/components", parts))
                .into_iter()
                .flatten(),
        );
    for field in fields {
        if field.name == "id"
            && property(field.node, field.name)["x-atoll-editor"] == "row-id"
            && !form.errors.contains_key(&field.key())
        {
            continue;
        }
        let present = !field.value[field.name].is_null();
        let required = required(field.node, field.name);
        if item && !present && !required && !form.errors.contains_key(&field.key()) {
            missing.push(field);
            continue;
        }
        let mut group = Group::for_field(field.path, field.name, required, present);
        if item && (group == Group::More || field.path == "/components") {
            group = if path.is_empty() {
                Group::Behavior
            } else {
                Group::Plain
            };
        }
        if wording::place(field.node, field.name).is_some() {
            group = Group::Plain;
        }
        sections.entry(group).or_default().push(field);
    }
    for fields in sections.values_mut() {
        fields.sort_by_key(|field| wording::place(field.node, field.name));
    }
    rsx! {
        if flatten && let Some(error) = form.errors.get("/components") {
            span { class:"ui-field-error", "{error}" }
        }
        for (group, fields) in sections {
            {
                let title = group.title();
                let controls = rsx! {
                    div { class:"k-stack",
                        for field in &fields {
                            div { key:"{field.key()}", {property_control(&form,field.node,field.path,field.value,field.name)} }
                        }
                    }
                };
                match group {
                    Group::Plain => controls,
                    Group::More => {
                        let problems = fields.iter().any(|field| {
                            let key = field.key();
                            form.errors.keys().any(|p| p == &key || p.strip_prefix(&key).is_some_and(|s| s.starts_with('/')))
                        });
                        rsx! {
                            details { class:"ui-disclosure", open:problems,
                                summary { "{title}" }
                                {controls}
                            }
                        }
                    }
                    _ => rsx! {
                        section { class:"ce-section k-stack",
                            h3 { "{title}" }
                            if item && !form.raw && group==Group::Looks && path.is_empty() {
                                super::picture::Choices { body:form.body }
                            }
                            {controls}
                        }
                    },
                }
            }
        }
        {add_fields(&form,&path,missing)}
        if item && path.is_empty() {
            ItemFormatting { form:form.clone(), node:node.clone(), value:value.clone() }
        }
        if node["additionalProperties"].is_object() || node["additionalProperties"] == true {
            MapAdd { form: form.clone(), path: path.clone(), id: form.id(&path), node: node["additionalProperties"].clone() }
        }
    }
}

// A single literal stays a text field. Editing it must leave the span's
// styling intact. Longer or translated text keeps the full list editor.
fn literal(path: &str, value: &Value) -> Option<&'static str> {
    let line = match path {
        "/display_name" => value,
        "/lore" if value.as_array()?.len() == 1 => &value[0],
        _ => return None,
    };
    (line.as_array()?.len() == 1 && line[0]["text"].is_string()).then_some(if path == "/lore" {
        "/lore/0/0/text"
    } else {
        "/display_name/0/text"
    })
}

#[component]
fn ItemFormatting(form: Form, node: Value, value: Value) -> Element {
    let mut showing = use_signal(|| false);
    let paths = ["/display_name", "/lore"]
        .into_iter()
        .filter(|path| literal(path, &value[&path[1..]]).is_some())
        .collect::<Vec<_>>();
    if paths.is_empty() {
        return rsx! {};
    }
    let errors = paths.iter().any(|path| {
        form.errors.keys().any(|key| {
            key.starts_with(&format!("{path}/"))
                && Some(key.as_str()) != literal(path, &value[&path[1..]])
        })
    });
    let open = showing() || errors;
    rsx! {
        details { class:"ui-disclosure", open,
            summary { id:if form.raw { "kr-raw-format" } else { "kr-format" }, onclick:move |event| {event.prevent_default(); showing.toggle();}, "More options" }
            if open {
                div { class:"k-stack",
                    for path in paths {
                        {
                            let name = &path[1..];
                            let field = resolve(&form.def.schema["json_schema"],property(&node,name),&value[name]).0;
                            rsx! {
                                Fieldset { legend: if name=="lore" { "Description lines and formatting" } else { "Name colors and formatting" },
                                    ListFields { form:form.clone(), node:field.clone(), path, items:value[name].as_array().cloned().unwrap_or_default() }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn ListFields(form: Form, node: Value, path: String, items: Vec<Value>) -> Element {
    let mut body = form.body;
    let full = node["maxItems"]
        .as_u64()
        .is_some_and(|n| items.len() as u64 >= n);
    let minimum = node["minItems"].as_u64().unwrap_or_default() as usize;
    let names = items
        .iter()
        .enumerate()
        .map(|(i, row)| {
            let name = row_label(&path, i, row);
            let root = &form.def.schema["json_schema"];
            match wording::of_row(root, item(&node, i), row) {
                Some(shape) if !name.contains(':') => format!("{name}: {shape}"),
                _ => name,
            }
        })
        .collect::<Vec<_>>();
    let row = {
        let form = form.clone();
        let names = names.clone();
        let path = path.clone();
        let node = node.clone();
        use_callback(move |index: usize| {
            rsx! {
                Node { form:form.clone(), node:item(&node,index).clone(), path:"{path}/{index}",
                    label:names.get(index).cloned().unwrap_or_default(), required:true }
            }
        })
    };
    let copy = {
        let path = path.clone();
        let node = node.clone();
        let def = form.def.clone();
        use_callback(move |index| body.write().copy_row(&path, index, &def.schema, &node))
    };
    rsx! {
        super::controls::Rows { form:form.clone(), path:path.clone(), names, row, least:minimum,
            on_copy: (!full && form.writable && super::kinds::find(form.def.id()).is_none()).then_some(copy) }
        if !full {
            div { class: "ui-row",
                Button { id:format!("{}-add-row",form.id(&path)), label: "Add {singular(&path)}", size: ControlSize::Small,
                    on_press: move |_| {
                        let mut list = items.clone();
                        let at = format!("{path}/{}", list.len());
                        let next = if path == "/lore" && form.def.schema["id"] == "atoll.item" {
                            json!([{"text":""}])
                        } else {
                            initial_row(&form.def.schema, item(&node, list.len()), &at, 0, &mut 1024)
                        };
                        let mut body = body.write();
                        list.push(next.clone());
                        body.set(&path,Value::Array(list));
                        body.remember_empty(&at, &next);
                    }
                }
            }
        }
    }
}

// A short list of starting shapes. Keep the text control available for every
// other item supported by the content profile, including existing selections.
const BASE_ITEMS: &[(&str, &str)] = &[
    ("minecraft:paper", "Paper"),
    ("minecraft:iron_sword", "Iron sword"),
    ("minecraft:diamond_sword", "Diamond sword"),
    ("minecraft:bow", "Bow"),
    ("minecraft:trident", "Trident"),
    ("minecraft:iron_pickaxe", "Iron pickaxe"),
    ("minecraft:shield", "Shield"),
    ("minecraft:compass", "Compass"),
    ("minecraft:book", "Book"),
    ("minecraft:apple", "Apple"),
];

#[component]
fn BaseItem(
    id: String,
    kind_id: String,
    value: String,
    error: Option<String>,
    mut body: Signal<Body>,
) -> Element {
    let mut custom = use_signal(|| false);
    let other = custom() || !BASE_ITEMS.iter().any(|(key, _)| *key == value);
    let options = BASE_ITEMS
        .iter()
        .map(|(key, name)| Choice::new(*key, *name))
        .chain([Choice::new("other", "Other item…")])
        .collect::<Vec<_>>();
    rsx! {
        div { class:"kr-stack",
            Select { id:kind_id, label:"Base item", options,
                value:if other { "other".to_owned() } else { value.clone() },
                error:if other { None } else { error.clone() },
                on_select:move |key:String| {
                    custom.set(key == "other");
                    if key != "other" {
                        body.write().set("/material", Value::String(key));
                    }
                } }
            if other {
                TextField { id, label:"Item key", value, error,
                    hint:"Use the full item key, such as minecraft:golden_axe.",
                    on_edit:move |key|body.write().set("/material", Value::String(key)) }
            }
        }
    }
}

fn guidance(path: &str) -> Option<String> {
    Some(
        match path {
            "/carrier" => {
                "The block the game uses to show your design. It stays the same after you publish."
            }
            "/hardness" => "A higher number takes longer to mine. Use zero to break it instantly.",
            "/collision" => "Choose how much space this block takes up when players walk into it.",
            "/item" => "Choose the item players use to place this in the world.",
            "/permission" => "Only players with this permission can use it.",
            "/components/durability" => "How much damage the item can take before it breaks.",
            "/components/max_stack_size" => "How many fit in one inventory slot.",
            _ => return None,
        }
        .into(),
    )
}

fn scalar_name(name: &str) -> &'static str {
    match name {
        "integer" | "number" => "A number",
        "boolean" => "Yes or no",
        _ => "A word",
    }
}

#[component]
pub(super) fn Node(
    form: Form,
    node: Value,
    path: String,
    label: String,
    required: bool,
) -> Element {
    let variants = scalar_kinds(&form.def.schema["json_schema"], &node);
    let hint = &form.def.schema["editor"]["fields"][&path];
    let label = hint["label"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(&label)
        .to_owned();
    let id = form.id(&path);
    let mut body = form.body;
    let value = body
        .read()
        .payload
        .pointer(&path)
        .cloned()
        .unwrap_or_default();
    let shift = i64::from(zero_based(&node));
    let (node, branches) = resolve(&form.def.schema["json_schema"], &node, &value);
    let shift = shift.max(i64::from(zero_based(node)));
    let error = form.errors.get(&path).cloned();
    if path == "/material" && form.def.schema["id"] == "atoll.item" {
        return rsx! { BaseItem { id, kind_id:if form.raw { "kr-raw-base-kind" } else { "kr-base-kind" }, value:text(&value), error, body } };
    }
    let help = hint["hint"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| guidance(&path))
        .or_else(|| node["description"].as_str().and_then(author_help))
        .filter(|text| !text.to_lowercase().contains("schema"))
        .or_else(|| (shift > 0).then(|| "Counted from 1.".to_owned()));
    let set = {
        let path = path.clone();
        move |value| body.write().set(&path, value)
    };
    if asset_ref(node) {
        let family = form.def.schema["id"].as_str().unwrap_or_default();
        let texture = match family {
            "atoll.item" => "item",
            "atoll.block" => "block",
            _ => "",
        };
        return rsx! {
            crate::library::AssetField { id, label,
                field: path.clone(), value, error, texture,
                on_select: { let mut set = set; move |binding| set(binding) } }
        };
    }
    if let Some(items) = value.as_array() {
        if form.def.schema["id"] == "atoll.item"
            && let Some(text_path) = literal(&path, &value)
        {
            let problem = form.errors.get(text_path).cloned().or(error);
            let empty =
                path == "/lore" && body.read().payload.pointer(text_path) == Some(&json!(""));
            return rsx! {
                TextField { id, label:if path=="/lore" { "Description" } else { "Name" },
                    value:body.read().payload.pointer(text_path).map(text).unwrap_or_default(), error:problem,
                    hint:empty.then(|| "Enter a description.".to_owned()),
                    on_edit: move |name| body.write().set(text_path,Value::String(name)) }
            };
        }
        if path == "/display_name"
            && items.len() == 1
            && let Some(name) = items[0]["text"].as_str()
        {
            let text_path = format!("{path}/0/text");
            let problem = form.errors.get(&text_path).cloned().or(error);
            return rsx! {
                TextField { id, label:"Name", value:name.to_owned(), error:problem,
                    on_edit: move |name| body.write().set(&text_path,Value::String(name)) }
                details { class:"ui-disclosure", open: form.errors.keys().any(|key|key.starts_with("/display_name/")),
                    summary { "Colors and formatting" }
                    ListFields { form: form.clone(), node: node.clone(), path, items: items.clone() }
                }
            };
        }
        return rsx! {
            Fieldset { legend: "{label} · {items.len()}",
                if let Some(error) = error { span { class: "ui-field-error", "{error}" } }
                ListFields { form: form.clone(), node: node.clone(), path, items: items.clone() }
            }
        };
    }
    if value.is_object() {
        if path.is_empty() && branches.is_none() {
            return rsx! {
                if let Some(error) = error { span { class: "ui-field-error", "{error}" } }
                ObjectFields { form:form.clone(), node:node.clone(), path, value, tagged:false }
            };
        }
        return rsx! {
            Fieldset { legend: label,
                if let Some(error) = error { span { class: "ui-field-error", "{error}" } }
                if let Some(branches) = branches {
                    Select {
                        id: form.id(&child(&path,"kind")), label: wording::question(branches).unwrap_or("Kind"),
                        value: value["kind"].as_str().unwrap_or_default().to_owned(),
                        options: branches.iter().filter_map(|own| {
                            let name = tag(own)?;
                            Some(Choice::new(name, wording::shape(own).map_or_else(|| caption(name), str::to_owned)))
                        }).collect::<Vec<_>>(),
                        error: form.errors.get(&child(&path,"kind")).cloned(),
                        on_select: {
                            let mut set = set;
                            let def = form.def.clone();
                            let choices = branches.to_vec();
                            let path = path.clone();
                            let previous = value["id"].clone();
                            move |name: String| {
                                if let Some(branch) = choices.iter().find(|branch| tag(branch) == Some(name.as_str())) {
                                    let mut next = seed(&def.schema, branch, &path);
                                    if next["id"] == "" && previous.is_string()
                                        && row_identity(&def.schema, branch, &path)
                                    {
                                        next["id"] = previous.clone();
                                    }
                                    set(next);
                                }
                            }
                        }
                    }
                }
                ObjectFields { form: form.clone(), node: node.clone(), path, value, tagged: branches.is_some() }
            }
        };
    }
    if let Some(target) = reference(&form.def, &body.read().payload, &path) {
        return rsx! {
            super::controls::picker::EntryPicker { form:form.clone(), path, family:target, label, hint:help }
        };
    }
    if variants.len() > 1 {
        let selected = match &value {
            Value::Bool(_) => "boolean",
            Value::Number(_) if variants.contains(&"integer") => "integer",
            Value::Number(_) => "number",
            _ => "string",
        };
        let options = variants
            .into_iter()
            .map(|name| Choice::new(name, scalar_name(name)))
            .collect::<Vec<_>>();
        let description = if shift > 0 && selected == "integer" {
            "Zero-based."
        } else {
            ""
        };
        return rsx! {
            div { class: "k-grid",
                Select { id: "{id}-kind", label: "{label}: what it is", value: selected, options,
                    on_select: {
                        let mut set = set;
                        move |ty: String| set(match ty.as_str() {
                            "integer" | "number" => json!(0),
                            "boolean" => json!(false),
                            _ => json!(""),
                        })
                    }
                }
                Node { form:form.clone(), node:json!({"type":selected,"description":description}), path, label, required }
            }
        };
    }
    if let Some(items) = node["enum"].as_array() {
        let choices = items
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let name = wording::value(node, v).unwrap_or_else(|| display(v));
                Choice::new(i.to_string(), name)
            })
            .collect::<Vec<_>>();
        let current = items
            .iter()
            .position(|v| v == &value)
            .map(|i| i.to_string())
            .unwrap_or_default();
        let items = items.clone();
        return rsx! {
            Select { id, label, value:current, options: choices, error, hint: help,
                on_select: {
                    let mut set = set;
                    move |s: String| { if let Some(v) = s.parse::<usize>().ok().and_then(|i| items.get(i)) { set(v.clone()); } }
                }
            }
        };
    }
    if kind(node) == "boolean" {
        return rsx! {
            div { class: "ui-row",
                Toggle { label, pressed: value == true, on_toggle: { let mut set = set; move |b| set(Value::Bool(b)) } }
                if let Some(error) = error { span { class: "ui-field-error", "{error}" } }
            }
        };
    }
    if rich(node, &path) {
        return rsx! { RichText { id, label, value: text(&value), error,
        on_edit: { let mut set = set; move |s| set(Value::String(s)) } } };
    }
    let numeric = matches!(kind(node), "integer" | "number");
    let help = if value == "" && error.is_none() {
        Some(format!(
            "Enter a value for {}.",
            label.trim_end_matches(" (optional)").to_lowercase()
        ))
    } else {
        help
    };
    rsx! {
        TextField { id, label, value:display(&if numeric { counted(&value, shift) } else { value.clone() }), error, hint:help,
            kind: if numeric { TextKind::Number } else { TextKind::Text },
            on_edit: {
                let mut set = set;
                move |s: String| {
                    let value = if numeric { s.parse::<serde_json::Number>().map(|n| counted(&Value::Number(n), -shift)).unwrap_or(Value::String(s)) } else { Value::String(s) };
                    set(value);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn use_picker_data() {
        use super::super::controls::{Changes, Faces};
        let faces = use_signal(BTreeMap::new);
        let draft = use_signal(String::new);
        use_context_provider(|| Faces(faces, Signal::new(Default::default())));
        use_context_provider(|| Changes(draft));
    }

    fn repeated() -> Definition {
        Definition {
            schema: json!({"id":"game.trail", "json_schema":{
                "type":"object","required":["steps"],
                "properties":{"steps":{"type":"array","minItems":2,"maxItems":3,
                    "items":{"type":"object","additionalProperties":false,
                        "required":["id","map"],"properties":{
                            "id":{"type":"string","pattern":"^[a-z][a-z0-9_]{0,47}$"},
                            "map":{"type":"string"}, "place":{"type":"string"}
                        }}
                }}
            },"references":{"/steps/*/map":"atoll.map","/steps/*/place":"game.place"}}),
            targets: BTreeMap::from([
                (
                    "atoll.map".into(),
                    vec![Choice::new("one", "Cove"), Choice::new("two", "Harbor")],
                ),
                ("game.place".into(), vec![Choice::new("marker", "Gate")]),
            ]),
            ..Definition::default()
        }
    }

    #[test]
    fn rows_keep_their_own_ids_and_report_every_bad_choice_after_reordering() {
        let def = repeated();
        let mut payload = seed(&def.schema, &def.schema["json_schema"], "");
        let first = payload["steps"][0]["id"].clone();
        assert_ne!(first, payload["steps"][1]["id"]);
        let id = first.as_str().unwrap();
        assert!(id.starts_with("row_") && id.len() <= 48);
        assert!(
            id.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        );
        payload["steps"][0]["map"] = json!("one");
        payload["steps"][0]["place"] = json!("marker");
        payload["steps"][1]["map"] = json!("two");
        let mut body = Body::new(payload.clone());
        body.move_row("/steps", 0, Some(1));
        assert_eq!(body.document()["steps"][1]["id"], first);
        assert!(validate(&def, &body.document()).is_empty());
        body.step(false);
        assert_eq!(body.document(), payload);
        body.step(true);
        body.set("/steps/0/map", json!("marker"));
        body.set("/steps/1/place", json!("two"));
        let errors = validate(&def, &body.document());
        assert_eq!(errors.len(), 2);
        let message = reference_summary(&def, &errors, &body.document()).unwrap();
        assert!(
            message.contains("Step 1, the map") && message.contains("Step 2, the place"),
            "{message}"
        );
        body.set("/steps/0/id", first);
        assert!(validate(&def, &body.document()).contains_key("/steps/1/id"));
    }

    #[test]
    fn untouched_pickers_stay_with_their_row_through_move_and_undo() {
        let payload = json!({"steps":[{"id":"a/b","map":"one"},{"id":"~","map":"two","place":""}]});
        let mut body = Body::new(payload.clone());
        body.add("/steps/0/place", json!(""));
        assert_eq!(body.document(), payload);
        body.move_row("/steps", 0, Some(1));
        assert_eq!(
            body.document(),
            json!({"steps":[payload["steps"][1],payload["steps"][0]]})
        );
        body.step(false);
        assert_eq!(body.document(), payload);
        body.step(true);
        body.set("/steps/1/place", json!("gate"));
        assert_eq!(body.document()["steps"][1]["place"], "gate");
    }

    #[test]
    fn copied_rows_get_fresh_keys_and_keep_nested_pending_fields() {
        let def = repeated();
        let list = &def.schema["json_schema"]["properties"]["steps"];
        let mut body = Body::new(json!({"steps":[{"id":"one","map":"two","nested":[{}]}]}));
        body.add("/steps/0/nested/0/optional", json!(""));
        body.copy_row("/steps", 0, &def.schema, list);
        let copy = body.row_key("/steps/1/nested", 0);
        assert_ne!(body.row_key("/steps/0/nested", 0), copy);
        assert_ne!(body.document()["steps"][1]["id"], "one");
        body.move_row("/steps", 0, None);
        assert_eq!(body.row_key("/steps/0/nested", 0), copy);
        assert_eq!(body.document()["steps"][0]["nested"], json!([{}]));
    }

    #[test]
    fn equal_reference_rows_keep_explicit_empty_fields_on_copy_move_remove_and_undo() {
        let mut def = repeated();
        def.schema["references"]["/steps/*/id"] = json!("game.place");
        let list = &def.schema["json_schema"]["properties"]["steps"];
        let saved =
            json!({"steps":[{"id":"marker","map":"one","place":""},{"id":"marker","map":"one"}]});
        let mut body = Body::new(saved.clone());
        let first = body.row_key("/steps", 0);
        let second = body.row_key("/steps", 1);
        assert_ne!(first, second);
        body.add("/steps/1/place", json!(""));
        assert_eq!(body.payload["steps"][0], body.payload["steps"][1]);
        assert_eq!(body.document(), saved);
        body.move_row("/steps", 1, Some(0));
        assert_eq!(body.row_key("/steps", 0), second);
        assert_eq!(body.document()["steps"][1], saved["steps"][0]);
        body.copy_row("/steps", 0, &def.schema, list);
        let copy = body.row_key("/steps", 2);
        assert!(copy != first && copy != second);
        assert_eq!(body.document()["steps"][2], saved["steps"][1]);
        body.set("/steps/2/id", json!("elsewhere"));
        body.move_row("/steps", 0, None);
        assert_eq!(body.row_key("/steps", 1), copy);
        assert_eq!(body.document()["steps"][0], saved["steps"][0]);
        body.step(false);
        assert_eq!(body.row_key("/steps", 2), copy);
        body.step(false);
        body.step(false);
        body.step(false);
        assert_eq!(body.document(), saved);
        assert_eq!(body.row_key("/steps", 0), first);
        body.step(true);
        assert_eq!(body.row_key("/steps", 0), second);
        assert!(body.document()["steps"][0].get("place").is_none());
    }

    #[test]
    fn a_referenced_id_is_a_choice_and_closed_rows_do_not_gain_properties() {
        let mut def = repeated();
        def.schema["references"]["/steps/*/id"] = json!("game.place");
        let seed_rows = |def: &Definition| seed(&def.schema, &def.schema["json_schema"], "");
        let value = seed_rows(&def);
        assert_eq!(value["steps"][0]["id"], "");
        assert_eq!(
            reference(&def, &value, "/steps/0/id").as_deref(),
            Some("game.place")
        );
        let row = &mut def.schema["json_schema"]["properties"]["steps"]["items"];
        row["properties"].as_object_mut().unwrap().remove("id");
        row["required"] = json!(["map"]);
        assert_eq!(seed_rows(&def)["steps"][0], json!({"map":""}));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[component]
    fn RepeatedFixture() -> Element {
        use_picker_data();
        let def = Rc::new(repeated());
        let schema = def.schema["json_schema"].clone();
        let body = use_signal(|| {
            Body::new(json!({"steps":[
                {"id":"start","map":"one"}, {"id":"finish","map":"two","place":"marker"}
            ]}))
        });
        let errors = Rc::new(validate(&def, &body.read().payload));
        rsx! { Node { form:Form{def,body,errors,writable:true,raw:false}, node:schema, path:"", label:"Entry", required:true } }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn generated_form_picks_by_family_moves_adds_and_removes_rows() {
        use crate::route_tests::interact;
        let mut dom = VirtualDom::new(RepeatedFixture);
        dom.rebuild_in_place();
        let list = field_id("/steps");
        let html = dioxus::ssr::render(&dom);
        assert!(html.contains("draggable=\"true\"") && html.contains("ce-look"));
        assert!(html.contains("Move Step 1 down"));
        assert!(html.find("Cove").unwrap() < html.find("Harbor").unwrap());
        interact(&mut dom, &format!("{list}-down-0"), None);
        let html = dioxus::ssr::render(&dom);
        assert!(html.find("Harbor").unwrap() < html.find("Cove").unwrap());
        assert!(html.find("Gate").unwrap() < html.find("Cove").unwrap());
        interact(&mut dom, &format!("{list}-add-row"), None);
        let html = dioxus::ssr::render(&dom);
        assert!(html.contains("Step 3") && !html.contains("Add step"));
        let map = field_id("/steps/2/map");
        interact(&mut dom, &map, None);
        interact(&mut dom, &format!("{map}-pick-1"), None);
        assert_eq!(dioxus::ssr::render(&dom).matches("Harbor").count(), 2);
        interact(&mut dom, &format!("{list}-remove-2"), None);
        let html = dioxus::ssr::render(&dom);
        assert!(!html.contains("Step 3") && html.contains("Add step"));
        assert!(!html.contains(&format!("{list}-remove-1")));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_hud_with_a_named_number_keeps_the_whole_form_and_checks_the_right_branch() {
        let schema = atoll_kraken::builtin::BindingCatalog::default()
            .schemas()
            .into_iter()
            .find(|s| s.id == "atoll.hud")
            .unwrap()
            .json_schema;
        let def = Definition {
            schema: json!({"json_schema":schema}),
            ..Definition::default()
        };
        let mut payload =
            json!({"width":182, "elements":[{"parts":[{"kind":"number","value":"coins"}]}]});
        let root = &def.schema["json_schema"];
        assert_eq!(resolve(root, root, &payload).0, root);
        assert!(validate(&def, &payload).is_empty());
        payload["width"] = json!(0);
        assert!(validate(&def, &payload).contains_key("/width"));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_kit_slot_accepts_both_inventory_numbers_and_named_equipment() {
        let schema = atoll_kraken::builtin::BindingCatalog::default()
            .schemas()
            .into_iter()
            .find(|s| s.id == "atoll.kit")
            .unwrap()
            .json_schema;
        let def = Definition {
            schema: json!({"json_schema":schema}),
            ..Definition::default()
        };
        let refused = |slot: &Value| {
            validate(&def, &json!({"entries":[{"slot":slot}]})).contains_key("/entries/0/slot")
        };
        for slot in [json!(0), json!(35), json!("head"), json!("off_hand")] {
            assert!(!refused(&slot), "{slot}");
        }
        // The main hand holds what the chosen hotbar slot holds.
        for slot in [json!(36), json!("main_hand"), json!("unknown")] {
            assert!(refused(&slot), "{slot}");
        }
    }

    #[test]
    fn empty_additions_wait_while_other_edits_save_and_undo() {
        let saved = json!({"name":"Coin","notes":[],"author":""});
        let mut body = Body::new(saved.clone());
        let picker = json!({"path":"","hash":""});
        body.add("/model", picker.clone());
        body.add("/components/food", json!({"target":""}));
        body.add("/friend", json!(""));
        body.set("/notes", json!([""]));
        body.remember_empty("/notes/0", &json!(""));
        assert_eq!(body.document(), saved);
        assert_eq!(body.payload["model"], picker);
        body.set("/name", json!("Lucky coin"));
        let renamed = body.document();
        assert_eq!(renamed, json!({"name":"Lucky coin","notes":[],"author":""}));
        body.set(
            "/model",
            json!({"path":"demo:coin.json","hash":"a".repeat(64)}),
        );
        assert!(body.document().get("model").is_some());
        body.step(false);
        assert_eq!(body.document(), renamed);
        body.step(true);
        assert_eq!(body.document()["model"]["path"], "demo:coin.json");
    }

    #[test]
    fn one_undo_removes_the_first_item_property_and_preserves_a_styled_name() {
        let original = json!({"display_name":[{"text":"Poker","color":"#00aaff"}]});
        let mut body = Body::new(original.clone());
        body.add("/components/durability", json!(120));
        assert_eq!(body.payload["components"], json!({"durability":120}));
        body.step(false);
        assert_eq!(body.payload, original);
        body.step(true);
        assert_eq!(body.payload["components"]["durability"], 120);
        let path = literal("/display_name", &body.payload["display_name"]).unwrap();
        body.set(path, json!("Fire poker"));
        assert_eq!(
            body.payload["display_name"],
            json!([{"text":"Fire poker","color":"#00aaff"}])
        );
        assert!(
            literal(
                "/lore",
                &json!([[{"text":"Line one"}],[{"text":"Line two"}]])
            )
            .is_none()
        );
    }

    fn fixture() -> Definition {
        Definition {
            schema: json!({"json_schema":{
                "type":"object","required":["title","target","count","text"],
                "$defs":{"Count":{"type":"integer","minimum":2}},
                "properties":{
                    "title":{"type":"string","enum":["Day","Night"]},
                    "count":{"$ref":"#/$defs/Count"},
                    "target":{"type":"string"},
                    "text":{"type":"object","properties":{
                        "translations":{"type":"object","additionalProperties":{"type":"string"}},
                        "packaged":{"type":"string"}
                    }}
                }
            },"references":{"/target":"game.quest"}}),
            targets: BTreeMap::from([(
                "game.quest".into(),
                vec![Choice::new("quest", "Tide quest")],
            )]),
            ..Definition::default()
        }
    }

    #[component]
    fn Fixture() -> Element {
        let def = Rc::new(fixture());
        let schema = def.schema["json_schema"].clone();
        let body = use_signal(|| Body::new(seed(&def.schema, &schema, "")));
        use_picker_data();
        let errors = Rc::new(validate(&def, &body.read().payload));
        rsx! { Node { form:Form{def,body,errors,writable:true,raw:false}, node:schema, path:"", label:"Entry", required:true } }
    }

    #[test]
    fn scene_guide_tracks_seed_and_validate_with_their_own_kind()
    -> Result<(), Box<dyn std::error::Error>> {
        let guide = include_str!("../../../../../docs/guide/publish-scene.md");
        let example = guide
            .split_once("## Write the scene")
            .ok_or("scene section")?
            .1
            .split_once("```json")
            .ok_or("example")?
            .1
            .split_once("```")
            .ok_or("end")?
            .0;
        let payload: Value = serde_json::from_str(example)?;
        let def = Definition {
            schema: json!({"json_schema":atoll_content::schemas()["Scene"].as_value()}),
            ..Definition::default()
        };
        let root = &def.schema["json_schema"];
        let track = &root["properties"]["tracks"]["items"];
        let mut body = Body::new(seed(&def.schema, root, ""));
        for (index, row) in payload["tracks"]
            .as_array()
            .ok_or("tracks")?
            .iter()
            .enumerate()
        {
            let path = format!("/tracks/{index}");
            if index != 0 {
                body.payload["tracks"]
                    .as_array_mut()
                    .ok_or("list")?
                    .push(seed(&def.schema, track, &path));
            }
            let (_, choices) = resolve(root, track, &body.payload["tracks"][index]);
            let selected = choices
                .ok_or("kind selector")?
                .iter()
                .find(|branch| tag(branch) == row["kind"].as_str())
                .ok_or("track kind")?;
            body.set(&path, seed(&def.schema, selected, &path));
            let (active, _) = resolve(root, track, &body.payload["tracks"][index]);
            assert_eq!(tag(active), row["kind"].as_str());
            assert_eq!(body.payload["tracks"][index]["kind"], row["kind"]);
            assert!(validate(&def, &body.payload).is_empty());
            body.set(&format!("{path}/cues"), row["cues"].clone());
        }
        body.set("/duration_ticks", payload["duration_ticks"].clone());
        body.set("/cancellation", payload["cancellation"].clone());
        assert_eq!(body.payload, payload);
        assert!(validate(&def, &body.payload).is_empty());
        let scene: atoll_content::Scene = serde_json::from_value(body.payload)?;
        assert!(scene.analyze().1.is_empty());
        let mut bad = payload;
        bad["tracks"][3]["cues"][0]["value"]
            .as_object_mut()
            .ok_or("fade")?
            .remove("stay_ticks");
        assert!(validate(&def, &bad).contains_key("/tracks/3/cues/0/value/stay_ticks"));
        Ok(())
    }

    #[test]
    fn the_form_speaks_like_a_person() {
        assert_eq!(singular("/pages/0/slots"), "slot");
        assert_eq!(singular("/entries"), "thing");
        assert_eq!(singular("/properties"), "property");
        assert_eq!(singular("/hitboxes"), "hitbox");
        let page = json!({"title":{"packaged":"<bold>Games</bold>"}});
        assert_eq!(row_label("/pages", 0, &page), "Page 1: Games");
        assert_eq!(
            place(
                "game.shop",
                "/pages/0/slots/2/label/translations/en",
                &json!({})
            ),
            "Page 1, slot 3, label"
        );
        assert_eq!(place("game.shop", "", &json!({})), "");
        assert_eq!(
            author_help("How far it reaches. See [`Kit::slots`] for more. `0` is off.").as_deref(),
            Some("How far it reaches. 0 is off.")
        );
        let slot =
            json!({"type":"integer","minimum":0,"maximum":53,"description":"Zero-based index."});
        let def = Definition {
            schema: json!({"json_schema":{"type":"object","properties":{"slot":slot}}}),
            ..Definition::default()
        };
        let errors = validate(&def, &json!({"slot":54}));
        assert_eq!(errors["/slot"], "Enter at most 54.");
    }

    #[test]
    fn only_a_place_that_somebody_changed_turns_red() {
        let mut body = Body::new(json!({"click":null,"name":"A"}));
        body.set("/click", json!({"kind":"open_menu","menu":""}));
        assert!(!body.wrong("/click/menu") && !body.wrong("/name"));
        body.set("/click/menu", json!("gone"));
        assert!(body.wrong("/click/menu"));
        body.set("/name", json!(""));
        assert!(body.wrong("/name") && !body.wrong("/names"));
    }

    #[test]
    fn editors_resolve_definitions_and_validate_markup_and_references() {
        let html = dioxus::ssr::render_element(rsx! { Fixture {} });
        for part in [
            "Day",
            "Night",
            "aria-haspopup=\"dialog\"",
            "Choose a ",
            "Add translation",
            "Bold",
            "number",
        ] {
            assert!(html.contains(part), "{part}");
        }
        let def = fixture();
        let schema = &def.schema["json_schema"];
        let mut value = seed(&def.schema, schema, "");
        assert_eq!(value["count"], 2);
        value["target"] = json!("quest");
        value["text"]["packaged"] = json!("<bold>Missing end");
        let errors = validate(&def, &value);
        assert_eq!(errors.len(), 1);
        assert!(errors.contains_key("/text/packaged"));
    }
}
