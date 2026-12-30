//! Versioned schema design. Preserve definitions and validation keywords that
//! the visual controls do not own when evolving a registered schema.

use super::*;
use serde::Deserialize;

const KINDS: &[(&str, &str)] = &[
    ("string", "Text"),
    ("rich", "Rich text"),
    ("localized", "Localized text"),
    ("integer", "Integer"),
    ("number", "Number"),
    ("boolean", "Boolean"),
    ("enum", "Enum"),
    ("reference", "Reference"),
    ("object", "Nested object"),
];

#[derive(Clone, Debug, Default, PartialEq)]
struct Field {
    name: String,
    kind: String,
    list: bool,
    required: bool,
    target: String,
    variants: String,
    fields: Vec<Field>,
    original: Value,
}

impl Field {
    fn new() -> Self {
        Self {
            kind: "string".into(),
            required: true,
            ..Self::default()
        }
    }

    fn from_object(object: &Value, references: &Value, path: &str) -> Vec<Self> {
        object["properties"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(_, field)| field["x-atoll-editor"] != "row-id")
            .map(|(name, original)| {
                let path = child(path, name);
                let list = original["type"] == "array";
                let each = if list {
                    child(&path, "*")
                } else {
                    path.clone()
                };
                let target = references[&path]
                    .as_str()
                    .map_or_else(|| text(&references[&each]), str::to_owned);
                let schema = if list { &original["items"] } else { original };
                let kind = if !target.is_empty() {
                    "reference"
                } else if schema["enum"]
                    .as_array()
                    .is_some_and(|values| values.iter().all(Value::is_string))
                {
                    "enum"
                } else if let Some(editor) = schema["x-atoll-editor"].as_str() {
                    editor
                } else {
                    schema["type"].as_str().unwrap_or("preserve")
                };
                Self {
                    name: name.clone(),
                    kind: kind.into(),
                    list,
                    required: required(object, name),
                    target,
                    variants: schema["enum"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", "),
                    fields: if kind == "object" {
                        Self::from_object(schema, references, &each)
                    } else {
                        Vec::new()
                    },
                    original: original.clone(),
                }
            })
            .collect()
    }

    fn error(&self, siblings: &[Field]) -> Option<String> {
        if self.name.trim().is_empty() {
            return Some("Name this field.".into());
        }
        if siblings.iter().filter(|f| f.name == self.name).count() > 1 {
            return Some("Use a unique field name in this object.".into());
        }
        if self.kind == "reference" && !valid_id(&self.target) {
            return Some("Choose a target type.".into());
        }
        if self.kind == "enum" {
            let choices = self.variants.split(',').map(str::trim).collect::<Vec<_>>();
            if choices.contains(&"")
                || choices.iter().collect::<BTreeSet<_>>().len() != choices.len()
            {
                return Some("Enter distinct, nonempty choices separated by commas.".into());
            }
        }
        None
    }

    fn valid(&self, siblings: &[Field]) -> bool {
        self.error(siblings).is_none()
            && (self.kind != "object" || self.fields.iter().all(|f| f.valid(&self.fields)))
    }

    fn build(&self, path: &str, references: &mut Value) -> Value {
        let path = child(path, &self.name);
        let mut inner = if self.original["type"] == "array" {
            self.original["items"].clone()
        } else {
            self.original.clone()
        };
        if !inner.is_object() {
            inner = json!({});
        }
        match self.kind.as_str() {
            "rich" => inner = json!({"type":"string","x-atoll-editor":"rich"}),
            "localized" => {
                inner = json!({
                    "type":"object","x-atoll-editor":"localized","additionalProperties":false,
                    "properties":{
                        "translations":{"type":"object","additionalProperties":{"type":"string","x-atoll-editor":"rich"},"minProperties":1},
                        "packaged":{"type":"string","x-atoll-editor":"rich"}
                    },
                    "required":["translations","packaged"]
                })
            }
            "reference" => {
                inner["type"] = json!("string");
                references[&path] = json!(self.target);
            }
            "enum" => {
                inner["type"] = json!("string");
                inner["enum"] = json!(self.variants.split(',').map(str::trim).collect::<Vec<_>>());
            }
            "object" => {
                let each = if self.list { child(&path, "*") } else { path };
                // Give new lists permanent row identities without changing a
                // previous version's payload just by opening the designer.
                let auto_id = self.list
                    && (self.original["type"] != "array"
                        || inner["properties"]["id"]["x-atoll-editor"] == "row-id")
                    && !self.fields.iter().any(|field| field.name == "id");
                build_object(&mut inner, &self.fields, &each, references);
                if auto_id {
                    inner["properties"]["id"] = json!({
                        "type":"string", "minLength":1, "x-atoll-editor":"row-id"
                    });
                    if let Some(required) = inner["required"].as_array_mut() {
                        required.push(json!("id"));
                    }
                }
            }
            "preserve" => return self.original.clone(),
            kind => inner["type"] = json!(kind),
        }
        if self.list {
            let mut array = if self.original["type"] == "array" {
                self.original.clone()
            } else {
                json!({"type":"array"})
            };
            array["items"] = inner;
            array
        } else {
            inner
        }
    }
}

fn build_object(object: &mut Value, fields: &[Field], path: &str, references: &mut Value) {
    if object.as_object().is_none_or(serde_json::Map::is_empty) {
        object["additionalProperties"] = json!(false);
    }
    object["type"] = json!("object");
    object["required"] = json!(
        fields
            .iter()
            .filter(|field| field.required)
            .map(|field| &field.name)
            .collect::<Vec<_>>()
    );
    object["properties"] = Value::Object(
        fields
            .iter()
            .map(|field| (field.name.clone(), field.build(path, references)))
            .collect(),
    );
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && !id.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn reserved(id: &str) -> bool {
    crate::kraken::names::built_in(id)
}

#[derive(Clone, PartialEq)]
struct Design {
    definition: Value,
    id: String,
    label: String,
    previous: u32,
    migration: String,
    fields: Vec<Field>,
}

impl Design {
    fn new(definition: Value, previous: u32) -> Self {
        let fields = if previous == 0 {
            vec![Field::new()]
        } else {
            Field::from_object(&definition["json_schema"], &definition["references"], "")
        };
        Self {
            id: text(&definition["id"]),
            label: text(&definition["editor"]["label"]),
            definition,
            previous,
            migration: String::new(),
            fields,
        }
    }

    fn valid(&self) -> bool {
        valid_id(&self.id)
            && self.previous < u32::MAX
            && (self.migration.is_empty() || valid_id(&self.migration))
            && self.fields.iter().all(|field| field.valid(&self.fields))
    }

    fn version_error(&self, latest: Option<u32>) -> Option<String> {
        if !valid_id(&self.id) {
            return Some("Use a type key without spaces, such as game.quest.".into());
        }
        if self.previous == u32::MAX {
            return Some(
                "This type has reached its last possible version. Choose a new type key.".into(),
            );
        }
        match latest {
            Some(version) if self.previous == 0 => Some(format!(
                "This type already has version {version}. Open it to make a new version."
            )),
            Some(version) if self.previous != version => Some(format!(
                "Version {} is out of date. Start from version {version}.",
                self.previous
            )),
            None if self.previous != 0 => {
                Some("This version is no longer listed. Refresh Content.".into())
            }
            _ => None,
        }
    }

    // Both definition diagnostics (/properties/name/...) and payload
    // diagnostics (/name/...) should lead back to the same visible control.
    fn control(&self, path: &str, from_schema: bool) -> Option<String> {
        let mut fields = &self.fields;
        let mut index = Vec::new();
        let mut parts = path.strip_prefix('/')?.split('/');
        if from_schema && parts.clone().next() == Some("json_schema") {
            parts.next();
        }
        while let Some(mut name) = parts.next() {
            if from_schema {
                if name == "items" {
                    continue;
                }
                if name != "properties" {
                    break;
                }
                let Some(property) = parts.next() else {
                    break;
                };
                name = property;
            }
            let name = name.replace("~1", "/").replace("~0", "~");
            let Some(i) = fields.iter().position(|field| field.name == name) else {
                break;
            };
            index.push((i + 1).to_string());
            if !from_schema && fields[i].list {
                parts.next();
            }
            fields = &fields[i].fields;
        }
        (!index.is_empty()).then(|| format!("kr-field-{}-name", index.join(".")))
    }

    fn schema(&self) -> Value {
        let mut result = self.definition.clone();
        let mut references = json!({});
        result["id"] = json!(self.id);
        result["version"] = json!(self.previous.saturating_add(1));
        result["editor"]["label"] = json!(self.label);
        result["migrations"] = json!({});
        if self.previous != 0 && !self.migration.is_empty() {
            result["migrations"][self.previous.to_string()] = json!(self.migration);
        }
        build_object(
            &mut result["json_schema"],
            &self.fields,
            "",
            &mut references,
        );
        result["references"] = references;
        result
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Issue {
    key: Option<String>,
    id: Option<String>,
    message: String,
    details: Value,
}

impl From<ApiError> for Issue {
    fn from(error: ApiError) -> Self {
        Self {
            key: error.details["key"].as_str().map(str::to_owned),
            id: error.details["id"].as_str().map(str::to_owned),
            message: error.message,
            details: error.details,
        }
    }
}

impl Issue {
    fn render(&self, design: &Design) -> Element {
        let details = &self.details;
        let path = details["path"]
            .as_str()
            .or_else(|| details["field_paths"][0].as_str())
            .unwrap_or_default();
        let schema_path = details["schema_path"].as_str().unwrap_or_default();
        let control = design
            .control(path, self.key.is_none() && self.id.is_none())
            .or_else(|| design.control(schema_path, true));
        let keyword = text(&details["keyword"]);
        let guidance = match keyword.as_str() {
            "required" => "Make this field optional or supply it in all existing entries.",
            "enum" => "Keep the existing choice or update entries that use it.",
            "additionalProperties" => "Keep the field or remove it from the affected entries.",
            "type" => "Keep the existing field type or convert the affected values.",
            _ => "Correct the type or the affected entries and check again.",
        };
        rsx! {
            div { class:"kr-stack",
                if let Some(key) = &self.key { strong { "{key}" } }
                span { class:"ui-field-error", "{self.message}" }
                p { "{guidance}" }
                if let Some(control) = control { a { href:"#{control}", "Go to field" } }
                if self.id.is_some() || !path.is_empty() || !schema_path.is_empty() || !keyword.is_empty()
                    || ["version","expected","actual"].into_iter().any(|key| details[key].is_u64())
                {
                    details { class:"ui-disclosure",
                        summary { "Error details" }
                        div { class:"kr-stack",
                            if let Some(id) = &self.id { CopyField { label:"Content ID", value:id.clone(), compact:true } }
                            if !path.is_empty() { code { "{path}" } }
                            if !keyword.is_empty() { span { "Rule · {keyword}" } }
                            if !schema_path.is_empty() && schema_path != path { code { "Type · {schema_path}" } }
                            if let Some(version) = details["version"].as_u64() { span { "Version {version}" } }
                            if let Some(expected) = details["expected"].as_u64() { span { "Expected version {expected}" } }
                            if let Some(actual) = details["actual"].as_u64() { span { "Current version {actual}" } }
                        }
                    }
                }
            }
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Compatibility {
    checked: usize,
    issues: Vec<Issue>,
}

impl Compatibility {
    fn parse(value: Value) -> Result<Self, ApiError> {
        serde_json::from_value(value).map_err(|_| {
            ApiError::new(
                ErrorCode::Internal,
                "The compatibility report is incomplete. Run the check again.",
            )
        })
    }
}

// Keep the successful check tied to its exact definition, including references
// and editor metadata. A failed or interrupted recheck invalidates the old one.
fn permitted(checked: Option<&(Value, Compatibility)>, definition: &Value) -> bool {
    checked.is_some_and(|(candidate, report)| candidate == definition && report.issues.is_empty())
}

fn receipt(definition: &Value, response: &Value) -> Result<(String, u32), ApiError> {
    if let Some(id) = response["schema"].as_str()
        && let Some(version) = response["version"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
        && definition["id"] == id
        && definition["version"] == version
    {
        return Ok((id.into(), version));
    }
    Err(ApiError::new(
        ErrorCode::Internal,
        "Could not verify the registered version. Refresh Content before trying again.",
    ))
}

#[component]
fn Registration(
    family: String,
    version: u32,
    allowed: bool,
    ready: bool,
    on_register: EventHandler<()>,
) -> Element {
    rsx! {
        if reserved(&family) {
            p { "Only the built-in installer can change this type." }
        } else if allowed {
            div { class: "ui-row",
                Button { id: "kr-schema-register", label: "Register version {version}",
                    variant: if ready { ButtonVariant::Game } else { ButtonVariant::Neutral },
                    disabled: !ready, on_press: on_register }
            }
        } else {
            p { "Type registration is unavailable. Ask an administrator to register this type." }
        }
    }
}

#[component]
fn FieldRow(
    field: Field,
    index: String,
    error: Option<String>,
    targets: Vec<Choice>,
    on_edit: EventHandler<Field>,
    on_remove: EventHandler<()>,
) -> Element {
    let mut edited = use_signal(|| !field.name.is_empty());
    let mut kinds = KINDS
        .iter()
        .map(|(id, label)| Choice::new(*id, *label))
        .collect::<Vec<_>>();
    if field.kind == "preserve" {
        kinds.push(Choice::new("preserve", "Keep original definition"));
    }
    let id = format!("kr-field-{index}");
    rsx! {
        Fieldset { legend: "Field {index}",
            div { class: "k-grid",
                TextField { id: "{id}-name", label: "Field name", value: field.name.clone(), required: true,
                    error: error.filter(|_| edited() || !field.name.is_empty()), on_edit: {
                        let mut row = field.clone();
                        move |value| { edited.set(true); row.name = value; on_edit.call(row.clone()); }
                    }
                }
                Select { id: "{id}-type", label: "Type", value: field.kind.clone(), options: kinds,
                    on_select: {
                        let mut row = field.clone();
                        move |value| {
                            row.kind = value;
                            row.original = Value::Null;
                            on_edit.call(row.clone());
                        }
                    }
                }
                if field.kind == "enum" {
                    TextField { id: "{id}-values", label: "Choices", value: field.variants.clone(),
                        placeholder: "Small, Medium, Large", required: true,
                        on_edit: {
                            let mut row = field.clone();
                            move |value| { row.variants = value; on_edit.call(row.clone()); }
                        }
                    }
                }
                if field.kind == "reference" {
                    Select { id: "{id}-target", label: "Target type", value: field.target.clone(),
                        options: std::iter::once(Choice::new("", "Choose a type")).chain(targets.iter().cloned()).collect::<Vec<_>>(),
                        required: true, on_select: {
                            let mut row = field.clone();
                            move |value| { row.target = value; on_edit.call(row.clone()); }
                        }
                    }
                }
            }
            div { class: "ui-row",
                Toggle { label: "Required", pressed: field.required, size: ControlSize::Small,
                    on_toggle: {
                        let mut row = field.clone();
                        move |value| { row.required = value; on_edit.call(row.clone()); }
                    }
                }
                if field.kind != "preserve" {
                    Toggle { label: "List", pressed: field.list, size: ControlSize::Small,
                        on_toggle: {
                            let mut row = field.clone();
                            move |value| { row.list = value; on_edit.call(row.clone()); }
                        }
                    }
                }
                Button { label: "Remove field {index}", icon: Glyph::Trash, variant: ButtonVariant::Quiet, size: ControlSize::Small,
                    on_press: move |_| on_remove.call(()) }
            }
            if field.kind == "object" {
                SchemaFields { prefix: "{index}.", fields: field.fields.clone(), targets,
                    on_edit: {
                        let mut row = field.clone();
                        move |fields| { row.fields = fields; on_edit.call(row.clone()); }
                    }
                }
            }
        }
    }
}

#[component]
fn SchemaFields(
    prefix: String,
    fields: Vec<Field>,
    targets: Vec<Choice>,
    on_edit: EventHandler<Vec<Field>>,
) -> Element {
    rsx! {
        for (i, field) in fields.iter().enumerate() {
            FieldRow { key: "{prefix}{i}", field: field.clone(), index: format!("{prefix}{}", i+1),
                targets: targets.clone(), error: field.error(&fields),
                on_edit: {
                    let mut rows = fields.clone();
                    move |updated| { rows[i] = updated; on_edit.call(rows.clone()); }
                },
                on_remove: {
                    let rows = fields.clone();
                    move |_| { let mut rows = rows.clone(); rows.remove(i); on_edit.call(rows); }
                }
            }
        }
        div { class: "ui-row",
            Button { label: if prefix.is_empty() { "Add field" } else { "Add nested field" }, icon: Glyph::Plus,
                on_press: move |_| { let mut rows = fields.clone(); rows.push(Field::new()); on_edit.call(rows); } }
        }
    }
}

#[component]
pub(in crate::kraken) fn Designer(schema: String, version: u32) -> Element {
    let cms = use_context::<Cms>();
    let mut load = use_resource(move || {
        let schema = schema.clone();
        async move {
            let definition = if schema.is_empty() {
                json!({})
            } else {
                cms.read("schema.get", json!({"schema": schema, "version": version}))
                    .await?
            };
            let mut families = BTreeMap::<String, u32>::new();
            for row in cms.pages("schema.list", json!({})).await? {
                let Some(version) = row["version"].as_u64().and_then(|n| u32::try_from(n).ok())
                else {
                    return Err(ApiError::new(
                        ErrorCode::Internal,
                        "Could not read the type versions. Refresh Content.",
                    ));
                };
                let latest = families.entry(text(&row["schema"])).or_default();
                *latest = (*latest).max(version);
            }
            Ok::<_, ApiError>((definition, families))
        }
    });
    let Some(result) = load() else {
        return rsx! { p { class: "ui-loading", aria_busy: "true", "Loading type…" } };
    };
    let (definition, families) = match result {
        Ok(data) => data,
        Err(error) => {
            return rsx! { p { class: "ui-field-error", role: "alert", "{error.message}" } Button { label: "Retry", on_press: move |_| load.restart() } };
        }
    };
    if version != 0 && definition["json_schema"]["type"] != "object" {
        return rsx! { p { "You can only edit types with named fields in the visual designer." } };
    }
    rsx! { DesignForm { initial: Design::new(definition,version), families } }
}

#[component]
fn DesignForm(initial: Design, families: BTreeMap<String, u32>) -> Element {
    let cms = use_context::<Cms>();
    let mut registered = use_context::<Signal<Option<(String, u32)>>>();
    let mut design = use_signal(|| initial.clone());
    let mut key_edited = use_signal(|| !initial.id.is_empty());
    let mut checked = use_signal(|| None::<(Value, Compatibility)>);
    let mut error = use_signal(|| None::<(Value, Issue)>);
    let mut pending = use_signal(|| None::<&'static str>);
    let busy = pending().is_some();
    let current = design();
    let guard = use_edits(busy || current != initial, false);
    let version = current.previous.saturating_add(1);
    let schema = current.schema();
    let latest = families.get(&current.id).copied();
    let issue = error()
        .filter(|(def, _)| def == &schema)
        .map(|(_, issue)| issue);
    let version_error = current.version_error(latest);
    let valid = current.valid() && version_error.is_none();
    let id_error = version_error.or_else(|| {
        issue
            .as_ref()
            .filter(|issue| {
                issue.key.is_none()
                    && matches!(issue.details["path"].as_str(), Some("/id" | "/version"))
            })
            .map(|issue| issue.message.clone())
    });
    let can_check = cms.can("schema.check");
    let can_register = cms.can("schema.register") && can_check && !reserved(&current.id);
    let ready = can_register && valid && permitted(checked.read().as_ref(), &schema);
    let report = checked()
        .filter(|(def, _)| def == &schema)
        .map(|(_, report)| report);
    let targets = families
        .keys()
        .cloned()
        .chain(std::iter::once(current.id.clone()))
        .filter(|id| valid_id(id))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(|id| Choice::new(&id, &id))
        .collect::<Vec<_>>();
    let check = move |register: bool| {
        if pending().is_some() || !cms.connected() || !valid || !cms.can("schema.check") {
            return;
        }
        let definition = design.read().schema();
        if register && (!can_register || !permitted(checked.read().as_ref(), &definition)) {
            return;
        }
        pending.set(Some(if register {
            "Registering this type…"
        } else {
            "Checking this type…"
        }));
        error.set(None);
        checked.set(None);
        spawn(async move {
            let input = json!({"schema": definition});
            let result = if register {
                cms.write("schema.register", input)
                    .await
                    .and_then(|output| receipt(&definition, &output))
                    .map(Some)
            } else {
                cms.read("schema.check", input)
                    .await
                    .and_then(Compatibility::parse)
                    .map(|report| {
                        checked.set(Some((definition.clone(), report)));
                        None
                    })
            };
            pending.set(None);
            match result {
                Ok(Some(receipt)) => {
                    registered.set(Some(receipt));
                    if !guard.leave() {
                        cms.go(View::Explorer);
                    }
                }
                Ok(None) => (),
                Err(e) => {
                    guard.dismiss();
                    error.set(Some((definition, e.into())));
                }
            }
        });
    };
    rsx! {
        PageHead {
            title:if current.previous == 0 { "New type".to_owned() } else { format!("{} · Version {version}",super::super::kind_name(&initial.id)) },
            back:atoll_ui::page::BackLink { label:"Own types".into(),href:View::Types.route(Some(cms.network),cms.env).to_string() },
            summary:rsx! { span { "Choose which fields people fill in for this type." } }
        }
        div { class: "ce-designer k-stack",
            section { class:"k-stack",
                fieldset { class: "k-stack k-form-root", disabled: busy, aria_label: "Type fields",
                    div { class: "k-grid",
                        TextField { id: "kr-schema", label: "Type key", placeholder: "game.quest", required: true,
                            error: id_error.filter(|_| key_edited()),
                            value: current.id.clone(), autofocus: current.previous == 0, read_only: current.previous > 0,
                            on_edit: move |s| { key_edited.set(true); design.write().id = s; } }
                        TextField { id: "kr-label", label: "Display name", value: current.label.clone(),
                            on_edit: move |s| design.write().label = s }
                        if current.previous > 0 {
                            details { class:"ui-disclosure",
                                summary { "More options" }
                                TextField { id: "kr-migration", label: "Migration from version {current.previous}", value: current.migration.clone(),
                                    hint: "Optional migration key. Existing content keeps its original version until you migrate it.",
                                    error: (!current.migration.is_empty() && !valid_id(&current.migration)).then(|| "Use a key without spaces.".to_owned()),
                                    on_edit: move |s| design.write().migration = s }
                            }
                        }
                    }
                    if let Some(version) = latest.filter(|v| *v != current.previous) {
                        div { class:"ui-row",
                            Button { label:"Open version {version}", on_press:move |_| {
                                let view = View::Designer { schema:design.read().id.clone(), version };
                                guard.open(view.route(Some(cms.network),cms.env));
                            } }
                        }
                    }
                    SchemaFields { prefix: "", fields: current.fields.clone(), targets,
                        on_edit: move |fields| design.write().fields = fields }
                }
            }
            if can_check {
                div { class: "ui-row",
                    Button { id: "kr-schema-check", label: "Check compatibility", disabled: !valid || busy || !cms.connected(),
                        variant: if ready { ButtonVariant::Neutral } else { ButtonVariant::Game },
                        on_press: { let mut check = check; move |_| check(false) } }
                }
            }
            if let Some(report) = &report {
                p { role: "status", class:"ui-field-help",
                    if report.checked == 1 { "1 entry checked" } else { "{report.checked} entries checked" }
                }
                if report.issues.is_empty() {
                    if can_register { p { "Once registered, this version cannot change." } }
                } else {
                    p { class: "ui-field-error", role:"alert",
                        if report.issues.len() == 1 { "Registration blocked. Fix this issue first." }
                        else { "Registration blocked. Fix these {report.issues.len()} issues first." }
                    }
                    for item in &report.issues { {item.render(&current)} }
                }
            }
            if let Some(problem) = issue { div { role:"alert", {problem.render(&current)} } }
            if let Some(message) = pending() { p { role: "status", "{message}" } }
            if !can_register || report.is_some() {
                Registration { family:current.id.clone(), version, allowed:can_register,
                    ready:ready && !busy && cms.connected(),
                    on_register:{ let mut check = check; move |_| check(true) }
                }
            }
            Details { label: "Technical details", SchemaDefinition { schema } }
            LeavePrompt { pending:busy, can_save:ready && cms.connected(),
                action:"Register version {version} and leave", on_save:{ let mut check = check; move |_| check(true) } }
        }
    }
}

#[component]
fn SchemaDefinition(schema: Value) -> Element {
    let mut tab = use_signal(|| "source".to_owned());
    rsx! {
        Tabs { id: "kr-definition", label: "Type definition views", selected: tab(),
            tabs: vec![Choice::new("source", "Source"), Choice::new("inspect", "Inspect")],
            on_select: move |name| tab.set(name),
            if tab() == "inspect" {
                StructuredView { id: "kr-schema-tree", label: "Type definition", value: schema }
            } else {
                atoll_ui::CodePane {
                    id: "kr-schema-definition", name: "Definition", language: "JSON",
                    value: serde_json::to_string_pretty(&schema).unwrap_or_default(),
                    on_intent: |_| {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_clean_check_for_the_current_definition_can_authorize_registration() {
        let definition = json!({"id":"game.quest","version":2,"json_schema":{"type":"object"}});
        let clean = Compatibility::parse(json!({"checked":1,"issues":[]})).unwrap();
        let dirty = Compatibility::parse(json!({"checked":1,"issues":[{
            "id":"entry-1","key":"game:start","message":"Supply a name.","details":{"path":"/name"}
        }]}))
        .unwrap();
        assert!(Compatibility::parse(json!({"checked":1})).is_err());
        assert!(!permitted(None, &definition));
        assert!(!permitted(Some(&(definition.clone(), dirty)), &definition));
        let checked = (definition.clone(), clean);
        assert!(permitted(Some(&checked), &definition));
        let mut edited = definition.clone();
        edited["references"] = json!({"/item":"atoll.item"});
        assert!(!permitted(Some(&checked), &edited));
        assert_eq!(
            receipt(&definition, &json!({"schema":"game.quest","version":2})).unwrap(),
            ("game.quest".into(), 2)
        );
        assert!(receipt(&definition, &json!({"schema":"game.quest","version":1})).is_err());
        assert!(receipt(&definition, &json!({"schema":"game.menu","version":2})).is_err());
    }

    #[test]
    fn stale_and_duplicate_versions_require_opening_the_latest_definition() {
        let mut design = Design::new(json!({"id":"game.quest"}), 0);
        assert!(design.version_error(None).is_none());
        assert!(design.version_error(Some(2)).is_some());
        design.previous = 1;
        assert!(design.version_error(Some(2)).is_some());
        design.previous = 2;
        assert!(design.version_error(Some(2)).is_none());
        assert_eq!(design.schema()["version"], 3);
    }

    #[component]
    fn SaveFixture(family: String, allowed: bool, ready: bool) -> Element {
        rsx! { Registration {family, version:2, allowed, ready, on_register: |_| {} } }
    }

    #[test]
    fn registration_action_distinguishes_blocked_permitted_reserved_and_read_only() {
        let render = |family: &str, allowed: bool, ready: bool| {
            dioxus::ssr::render_element(rsx! {
                SaveFixture { family:family.to_owned(), allowed, ready }
            })
        };
        let blocked = render("game.quest", true, false);
        assert!(blocked.contains("Register version 2") && blocked.contains("disabled"));
        let ready = render("game.quest", true, true);
        assert!(ready.contains("Register version 2") && !ready.contains("disabled"));
        assert!(render("game.quest", false, false).contains("registration is unavailable"));
        for schema in atoll_kraken::builtin::BindingCatalog::default().schemas() {
            assert!(
                render(&schema.id, true, true).contains("built-in installer"),
                "{}",
                schema.id
            );
        }
    }

    #[test]
    fn compatibility_error_locates_the_exact_field_and_entry_without_showing_arbitrary_details() {
        let design = Design::new(
            json!({"id":"quest","json_schema":{
                "type":"object","properties":{"a/b":{"type":"object","properties":{"tier":{"type":"string"}}}}
            }}),
            1,
        );
        let mut error = ApiError::new(ErrorCode::InvalidInput, "Unknown tier.");
        error.details = json!({
            "id":"entry-2","key":"game:start","path":"/a~1b/tier","keyword":"enum",
            "schema_path":"/properties/a~1b/properties/tier/enum","payload":"hidden-value"
        });
        let issue = Issue::from(error);
        let html = dioxus::ssr::render_element(issue.render(&design));
        for label in [
            "game:start",
            "entry-2",
            "/a~1b/tier",
            "Unknown tier.",
            "/properties/a~1b/properties/tier/enum",
            "#kr-field-1.1-name",
            "Keep the existing choice",
        ] {
            assert!(html.contains(label), "{label}");
        }
        assert!(!html.contains("hidden-value"));
        assert_eq!(
            design
                .control("/properties/a~1b/properties/tier/enum", true)
                .as_deref(),
            Some("kr-field-1.1-name")
        );
    }

    #[test]
    fn repeated_objects_keep_reference_families_and_hidden_row_ids_across_versions() {
        let target = Field {
            name: "target/map".into(),
            kind: "reference".into(),
            target: "atoll.map".into(),
            ..Field::new()
        };
        let mut design = Design::new(json!({}), 0);
        design.id = "game.path".into();
        design.fields = vec![Field {
            name: "steps".into(),
            kind: "object".into(),
            list: true,
            fields: vec![
                target,
                Field {
                    name: "options".into(),
                    kind: "object".into(),
                    list: true,
                    fields: vec![Field {
                        name: "places".into(),
                        kind: "reference".into(),
                        list: true,
                        target: "game.place".into(),
                        ..Field::new()
                    }],
                    ..Field::new()
                },
            ],
            ..Field::new()
        }];
        assert!(design.valid());
        let first = design.schema();
        assert_eq!(
            first["references"],
            json!({
                "/steps/*/target~1map":"atoll.map",
                "/steps/*/options/*/places":"game.place"
            })
        );
        let item = &first["json_schema"]["properties"]["steps"]["items"];
        assert!(required(item, "id"));
        assert_eq!(item["properties"]["id"]["x-atoll-editor"], "row-id");
        let mut evolved = Design::new(first.clone(), 1);
        assert_eq!(evolved.fields[0].fields.len(), 2);
        assert_eq!(evolved.schema()["references"], first["references"]);
        evolved.fields[0].name = "rounds".into();
        let second = evolved.schema();
        assert_eq!(second["references"]["/rounds/*/target~1map"], "atoll.map");
        assert!(required(
            &second["json_schema"]["properties"]["rounds"]["items"],
            "id"
        ));
    }

    #[test]
    fn evolves_nested_fields_with_exact_references_and_keeps_constraints() {
        let original = json!({"id":"game.quest","version":1,"json_schema":{"type":"object","properties":{
            "title":{"type":"string","maxLength":80},
            "child":{"type":"object","properties":{"a/b":{"type":"array","items":{"type":"string"}}}}
        }},"references":{"/child/a~1b":"game.reward"}});
        let mut design = Design::new(original, 1);
        design.migration = "quest.v2".into();
        design.fields.push(Field {
            name: "tier".into(),
            kind: "enum".into(),
            variants: "A, B".into(),
            ..Field::new()
        });
        let result = design.schema();
        assert_eq!(result["version"], 2);
        assert_eq!(result["migrations"]["1"], "quest.v2");
        assert_eq!(
            result["json_schema"]["properties"]["tier"]["enum"],
            json!(["A", "B"])
        );
        assert_eq!(
            result["json_schema"]["properties"]["title"]["maxLength"],
            80
        );
        assert_eq!(result["references"]["/child/a~1b"], "game.reward");
    }

    #[component]
    fn FieldFixture() -> Element {
        let invalid = Field {
            name: " ".into(),
            ..Field::new()
        };
        rsx! { SchemaFields { prefix: "", fields: vec![invalid], targets: vec![], on_edit: |_| {} } }
    }

    #[test]
    fn field_designer_displays_type_choices_and_inline_problem() {
        let html = dioxus::ssr::render_element(rsx! { FieldFixture {} });
        for label in [
            "Localized text",
            "Nested object",
            "Reference",
            "Name this field.",
            "Add field",
        ] {
            assert!(html.contains(label), "{label}");
        }
    }
}
