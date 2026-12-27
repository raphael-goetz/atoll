//! Schema-driven form controls. Only local references are resolved. Draft
//! writes still pass through Kraken's authoritative schema and graph checks.

use super::*;
use atoll_content::rich_text::{Kind, Template, Value as Binding};
use atoll_ui::{ComboBox, DropdownMenu, ReadState, Toolbar, ToolbarAction, ToolbarPriority};
use std::rc::Rc;

#[derive(Clone, PartialEq)]
pub(super) struct Definition {
    pub schema: Value,
    pub targets: BTreeMap<String, Vec<Choice>>,
}

#[derive(Clone, PartialEq)]
pub(super) struct Body {
    pub payload: Value,
    pub tick: u64,
    pub undo: undo::Stack,
    // Empty controls stay in the form until the author supplies a value.
    // Remember only Add actions, never infer an omission from stored data.
    pub(super) empty: BTreeMap<String, Value>,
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
        Self {
            payload,
            tick: 0,
            undo: undo::Stack::default(),
            empty: BTreeMap::new(),
        }
    }

    pub(super) fn step(&mut self, redo: bool) {
        if self.undo.step(&mut self.payload, redo) {
            self.tick += 1;
        }
    }

    pub(super) fn set(&mut self, path: &str, value: Value) {
        if self.payload.pointer(path) == Some(&value) {
            return;
        }
        self.undo.remember(&self.payload);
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
        self.tick += 1;
    }

    // Use this same document for validation, dirty state, preview and save.
    // An untouched picker must not hold up an unrelated change.
    pub(super) fn document(&self) -> Value {
        let mut doc = self.payload.clone();
        let mut arrays = BTreeMap::<&str, Vec<usize>>::new();
        for (path, initial) in &self.empty {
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
                        arrays.entry(parent).or_default().push(index);
                    }
                }
                _ => {}
            }
        }
        for (parent, mut indices) in arrays.into_iter().rev() {
            if let Some(Value::Array(items)) = doc.pointer_mut(parent) {
                indices.sort_unstable();
                for index in indices.into_iter().rev() {
                    items.remove(index);
                }
            }
        }
        doc
    }

    fn remember_empty(&mut self, path: &str, value: &Value) {
        if needs_input(value) {
            self.empty.insert(path.to_owned(), value.clone());
        }
    }

    // The first item property creates its container in the same undo step.
    pub(super) fn add(&mut self, path: &str, value: Value) {
        self.remember_empty(path, &value);
        if let Some(name) = path.strip_prefix("/components/")
            && !name.contains('/')
            && self.payload["components"].is_null()
        {
            self.set("/components", json!({ (name): value }));
        } else {
            self.set(path, value);
        }
    }

    fn remove(&mut self, parent: &str, name: &str) {
        self.undo.remember(&self.payload);
        if let Some(map) = self
            .payload
            .pointer_mut(parent)
            .and_then(Value::as_object_mut)
        {
            map.remove(name);
            self.tick += 1;
        }
    }
}

fn tag(branch: &Value) -> Option<&str> {
    branch["properties"]["kind"]["const"].as_str()
}

// Keep the branches for the selector. An unset value starts on the first
// branch, while an existing entry keeps the fields of its own kind.
fn resolve<'a>(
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
                // A text span uses oneOf to require either text or a translation.
                // The shared color and style properties live on the object itself.
                if schema["properties"]["text"].is_object()
                    && schema["properties"]["translate"].is_object()
                {
                    break;
                }
                schema = first;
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

fn initial(root: &Value, node: &Value, depth: usize, budget: &mut usize) -> Value {
    if depth >= 16 || *budget == 0 {
        return Value::Null;
    }
    *budget -= 1;
    let schema = resolve(root, node, &Value::Null).0;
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
                    initial(root, property(schema, key), depth + 1, budget),
                );
            }
            Value::Object(fields)
        }
        "array" => {
            let count = schema["minItems"].as_u64().unwrap_or_default().min(64) as usize;
            Value::Array(
                (0..count)
                    .map(|i| initial(root, item(schema, i), depth + 1, budget))
                    .collect(),
            )
        }
        "boolean" => Value::Bool(false),
        "integer" | "number" => schema.get("minimum").cloned().unwrap_or_else(|| json!(0)),
        _ => Value::String(String::new()),
    }
}

pub(super) fn seed(root: &Value, node: &Value) -> Value {
    initial(root, node, 0, &mut 1024)
}

fn rich(schema: &Value, path: &str) -> bool {
    schema["x-atoll-editor"] == "rich"
        || path.ends_with("/packaged")
        || path.contains("/translations/")
}

fn reference<'a>(definition: &'a Definition, path: &str) -> Option<&'a str> {
    if definition.schema["id"] == "atoll.kit"
        && path.starts_with("/entries/")
        && path.ends_with("/item")
    {
        return Some("atoll.item");
    }
    let refs = &definition.schema["references"];
    refs[path].as_str().or_else(|| {
        let (parent, index) = path.rsplit_once('/')?;
        index.parse::<usize>().ok()?;
        refs[parent].as_str()
    })
}

pub(super) type Errors = BTreeMap<String, String>;

fn inspect(def: &Definition, node: &Value, value: &Value, path: &str, errors: &mut Errors) {
    let root = &def.schema["json_schema"];
    let (schema, branches) = resolve(root, node, value);
    if branches.is_some() && tag(schema) != value["kind"].as_str() {
        errors.insert(child(path, "kind"), "Choose a listed kind.".into());
    }
    let error = match value {
        Value::Array(items) => {
            for (i, row) in items.iter().enumerate() {
                inspect(def, item(schema, i), row, &format!("{path}/{i}"), errors);
            }
            if schema["minItems"]
                .as_u64()
                .is_some_and(|min| (items.len() as u64) < min)
            {
                Some(format!("Add at least {} items.", schema["minItems"]))
            } else if schema["maxItems"]
                .as_u64()
                .is_some_and(|max| items.len() as u64 > max)
            {
                Some(format!("Keep at most {} items.", schema["maxItems"]))
            } else if schema["uniqueItems"] == true
                && items
                    .iter()
                    .map(Value::to_string)
                    .collect::<BTreeSet<_>>()
                    .len()
                    != items.len()
            {
                Some("Use distinct values.".into())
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
                    errors.insert(child(path, name), "Add this required field.".into());
                }
            }
            for (key, field) in map {
                inspect(def, property(schema, key), field, &child(path, key), errors);
            }
            if schema["minProperties"]
                .as_u64()
                .is_some_and(|n| (map.len() as u64) < n)
            {
                Some("Add the required values.".into())
            } else {
                None
            }
        }
        _ if reference(def, path).is_some_and(|target| {
            !def.targets
                .get(target)
                .is_some_and(|rows| rows.iter().any(|row| value == &row.id))
        }) =>
        {
            Some("Choose an existing entry of the required type.".into())
        }
        _ if schema["enum"]
            .as_array()
            .is_some_and(|options| !options.contains(value)) =>
        {
            Some("Select a listed value.".into())
        }
        _ if matches!(kind(schema), "integer" | "number") && !value.is_null() => {
            if let Some(number) = value.as_f64() {
                if schema["minimum"].as_f64().is_some_and(|n| number < n) {
                    Some(format!("Enter at least {}.", schema["minimum"]))
                } else if schema["maximum"].as_f64().is_some_and(|n| number > n) {
                    Some(format!("Enter at most {}.", schema["maximum"]))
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
            Some(format!(
                "Enter at least {} characters.",
                schema["minLength"]
            ))
        }
        Value::String(s)
            if schema["maxLength"]
                .as_u64()
                .is_some_and(|max| s.chars().count() as u64 > max) =>
        {
            Some(format!("Use at most {} characters.", schema["maxLength"]))
        }
        Value::String(s) if rich(schema, path) => {
            Template::parse(s).err().map(|error| error.to_string())
        }
        _ => None,
    };
    if let Some(problem) = error {
        errors.insert(path.to_owned(), problem);
    }
}

pub(super) fn validate(def: &Definition, value: &Value) -> Errors {
    let mut errors = Errors::new();
    inspect(def, &def.schema["json_schema"], value, "", &mut errors);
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
                        format!("Add the required {locale} translation."),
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
    required: bool,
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
            TextField { id, label: label.clone(), value: value.clone(), required, error, kind: TextKind::Multiline,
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
            ]
            .iter()
            .any(|word| sentence.contains(word))
        })
        .collect();
    let text = kept.concat().trim().to_owned();
    (!text.is_empty()).then_some(text)
}

#[derive(Clone, PartialEq)]
pub(super) struct Form {
    pub def: Rc<Definition>,
    pub body: Signal<Body>,
    pub errors: Rc<Errors>,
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
            TextField { id: "{id}-key", label: if locale { "Locale" } else { "New key" },
                value: name(), placeholder: if locale { "de" } else { "name" },
                error: duplicate.then(|| "That key already exists.".to_owned()),
                on_edit: move |s| name.set(s) }
            div { class: "ui-row",
                Button { label: if locale { "Add translation" } else { "Add key" }, size: ControlSize::Small,
                    disabled: name().trim().is_empty() || duplicate, on_press: move |_| {
                        let value = seed(&form.def.schema["json_schema"], &node);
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

fn row_key(index: usize, row: &Value) -> String {
    row["id"]
        .as_str()
        .map_or_else(|| format!("item-{index}"), |id| format!("id-{id}"))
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

fn property_control(form: &Form, node: &Value, path: &str, value: &Value, name: &str) -> Element {
    let mut body = form.body;
    let key = child(path, name);
    let label = field_label(path, name);
    let required = required(node, name);
    let schema = property(node, name);
    let present = value.get(name).is_some_and(|v| !v.is_null());
    let compact = form.def.schema["id"] == "atoll.item" && present && !required;
    let action = if path.ends_with("/translations") {
        label.clone()
    } else {
        label.to_lowercase()
    };
    rsx! {
        div { class: if compact { "ce-removable" } else { "kr-stack" },
            if present {
                div { class: "kr-stack",
                    Node { form: form.clone(), node: schema.clone(), path: key.clone(), label, required }
                }
                if !required {
                    div { class: "ui-row",
                        Button { id:format!("{}-remove",field_id(&key)), label: "Remove {action}", variant: ButtonVariant::Quiet, size: ControlSize::Small,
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
                    Button { id: format!("{}-add", field_id(&key)), label: "Add {action}", size: ControlSize::Small,
                        on_press: {
                            let initial = seed(&form.def.schema["json_schema"],schema);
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
            _ => seed(
                &form.def.schema["json_schema"],
                property(field.node, field.name),
            ),
        };
        choices.push(MenuItem::new(&key, field_label(field.path, field.name)));
        initial.insert(key, value);
    }
    let id = if path.is_empty() {
        "kr-add".to_owned()
    } else {
        format!("{}-options", field_id(path))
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
        sections.entry(group).or_default().push(field);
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
                            if item && group==Group::Looks && path.is_empty() {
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
            MapAdd { form: form.clone(), path: path.clone(), id: field_id(&path), node: node["additionalProperties"].clone() }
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
            summary { id:"kr-format", onclick:move |event| {event.prevent_default(); showing.toggle();}, "More options" }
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
    let minimum = node["minItems"].as_u64().unwrap_or_default();
    let removable = items.len() as u64 > minimum;
    let count = items.len();
    let next = if path == "/lore" && form.def.schema["id"] == "atoll.item" {
        json!([{"text":""}])
    } else {
        seed(&form.def.schema["json_schema"], item(&node, items.len()))
    };
    rsx! {
        for (index, row) in items.iter().enumerate() {
            div { class: "k-stack", key: "{row_key(index,row)}",
                Node { form: form.clone(), node: item(&node,index).clone(), path: "{path}/{index}", label: format!("Item {}",index+1), required: true }
                if count > 1 || removable {
                    div { class: "ui-row",
                        for (title, offset, _) in [("Move up",-1,index>0), ("Move down",1,index+1<count), ("Remove",0,removable)].into_iter().filter(|(_,_,enabled)| *enabled) {
                            Button { key: "{title}", label: title, size: ControlSize::Small,
                                on_press: {
                                    let path = path.clone();
                                    let items = items.clone();
                                    move |_| {
                                        let mut list = items.clone();
                                        if offset == 0 { list.remove(index); } else { list.swap(index, index.saturating_add_signed(offset)); }
                                        body.write().set(&path, Value::Array(list));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        if !full {
            div { class: "ui-row",
                Button { label: "Add item", size: ControlSize::Small,
                    on_press: move |_| {
                        let mut list = items.clone();
                        let mut body = body.write();
                        body.remember_empty(&format!("{path}/{}", list.len()), &next);
                        list.push(next.clone());
                        body.set(&path,Value::Array(list));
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
fn BaseItem(id: String, value: String, error: Option<String>, mut body: Signal<Body>) -> Element {
    let mut custom = use_signal(|| false);
    let other = custom() || !BASE_ITEMS.iter().any(|(key, _)| *key == value);
    let options = BASE_ITEMS
        .iter()
        .map(|(key, name)| Choice::new(*key, *name))
        .chain([Choice::new("other", "Other item…")])
        .collect::<Vec<_>>();
    rsx! {
        div { class:"kr-stack",
            Select { id:"kr-base-kind", label:"Base item", required:true, options,
                value:if other { "other".to_owned() } else { value.clone() },
                error:if other { None } else { error.clone() },
                on_select:move |key:String| {
                    custom.set(key == "other");
                    if key != "other" {
                        body.write().set("/material", Value::String(key));
                    }
                } }
            if other {
                TextField { id, label:"Item key", required:true, value, error,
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
    let id = field_id(&path);
    let mut body = form.body;
    let value = body
        .read()
        .payload
        .pointer(&path)
        .cloned()
        .unwrap_or_default();
    let (node, branches) = resolve(&form.def.schema["json_schema"], &node, &value);
    let error = form.errors.get(&path).cloned();
    if path == "/material" && form.def.schema["id"] == "atoll.item" {
        return rsx! { BaseItem { id, value:text(&value), error, body } };
    }
    let help = hint["hint"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| guidance(&path))
        .or_else(|| node["description"].as_str().and_then(author_help))
        .filter(|text| !text.to_lowercase().contains("schema"));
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
            crate::library::AssetField { id, label: if required { format!("{label} (required)") } else { label },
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
                    value:body.read().payload.pointer(text_path).map(text).unwrap_or_default(), required, error:problem,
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
                TextField { id, label:"Name", value:name.to_owned(), required, error:problem,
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
                        id: field_id(&child(&path,"kind")), label: "Kind",
                        value: value["kind"].as_str().unwrap_or_default().to_owned(),
                        options: branches.iter().filter_map(tag).map(|name| Choice::new(name, caption(name))).collect::<Vec<_>>(),
                        error: form.errors.get(&child(&path,"kind")).cloned(),
                        on_select: {
                            let mut set = set;
                            let def = form.def.clone();
                            let choices = branches.to_vec();
                            move |name: String| {
                                if let Some(branch) = choices.iter().find(|branch| tag(branch) == Some(name.as_str())) {
                                    set(seed(&def.schema["json_schema"], branch));
                                }
                            }
                        }
                    }
                }
                ObjectFields { form: form.clone(), node: node.clone(), path, value, tagged: branches.is_some() }
            }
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
            .map(|name| Choice::new(name, caption(name)))
            .collect::<Vec<_>>();
        return rsx! {
            div { class: "k-grid",
                Select { id: "{id}-kind", label: "{label} type", value: selected, options,
                    on_select: {
                        let mut set = set;
                        move |ty: String| set(match ty.as_str() {
                            "integer" | "number" => json!(0),
                            "boolean" => json!(false),
                            _ => json!(""),
                        })
                    }
                }
                Node { form:form.clone(), node:json!({"type":selected}), path, label, required }
            }
        };
    }
    if let Some(target) = reference(&form.def, &path) {
        let options = form.def.targets.get(target).cloned().unwrap_or_default();
        let selected = options
            .iter()
            .find(|item| value == item.id)
            .cloned()
            .or_else(|| {
                value
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(|s| Choice::new(s, "Unavailable"))
            });
        let target = super::super::kind_name(target);
        return rsx! {
            ComboBox { id, label: if required { format!("{label} (required)") } else { label },
                options: ReadState::Ready(options), selected, hint: help.unwrap_or_else(|| format!("Choose an existing {target}.")), error,
                on_retry: |_| {}, on_select: { let mut set = set; move |id| set(Value::String(id)) } }
        };
    }
    if let Some(items) = node["enum"].as_array() {
        let choices = items
            .iter()
            .enumerate()
            .map(|(i, v)| Choice::new(i.to_string(), display(v)))
            .collect::<Vec<_>>();
        let current = items
            .iter()
            .position(|v| v == &value)
            .map(|i| i.to_string())
            .unwrap_or_default();
        let items = items.clone();
        return rsx! {
            Select { id, label, value:current, options: choices, error, hint: help, required,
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
        return rsx! { RichText { id, label, value: text(&value), error, required,
        on_edit: { let mut set = set; move |s| set(Value::String(s)) } } };
    }
    let numeric = matches!(kind(node), "integer" | "number");
    let help = if value == "" && error.is_none() {
        Some(format!("Enter a value for {}.", label.to_lowercase()))
    } else {
        help
    };
    rsx! {
        TextField { id, label, value:display(&value), error, hint:help, required,
            kind: if numeric { TextKind::Number } else { TextKind::Text },
            on_edit: {
                let mut set = set;
                move |s: String| {
                    let value = if numeric { s.parse::<serde_json::Number>().map(Value::Number).unwrap_or(Value::String(s)) } else { Value::String(s) };
                    set(value);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_additions_wait_while_other_edits_save_and_undo() {
        let saved = json!({"name":"Coin","notes":[],"author":""});
        let mut body = Body::new(saved.clone());
        let picker = json!({"path":"","hash":""});
        body.add("/model", picker.clone());
        body.add("/components/food", json!({"target":""}));
        body.add("/friend", json!(""));
        body.remember_empty("/notes/0", &json!(""));
        body.set("/notes", json!([""]));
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
        }
    }

    #[component]
    fn Fixture() -> Element {
        let def = Rc::new(fixture());
        let schema = def.schema["json_schema"].clone();
        let body = use_signal(|| Body::new(seed(&schema, &schema)));
        let errors = Rc::new(validate(&def, &body.read().payload));
        rsx! { Node { form:Form{def,body,errors}, node:schema, path:"", label:"Entry", required:true } }
    }

    #[test]
    fn scene_guide_tracks_seed_and_validate_with_their_own_kind()
    -> Result<(), Box<dyn std::error::Error>> {
        let guide = include_str!("../../../../../docs/guide/publish-content.md");
        let example = guide
            .split_once("## Publish a scene")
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
            targets: BTreeMap::new(),
        };
        let root = &def.schema["json_schema"];
        let track = &root["properties"]["tracks"]["items"];
        let mut body = Body::new(seed(root, root));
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
                    .push(seed(root, track));
            }
            let (_, choices) = resolve(root, track, &body.payload["tracks"][index]);
            let selected = choices
                .ok_or("kind selector")?
                .iter()
                .find(|branch| tag(branch) == row["kind"].as_str())
                .ok_or("track kind")?;
            body.set(&path, seed(root, selected));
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
    fn editors_resolve_definitions_and_validate_markup_and_references() {
        let html = dioxus::ssr::render_element(rsx! { Fixture {} });
        for part in [
            "Day",
            "Night",
            "combobox",
            "existing entry",
            "Add translation",
            "Bold",
            "number",
        ] {
            assert!(html.contains(part), "{part}");
        }
        let def = fixture();
        let schema = &def.schema["json_schema"];
        let mut value = seed(schema, schema);
        assert_eq!(value["count"], 2);
        value["target"] = json!("quest");
        value["text"]["packaged"] = json!("<bold>Missing end");
        let errors = validate(&def, &value);
        assert_eq!(errors.len(), 1);
        assert!(errors.contains_key("/text/packaged"));
    }
}
