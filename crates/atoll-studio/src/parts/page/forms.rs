//! Form values are local to the mounted network, page and selection. Keep the
//! original payload for conflict detection and for minimal Kraken field edits.
use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

use atoll_part::{
    Definition,
    page::{Block, Field, PLAYER, Page, Widget, cell},
};
use atoll_types::{ApiError, ErrorCode, Risk};
use atoll_ui::Choice;
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{
    Description,
    data::{Catalog, Snapshot, invalid, missing},
    player,
};
use crate::{console, kraken, workspace::Session};

pub(super) type Options = BTreeMap<String, Result<Vec<Choice>, ApiError>>;
pub(super) type Drafts = BTreeMap<String, Draft>;
pub(super) type Prepared = BTreeMap<String, Result<Form, ApiError>>;

#[derive(Clone)]
pub(super) struct Draft {
    pub base: Rc<Value>,
    pub value: Value,
}

#[derive(Clone)]
pub(super) struct Form {
    pub definition: Definition,
    pub fields: Vec<Field>,
    pub draft: Draft,
    pub problem: Option<String>,
    entry: bool,
}

fn forms(blocks: &[Block]) -> Vec<&Block> {
    let mut pending = blocks.iter().collect::<Vec<_>>();
    let mut out = vec![];
    while let Some(block) = pending.pop() {
        match &block.widget {
            Widget::Section { children } | Widget::Details { children } => pending.extend(children),
            Widget::Form { .. } | Widget::OperationForm { .. } => out.push(block),
            _ => {}
        }
    }
    out
}

fn pointer_name(name: &str) -> String {
    name.replace('~', "~0").replace('/', "~1")
}

fn unescape(name: &str) -> String {
    name.replace("~1", "/").replace("~0", "~")
}

/// Only create missing object parents. A list index must already exist and
/// an invalid pointer cannot turn a scalar into an object.
fn assign(root: &mut Value, path: &str, value: Value) -> bool {
    let Some(path) = path.strip_prefix('/') else {
        return false;
    };
    let mut keys = path.split('/').map(unescape).peekable();
    let mut at = root;
    while let Some(key) = keys.next() {
        if let Value::Object(object) = at {
            if keys.peek().is_none() {
                object.insert(key, value);
                return true;
            }
            at = object.entry(key).or_insert_with(|| json!({}));
        } else if let Value::Array(rows) = at {
            let Some(row) = key.parse::<usize>().ok().and_then(|i| rows.get_mut(i)) else {
                return false;
            };
            if keys.peek().is_none() {
                *row = value;
                return true;
            }
            at = row;
        } else {
            return false;
        }
    }
    false
}

impl Draft {
    fn new(base: Value) -> Self {
        Self {
            base: Rc::new(base.clone()),
            value: base,
        }
    }

    /// Kraken applies these assignments to the version selected for review.
    /// A reordered list is one assignment, preserving every member's ID.
    fn changes(&self) -> Vec<Value> {
        self.value
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(name, value)| {
                if self.base.get(name) == Some(value) {
                    return None;
                }
                Some(json!({"path":format!("/{}", pointer_name(name)), "value":value}))
            })
            .collect()
    }
}

#[derive(Clone)]
pub(super) struct Edit {
    pub id: String,
    pub drafts: Signal<Drafts>,
    pub base: Rc<Value>,
}

impl Edit {
    pub(super) fn modify_list(&mut self, path: &str, change: impl FnOnce(&mut Vec<Value>)) {
        let mut list = self
            .drafts
            .peek()
            .get(&self.id)
            .map_or(self.base.as_ref(), |draft| &draft.value)
            .pointer(path)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        change(&mut list);
        self.set(path, Value::Array(list));
    }

    pub(super) fn set(&mut self, path: &str, value: Value) {
        let mut drafts = self.drafts.write();
        let draft = drafts.entry(self.id.clone()).or_insert_with(|| Draft {
            base: self.base.clone(),
            value: self.base.as_ref().clone(),
        });
        assign(&mut draft.value, path, value);
        if draft.value == *draft.base {
            drafts.remove(&self.id);
        }
    }

    /// Take a value back, as if nobody had filled in this field.
    pub(super) fn clear(&mut self, path: &str) {
        let mut drafts = self.drafts.write();
        let Some(draft) = drafts.get_mut(&self.id) else {
            return;
        };
        if let Some((parent, name)) = path.rsplit_once('/')
            && let Some(object) = draft.value.pointer_mut(parent)
            && let Some(object) = object.as_object_mut()
        {
            object.remove(&unescape(name));
        }
        if draft.value == *draft.base {
            drafts.remove(&self.id);
        }
    }
}

fn operation_schema(schema: &Value) -> Definition {
    Definition {
        version: 1,
        json_schema: schema.clone(),
        references: BTreeMap::new(),
        players: vec![],
        migrations: BTreeMap::new(),
        rhythm: None,
    }
}

fn empty(definition: &Definition, fields: &[Field]) -> Value {
    let mut value = json!({});
    for field in fields {
        if field.path.split('/').any(|p| p == "*") {
            continue;
        }
        let Some(node) = definition.field(&field.path) else {
            continue;
        };
        let default = node.get("default").cloned().or_else(|| {
            if field.reorder_by.is_some() {
                Some(json!([]))
            } else if node["type"] == "boolean" {
                Some(json!(false))
            } else {
                None
            }
        });
        if let Some(default) = default {
            assign(&mut value, &field.path, default);
        }
    }
    value
}

fn validate_field(definition: &Definition, field: &Field) -> Result<(), ApiError> {
    let path = &field.path;
    let Some(schema) = definition.field(path) else {
        return Err(invalid(format!("This form has no field at {path}.")));
    };
    if let Some(picker) = &field.picker
        && definition.references.get(path) != Some(picker)
        && schema["x-atoll-type"].as_str() != Some(picker)
    {
        return Err(invalid(format!(
            "The picker for {} has the wrong type.",
            field.label
        )));
    }
    if field.reorder_by.is_some() && schema["type"] != "array" {
        return Err(invalid(format!("{} is not a list.", field.label)));
    }
    // A description never gets Studio's credential controls, even when it
    // names a different label or the field is nested.
    for key in path.split('/').skip(1) {
        let name = unescape(key);
        let probe = json!({(name.clone()):true});
        if console::public_copy(&probe, &Value::Null) != probe {
            return Err(invalid(
                "Use the dedicated settings page for private values.",
            ));
        }
    }
    if schema["writeOnly"] == true || schema["format"] == "password" {
        return Err(invalid(
            "Use the dedicated settings page for private values.",
        ));
    }
    Ok(())
}

impl Form {
    fn prepare(
        block: &Block,
        doc: &Description,
        catalog: &Catalog,
        snapshot: &Snapshot,
        drafts: &Drafts,
    ) -> Result<Self, ApiError> {
        let (definition, fields, source, entry) = match &block.widget {
            Widget::Form {
                definition,
                source,
                fields,
            } => {
                let schema = doc
                    .definitions
                    .get(definition)
                    .ok_or_else(|| invalid(format!("The type {definition} is unavailable.")))?;
                if let Some(path) = source {
                    let alias = path.split('.').next().unwrap_or_default();
                    if snapshot.redacted.contains(alias) {
                        return Err(invalid(
                            "Open the full editor to change an entry with private fields.",
                        ));
                    }
                    let record = snapshot.value(alias)?;
                    if record["schema"]
                        .as_str()
                        .is_some_and(|id| id != definition.as_str())
                        || record["schema_version"]
                            .as_u64()
                            .is_some_and(|version| version != u64::from(schema.version))
                        || record["tombstone"] == true
                        || !record["missing_part"].is_null()
                    {
                        return Err(invalid(
                            "Choose an editable entry of this type and version.",
                        ));
                    }
                }
                (schema.clone(), fields, source.as_deref(), true)
            }
            Widget::OperationForm { operation, fields } => {
                let op = catalog.get(operation).ok_or_else(|| missing(operation))?;
                (operation_schema(&op.input_schema), fields, None, false)
            }
            _ => return Err(invalid("Choose a form.")),
        };
        let mut valid = vec![];
        let mut problem = None;
        for field in fields {
            match validate_field(&definition, field) {
                Ok(()) => valid.push(field.clone()),
                Err(error) => {
                    problem.get_or_insert(error.message);
                }
            }
        }
        let base = match source {
            Some(path) => snapshot.value(path)?.clone(),
            None => empty(&definition, &valid),
        };
        if !base.is_object() {
            return Err(invalid("This form needs an object to edit."));
        }
        if console::public_copy(&base, &definition.json_schema) != base {
            return Err(invalid(
                "Open the full editor to change an entry with private fields.",
            ));
        }
        let draft = if let Some(draft) = drafts.get(&block.id) {
            if *draft.base != base {
                problem = Some("This entry changed while you were editing. Discard your edits to load the new version.".into());
            }
            draft.clone()
        } else {
            Draft::new(base)
        };
        Ok(Self {
            definition,
            fields: valid,
            draft,
            entry,
            problem,
        })
    }

    fn binding(&self) -> Result<Value, ApiError> {
        if let Some(message) = &self.problem {
            return Err(invalid(message));
        }
        if self.entry {
            Ok(json!({"payload":self.draft.value,"changes":self.draft.changes()}))
        } else {
            Ok(self.draft.value.clone())
        }
    }
}

/// Resolve all forms before rendering, including those after their action.
pub(super) fn prepare(
    doc: &Description,
    catalog: &Catalog,
    snapshot: &mut Snapshot,
    drafts: &Drafts,
) -> Prepared {
    forms(&doc.page.blocks)
        .into_iter()
        .map(|block| {
            let form = Form::prepare(block, doc, catalog, snapshot, drafts);
            if let Widget::OperationForm { fields, .. } = &block.widget {
                let labels = fields.iter().map(|field| {
                    let name = field.path.trim_start_matches('/').replace('/', ".");
                    (name, field.label.clone())
                });
                let id = block.id.clone();
                snapshot.operation_forms.insert(id, labels.collect());
            }
            let answer = form.as_ref().map_err(Clone::clone).and_then(Form::binding);
            snapshot
                .sources
                .entry(block.id.clone())
                .or_default()
                .update(answer.map(Rc::new));
            (block.id.clone(), form)
        })
        .collect()
}

fn choices(family: &str, rows: Vec<Value>, changes: &[Value]) -> Vec<Choice> {
    let mut names = BTreeMap::new();
    for row in &rows {
        if let (Some(id), Some(label)) = (row["id"].as_str(), row["key"].as_str())
            && row["tombstone"] != true
        {
            names.insert(id, label);
        }
    }
    for change in changes {
        let Some(id) = change["id"].as_str() else {
            continue;
        };
        names.remove(id);
        let after = &change["after"];
        if after["schema"] == family
            && after["tombstone"] != true
            && let Some(key) = after["key"].as_str()
        {
            names.insert(id, key);
        }
    }
    let mut result = names
        .into_iter()
        .map(|(id, name)| Choice::new(id, name))
        .collect::<Vec<_>>();
    result.sort_by(|a, b| a.label.cmp(&b.label));
    result
}

/// The types whose entries stand in a column of a table.
fn listed(page: &Page, catalog: &Catalog) -> BTreeSet<String> {
    let mut families = BTreeSet::new();
    let mut pending: Vec<_> = page.blocks.iter().collect();
    while let Some(block) = pending.pop() {
        match &block.widget {
            Widget::Section { children } | Widget::Details { children } => pending.extend(children),
            Widget::Table {
                read,
                rows,
                entries: None,
                columns,
            } => {
                let call = page.reads.get(read);
                let Some(op) = call.and_then(|call| catalog.get(&call.operation)) else {
                    continue;
                };
                families.extend(columns.iter().filter_map(|column| {
                    let schema = cell(&op.output_schema, rows.as_deref(), &column.field)?;
                    Some(schema["x-atoll-type"].as_str()?.to_owned())
                }));
            }
            _ => {}
        }
    }
    families.remove(PLAYER);
    families
}

/// The same reference index and draft overlay as the Kraken editor. Query
/// each family once, never once per repeated member.
pub(super) async fn pickers(
    doc: &Description,
    catalog: &Catalog,
    snapshot: &Snapshot,
    session: Session,
) -> Options {
    let mut families = BTreeSet::new();
    for block in forms(&doc.page.blocks) {
        let Ok(form) = Form::prepare(block, doc, catalog, snapshot, &Drafts::new()) else {
            continue;
        };
        families.extend(form.fields.into_iter().filter_map(|field| field.picker));
    }
    families.extend(listed(&doc.page, catalog));
    let mut result = Options::new();
    if families.is_empty() {
        return result;
    }
    let client = session.client.peek().clone();
    let can = |name: &str| catalog.get(name).is_some_and(|op| op.risk == Risk::Read);
    let changes = match snapshot.value("selection.draft_id") {
        Ok(id) if can("kraken.draft.diff") => {
            kraken::collect(&client, "kraken.draft.diff", json!({"draft_id":id})).await
        }
        Ok(_) => Err(missing("kraken.draft.diff")),
        _ => Ok(vec![]),
    };
    if changes
        .as_ref()
        .is_err_and(|e| e.code == ErrorCode::Unauthorized)
    {
        session.expired.call(());
        return result;
    }
    for family in families {
        let rows = if family == PLAYER {
            // The field looks for the name that somebody types. A network can
            // know more players than any list could show.
            let open = can(player::SEARCH);
            open.then(Vec::new).ok_or_else(|| missing(player::SEARCH))
        } else if !can("kraken.entry.search") {
            Err(missing("kraken.entry.search"))
        } else if let Ok(changes) = &changes {
            kraken::collect(&client, "kraken.entry.search", json!({"schema":family}))
                .await
                .map(|rows| choices(&family, rows, changes))
        } else {
            Err(invalid("Couldn’t load the draft’s references."))
        };
        if rows
            .as_ref()
            .is_err_and(|e| e.code == ErrorCode::Unauthorized)
        {
            session.expired.call(());
            return Options::new();
        }
        result.insert(family, rows);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_types::OperationDescriptor;

    fn quest() -> (Description, Snapshot, Value) {
        let page: Value = serde_json::from_str(include_str!(
            "../../../../../examples/parts/beacon-quests/studio/quest-form.json"
        ))
        .unwrap();
        let definition: Value = serde_json::from_str(include_str!(
            "../../../../../examples/parts/beacon-quests/types/quest.json"
        ))
        .unwrap();
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../../../examples/parts/beacon-quests/tests/lighthouse.json"
        ))
        .unwrap();
        let doc = Description::parse(
            json!({"page":page,"definitions":{"trail.quest":definition}}),
            "quest_form",
        )
        .unwrap();
        let mut snapshot = Snapshot::default();
        snapshot.put(
            "draft",
            json!({"schema":"trail.quest","schema_version":1,"payload":fixture["quest"]}),
        );
        snapshot.put(
            "selection",
            json!({"draft_id":"draft","id":"entry","edit_version":6}),
        );
        (doc, snapshot, fixture["quest"].clone())
    }

    fn descriptor(name: &str, input: Value) -> OperationDescriptor {
        OperationDescriptor {
            name: name.into(),
            version: 1,
            summary: "Update".into(),
            description: String::new(),
            capability: "garden.write".into(),
            risk: Risk::Write,
            idempotent: true,
            supports_plan: true,
            input_schema: input,
            output_schema: json!({}),
        }
    }

    #[test]
    fn one_changed_condition_preserves_the_rest_and_uses_the_selected_version() {
        let (doc, mut snapshot, original) = quest();
        let mut draft = Draft::new(original.clone());
        assert!(assign(&mut draft.value, "/steps/1/condition", json!("win")));
        let drafts = Drafts::from([("quest".into(), draft)]);
        let forms = prepare(&doc, &Catalog::new(), &mut snapshot, &drafts);
        assert!(forms["quest"].as_ref().unwrap().problem.is_none());
        let Widget::Action { call, .. } = &doc.page.blocks[2].widget else {
            panic!("missing save action")
        };
        let op = descriptor(
            &call.operation,
            json!({"properties":{"draft_id":{},"id":{},"expected":{},"edits":{}}}),
        );
        let mut expected = original.clone();
        expected["steps"][1]["condition"] = json!("win");
        assert_eq!(snapshot.value("quest.payload").unwrap(), &expected);
        assert_eq!(
            snapshot.input(call, &op).unwrap(),
            json!({
                "draft_id":"draft","id":"entry","expected":6,
                "edits":[{"path":"/steps","value":expected["steps"]}]
            })
        );
        let mut concurrent = original;
        concurrent["title"] = json!("Race to the beacon");
        snapshot.put(
            "draft",
            json!({"schema":"trail.quest","payload":concurrent}),
        );
        prepare(&doc, &Catalog::new(), &mut snapshot, &drafts);
        assert!(
            snapshot
                .input(call, &op)
                .unwrap_err()
                .message
                .contains("changed")
        );
        snapshot.redacted.insert("draft".into());
        assert!(prepare(&doc, &Catalog::new(), &mut snapshot, &drafts)["quest"].is_err());
    }

    #[test]
    fn typed_nested_arguments_require_the_operation_and_never_ask_for_secrets() {
        let doc = Description::parse(json!({"page":{
            "title":"Orders","address":"orders","version":1,"reads":{},
            "blocks":[
                {"id":"send","label":"Send","widget":{"kind":"action","call":{"operation":"garden.order",
                    "arguments":{"order":"settings.order","rush":"settings.rush","note":"settings.note"}}}},
                {"id":"settings","label":"Order","widget":{"kind":"operation_form","operation":"garden.order",
                    "fields":[{"path":"/order/quantity","label":"Quantity"},{"path":"/rush","label":"Rush"},{"path":"/note","label":"Note"}]}}
            ]
        }}),"orders").unwrap();
        let op = descriptor(
            "garden.order",
            json!({"type":"object","required":["order","rush"],
            "properties":{"rush":{"type":"boolean"},"note":{"type":"string"},
                "order":{"type":"object","properties":{"quantity":{"type":"integer"},"token":{"type":"string"}}}}}),
        );
        let Widget::Action { call, .. } = &doc.page.blocks[0].widget else {
            panic!("missing order action")
        };
        let mut snapshot = Snapshot::default();
        prepare(&doc, &Catalog::new(), &mut snapshot, &Drafts::new());
        assert_eq!(
            snapshot.input(call, &op).unwrap_err().code,
            ErrorCode::Forbidden
        );
        let catalog = Catalog::from([(op.name.clone(), op.clone())]);
        let prepared = prepare(&doc, &catalog, &mut snapshot, &Drafts::new());
        let mut draft = prepared["settings"].as_ref().unwrap().draft.clone();
        assert!(assign(&mut draft.value, "/order/quantity", json!(5)));
        let drafts = Drafts::from([("settings".into(), draft)]);
        prepare(&doc, &catalog, &mut snapshot, &drafts);
        assert_eq!(
            snapshot.input(call, &op).unwrap(),
            json!({"rush":false,"order":{"quantity":5}})
        );
        let secret = Field {
            path: "/order/token".into(),
            label: "Note".into(),
            picker: None,
            reorder_by: None,
        };
        assert!(validate_field(&operation_schema(&op.input_schema), &secret).is_err());
    }

    #[test]
    fn choices_follow_draft_renames_removals_and_new_entries_of_this_type() {
        let rows = vec![
            json!({"id":"first","key":"old"}),
            json!({"id":"gone","key":"past"}),
        ];
        let changes = [
            json!({"id":"first","after":{"key":"new","schema":"garden.map"}}),
            json!({"id":"gone","after":{"key":"past","schema":"garden.map","tombstone":true}}),
            json!({"id":"other","after":{"key":"no","schema":"garden.tool"}}),
            json!({"id":"fresh","after":{"key":"added","schema":"garden.map"}}),
        ];
        assert_eq!(
            choices("garden.map", rows, &changes),
            [Choice::new("fresh", "added"), Choice::new("first", "new")]
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_example_draws_repeated_fields_and_a_preview_without_dumping_hidden_data() {
        fn page() -> Element {
            let (doc, mut snapshot, mut original) = quest();
            original["unlisted"] = json!("not on the form");
            snapshot.put("draft", json!({"payload":original}));
            let prepared = prepare(&doc, &Catalog::new(), &mut snapshot, &Drafts::new());
            let form = prepared["quest"].as_ref().unwrap();
            let options = Options::from([
                (
                    "atoll.map".into(),
                    Ok(vec![Choice::new(
                        original["steps"][0]["map"].as_str().unwrap(),
                        "North shore",
                    )]),
                ),
                ("trail.place".into(), Ok(vec![])),
                ("atoll.reward".into(), Ok(vec![])),
            ]);
            let mut view = super::super::controls::Controls {
                id: "quest",
                form,
                drafts: use_signal(Drafts::new),
                options: &options,
                disabled: false,
                preview: false,
            };
            let editor = view.render("Quest");
            view.preview = true;
            rsx! { {editor} {view.render("Player preview")} }
        }
        let mut dom = VirtualDom::new(page);
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        for label in [
            "Light the beacon",
            "What counts",
            "Move down",
            "North shore",
            "Player preview",
        ] {
            assert!(html.contains(label), "{label}");
        }
        assert!(!html.contains("not on the form"));
    }
}
