//! A page is data. Labels are plain text. Bindings select values from a
//! permitted read, form, selection or host context. There is no expression
//! evaluator or author-defined browser code.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{name, qualified};

/// Characters of a title or label. Navigation, tables and buttons are narrow.
pub(crate) const LABEL: usize = 80;
/// Characters of a message, which can also say what to do next.
pub(crate) const SENTENCE: usize = 200;
/// A picker of this type finds a player by name. Others offer the entries of
/// their type.
pub const PLAYER: &str = "atoll.player";
/// Whom staff choose above the page. Only a page that binds it has the field.
const SELECTED_PLAYER: &str = "selection.player";

/// Existing Studio destinations. A part cannot create a new top-level area.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Area {
    /// Network overview.
    Home,
    /// Games and their trials.
    Games,
    /// Running servers.
    Servers,
    /// Player and staff work.
    Players,
    /// Authoring and review.
    #[default]
    Content,
    /// Places and builds.
    Maps,
    /// Network configuration.
    Settings,
}

/// One call described by named inputs. The host resolves these bindings and
/// enforces the registered schema, grants, plans and confirmation rules.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Call {
    /// Registered operation.
    pub operation: String,
    /// Argument name to field path, e.g. `draft_id` to `selection.id`.
    #[serde(default)]
    pub arguments: BTreeMap<String, String>,
    /// Literal string arguments, such as a filter on the schema ID.
    #[serde(default)]
    pub constants: BTreeMap<String, String>,
}

/// Optional text overrides. Studio supplies each omitted label and keeps
/// stale data visibly marked even when a page supplies its own text.
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct States {
    /// Read in progress.
    #[schemars(length(max = SENTENCE))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loading: Option<String>,
    /// No rows.
    #[schemars(length(max = SENTENCE))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub empty: Option<String>,
    /// Last known result.
    #[schemars(length(max = SENTENCE))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stale: Option<String>,
    /// Failure with recovery advice.
    #[schemars(length(max = SENTENCE))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl States {
    fn labels(&self) -> impl Iterator<Item = &str> {
        [&self.loading, &self.empty, &self.stale, &self.error]
            .into_iter()
            .filter_map(Option::as_deref)
    }

    fn is_empty(&self) -> bool {
        self.labels().next().is_none()
    }
}

/// A reusable description rendered by Studio on demand.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Page {
    /// Positive revision of this view.
    #[schemars(range(min = 1))]
    pub version: u32,
    /// Heading and navigation label.
    #[schemars(length(max = LABEL))]
    pub title: String,
    /// One slug under the protected parts route.
    pub address: String,
    /// Where navigation shows the page.
    #[serde(default)]
    pub area: Area,
    /// Named, individually authorized data sources.
    pub reads: BTreeMap<String, Call>,
    /// Omit to use Studio's loading and recovery text.
    #[serde(default, skip_serializing_if = "States::is_empty")]
    pub states: States,
    /// Reading order.
    pub blocks: Vec<Block>,
}

/// A stable, independently replaceable control.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Block {
    /// Permanent within the page.
    pub id: String,
    /// Accessible name.
    #[schemars(length(max = LABEL))]
    pub label: String,
    /// Built-in renderer and its data.
    pub widget: Widget,
}

/// A table column survives reordering and local changes.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Column {
    /// Permanent within this table.
    pub id: String,
    /// Visible heading.
    #[schemars(length(max = LABEL))]
    pub label: String,
    /// Field of the current row.
    pub field: String,
}

/// Closed set of controls. Actions go through the trusted operation client.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Widget {
    /// Group related controls.
    Section {
        /// Ordered controls.
        children: Vec<Block>,
    },
    /// Disclose detail on request.
    Details {
        /// Ordered controls.
        children: Vec<Block>,
    },
    /// Rows from a single batched read. A column whose field holds an entry,
    /// marked with `x-atoll-type` in the output of the operation, shows its
    /// name and leads to it.
    Table {
        /// Name in the page's reads.
        read: String,
        /// Collection within the result, defaulting to the whole result.
        rows: Option<String>,
        /// Show every entry of this type, with its state and a button for a
        /// new one, instead of only the rows of the read. The field of the
        /// first column says which entry a row of the read is about. An entry
        /// without a row has zero in every column of numbers.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        entries: Option<String>,
        /// Visible columns in order.
        columns: Vec<Column>,
    },
    /// A single reading.
    Figure {
        /// Name in the page's reads.
        read: String,
        /// Result field.
        field: String,
    },
    /// A section of a type's generated editor.
    Form {
        /// Type to edit.
        definition: String,
        /// Read and field to edit, e.g. `draft.payload`. Omit for a new value.
        source: Option<String>,
        /// Ordered field paths, including nested list controls.
        fields: Vec<Field>,
    },
    /// Collect typed arguments for a registered operation. A separate action
    /// binds each argument to `form_id.argument`. The host handles approval.
    OperationForm {
        /// Operation whose input schema describes these fields.
        operation: String,
        /// Editable paths within the operation input.
        fields: Vec<Field>,
    },
    /// Preview unsaved changes in this form.
    Preview {
        /// Form block ID.
        form: String,
    },
    /// Open an authorized action. A part never renders confirmation itself.
    Action {
        /// Operation and arguments.
        call: Call,
        /// At most one primary button on a page.
        #[serde(default)]
        primary: bool,
    },
}

/// Editor control for a JSON Pointer pattern in a value or operation input.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Field {
    /// Use * to descend through each member of a repeated object.
    pub path: String,
    /// Accessible field label.
    #[schemars(length(max = LABEL))]
    pub label: String,
    /// Reference family of a picker, or `atoll.player` for an input of an
    /// operation that names a player. Must agree with the type.
    pub picker: Option<String>,
    /// Stable member key of a reorderable list.
    pub reorder_by: Option<String>,
}

/// Schema of a field in a table's rows, from the output of the operation that
/// is read. A field with an entry is marked with `x-atoll-type`.
pub fn cell<'a>(output: &'a Value, rows: Option<&str>, field: &str) -> Option<&'a Value> {
    let step = |node: &'a Value, name: &str| node.get("properties")?.get(name);
    let mut path = rows.into_iter().flat_map(|path| path.split('.'));
    let row = path.try_fold(output, step)?.get("items")?;
    field.split('.').try_fold(row, step)
}

/// Structural JSON Schema. Cross-file links are checked separately.
pub fn schema() -> schemars::Schema {
    schemars::schema_for!(Page)
}

/// Every control in reading order, including those inside a section.
fn all(blocks: &[Block]) -> Vec<&Block> {
    let mut found = Vec::new();
    let mut todo: Vec<_> = blocks.iter().rev().collect();
    while let Some(block) = todo.pop() {
        if let Widget::Section { children } | Widget::Details { children } = &block.widget {
            todo.extend(children.iter().rev());
        }
        found.push(block);
    }
    found
}

/// Studio asks for these on its own pages only. Compare letters and digits, so
/// that neither a hyphen nor an invisible character hides a word.
pub(crate) fn credentials(text: &str) -> bool {
    const WORDS: [&str; 12] = [
        "password",
        "passphrase",
        "passcode",
        "recoverycode",
        "signincode",
        "logincode",
        "onetimecode",
        "verificationcode",
        "passwort",
        "kennwort",
        "wiederherstellungscode",
        "anmeldecode",
    ];
    let letters = text.chars().filter(|c| c.is_alphanumeric());
    let plain: String = letters.flat_map(char::to_lowercase).collect();
    WORDS.iter().any(|word| plain.contains(word))
}

pub(crate) const CREDENTIALS: &str = "Choose other words. Only Studio's own pages ask for a password, a passphrase, a recovery code or a sign-in code";

pub(crate) fn too_long(text: &str, limit: usize) -> Option<String> {
    (text.chars().count() > limit).then(|| format!("Use at most {limit} characters in this text"))
}

fn remaining(
    blocks: &[Block],
    sources: &BTreeSet<String>,
    usable: &impl Fn(&Call) -> bool,
) -> Vec<Block> {
    let mut kept = Vec::new();
    for block in blocks {
        let mut block = block.clone();
        let keep = match &mut block.widget {
            Widget::Section { children } | Widget::Details { children } => {
                *children = remaining(children, sources, usable);
                !children.is_empty()
            }
            Widget::Table { read, .. } | Widget::Figure { read, .. } => sources.contains(read),
            Widget::Form { .. } | Widget::OperationForm { .. } => sources.contains(&block.id),
            Widget::Preview { form } => sources.contains(form),
            Widget::Action { call, .. } => {
                usable(call)
                    && call.arguments.values().all(|path| {
                        let source = root(path);
                        reserved(source) || sources.contains(source)
                    })
            }
        };
        if keep {
            kept.push(block);
        }
    }
    kept
}

impl Page {
    /// Operations behind this page's reads, forms and actions.
    pub fn operations(&self) -> BTreeSet<&str> {
        let calls = self.reads.values().map(|call| call.operation.as_str());
        let controls = all(&self.blocks)
            .into_iter()
            .filter_map(|block| match &block.widget {
                Widget::OperationForm { operation, .. } => Some(operation.as_str()),
                Widget::Action { call, .. } => Some(call.operation.as_str()),
                _ => None,
            });
        calls.chain(controls).collect()
    }

    /// Types that this page edits. Studio needs their schemas.
    pub fn definitions(&self) -> BTreeSet<&str> {
        all(&self.blocks)
            .into_iter()
            .filter_map(|block| match &block.widget {
                Widget::Form { definition, .. } => Some(definition.as_str()),
                _ => None,
            })
            .collect()
    }

    /// Every text that the page puts on the screen, with its control and the
    /// characters that it can have.
    fn texts(&self) -> Vec<(&str, &str, usize)> {
        let mut texts = vec![("title", self.title.as_str(), LABEL)];
        let states = self.states.labels();
        texts.extend(states.map(|text| ("states", text, SENTENCE)));
        for block in all(&self.blocks) {
            let mut labels = vec![&block.label];
            match &block.widget {
                Widget::Table { columns, .. } => {
                    labels.extend(columns.iter().map(|column| &column.label));
                }
                Widget::Form { fields, .. } | Widget::OperationForm { fields, .. } => {
                    labels.extend(fields.iter().map(|field| &field.label));
                }
                _ => {}
            }
            let labels = labels.into_iter();
            texts.extend(labels.map(|text| (block.id.as_str(), text.as_str(), LABEL)));
        }
        texts
    }

    fn picks(&self, wanted: impl Fn(&str) -> bool) -> bool {
        all(&self.blocks).into_iter().any(|block| {
            matches!(&block.widget, Widget::Form { fields, .. } | Widget::OperationForm { fields, .. }
                if fields.iter().any(|field| field.picker.as_deref().is_some_and(&wanted)))
        })
    }

    /// Whether the page lists other entries, in a form or in a table.
    pub fn picks_entries(&self) -> bool {
        self.picks(|family| family != PLAYER)
            || all(&self.blocks).into_iter().any(|block| {
                matches!(
                    block.widget,
                    Widget::Table {
                        entries: Some(_),
                        ..
                    }
                )
            })
    }

    /// Whether staff find a player by name, in a form or above the page.
    pub fn picks_players(&self) -> bool {
        self.picks(|family| family == PLAYER) || self.about_player()
    }

    /// Whether the page is about one player, whom staff choose above it.
    pub fn about_player(&self) -> bool {
        let controls = all(&self.blocks).into_iter();
        let actions = controls.filter_map(|block| match &block.widget {
            Widget::Action { call, .. } => Some(call),
            _ => None,
        });
        let mut calls = self.reads.values().chain(actions);
        calls.any(|call| call.arguments.values().any(|path| path == SELECTED_PLAYER))
    }

    /// The page as somebody sees it who can use only some operations. Each
    /// control goes together with the operation or the read that it needs,
    /// and so does a read that nothing shows any more. None if nothing is
    /// left to see.
    pub fn only(&self, allowed: impl Fn(&str) -> bool) -> Option<Self> {
        let mut page = self.clone();
        let mut sources: BTreeSet<String> = page.reads.keys().cloned().collect();
        loop {
            let before = page.reads.len();
            page.reads.retain(|_, call| {
                allowed(&call.operation)
                    && call.arguments.values().all(|path| {
                        let source = root(path);
                        reserved(source) || sources.contains(source)
                    })
            });
            sources.retain(|name| page.reads.contains_key(name));
            if page.reads.len() == before {
                break;
            }
        }
        for block in all(&self.blocks) {
            let keep = match &block.widget {
                Widget::Form { source, .. } => source
                    .as_ref()
                    .is_none_or(|path| sources.contains(root(path))),
                Widget::OperationForm { operation, .. } => allowed(operation),
                _ => false,
            };
            if keep {
                sources.insert(block.id.clone());
            }
        }
        page.blocks = remaining(&self.blocks, &sources, &|call| allowed(&call.operation));
        let mut todo = Vec::new();
        for block in all(&page.blocks) {
            match &block.widget {
                Widget::Table { read, .. } | Widget::Figure { read, .. } => {
                    todo.push(read.clone());
                }
                Widget::Form {
                    source: Some(path), ..
                } => todo.push(root(path).to_owned()),
                Widget::Action { call, .. } => {
                    todo.extend(call.arguments.values().map(|path| root(path).to_owned()));
                }
                _ => {}
            }
        }
        let mut shown = BTreeSet::new();
        while let Some(name) = todo.pop() {
            if let Some(call) = page.reads.get(&name)
                && shown.insert(name)
            {
                todo.extend(call.arguments.values().map(|path| root(path).to_owned()));
            }
        }
        page.reads.retain(|name, _| shown.contains(name));
        (!page.blocks.is_empty()).then_some(page)
    }

    /// Report invalid controls and bindings as (field or ID, explanation).
    pub fn validate(&self, issue: &mut impl FnMut(&str, &str)) {
        if self.version == 0 || !name(&self.address) || self.title.trim().is_empty() {
            issue(
                "address",
                "Give the page a version, title and one lowercase address",
            );
        }
        if self.states.labels().any(|label| label.trim().is_empty()) {
            issue(
                "states",
                "Give each custom state a label or omit it to use Studio's text",
            );
        }
        for (id, text, limit) in self.texts() {
            if credentials(text) {
                issue(id, CREDENTIALS);
            }
            if let Some(message) = too_long(text, limit) {
                issue(id, &message);
            }
        }
        // Keep the first render small and prevent a request per row.
        if self.blocks.is_empty() || self.reads.len() > 16 {
            issue("blocks", "Add controls and use at most 16 batched reads");
        }
        let mut graph = BTreeMap::new();
        for (alias, call) in &self.reads {
            if !name(alias) || reserved(alias) || !call.valid() {
                issue(
                    alias,
                    "Name the read and bind it to a dotted operation and named arguments",
                );
            }
            let mut needs = BTreeSet::new();
            for path in call.arguments.values() {
                let source = root(path);
                if self.reads.contains_key(source) {
                    needs.insert(source);
                } else if !reserved(source) {
                    issue(path, "Bind this argument to a read, selection or context");
                }
            }
            graph.insert(alias.as_str(), needs);
        }
        if crate::resolve::ordered(graph).is_err() {
            issue("reads", "Remove the cycle between page reads");
        }
        let mut ids = BTreeSet::new();
        let mut primary = false;
        let mut todo: Vec<_> = self.blocks.iter().map(|b| (b, 1)).collect();
        let mut forms = BTreeMap::new();
        let mut previews = vec![];
        let mut actions = vec![];
        while let Some((block, depth)) = todo.pop() {
            let id = &block.id;
            if !name(id) || !ids.insert(id) || block.label.trim().is_empty() {
                issue(id, "Give each control a distinct stable ID and label");
            }
            // Bound layout work, keyboard traversal and nested disclosures.
            if ids.len() > 128 || depth > 8 {
                issue(id, "Use at most 128 controls and eight levels");
                break;
            }
            match &block.widget {
                Widget::Section { children } | Widget::Details { children } => {
                    todo.extend(children.iter().map(|child| (child, depth + 1)));
                }
                Widget::Table {
                    read,
                    rows,
                    entries,
                    columns,
                } => {
                    if !self.reads.contains_key(read) {
                        issue(read, "Name a read from this page");
                    }
                    if entries.as_ref().is_some_and(|id| !qualified(id)) {
                        issue(id, "Name the type whose entries fill the table");
                    }
                    if rows.as_ref().is_some_and(|field| !binding(field)) {
                        issue(id, "Choose a list field for the table");
                    }
                    let mut keys = BTreeSet::new();
                    if columns.is_empty()
                        || columns.len() > 32
                        || columns.iter().any(|c| {
                            !name(&c.id)
                                || !keys.insert(&c.id)
                                || c.label.trim().is_empty()
                                || !binding(&c.field)
                        })
                    {
                        issue(id, "Use 1 to 32 distinct named columns bound to row fields");
                    }
                }
                Widget::Figure { read, field } => {
                    if !self.reads.contains_key(read) || !binding(field) {
                        issue(id, "Name a page read and a result field");
                    }
                }
                Widget::Form {
                    definition: target,
                    fields,
                    ..
                }
                | Widget::OperationForm {
                    operation: target,
                    fields,
                } => {
                    forms.insert(id.as_str(), &block.widget);
                    if reserved(id) || self.reads.contains_key(id) {
                        issue(
                            id,
                            "Give the form a name distinct from reads, selection and context",
                        );
                    }
                    if let Widget::Form {
                        source: Some(path), ..
                    } = &block.widget
                        && (!binding(path) || !self.reads.contains_key(root(path)))
                    {
                        issue(path, "Choose a page read for the form's initial value");
                    }
                    if !qualified(target) || fields.is_empty() {
                        issue(id, "Name the form's type or operation and its fields");
                    }
                    let mut paths = BTreeSet::new();
                    for field in fields {
                        if field.label.trim().is_empty()
                            || !crate::documents::pointer(&field.path)
                            || !paths.insert(&field.path)
                            || field.picker.as_ref().is_some_and(|p| !qualified(p))
                            || field.reorder_by.as_ref().is_some_and(|key| !name(key))
                        {
                            issue(
                                &field.path,
                                "Label each field and give it a distinct path and valid picker or reorder key",
                            );
                        }
                    }
                }
                Widget::Preview { form } => previews.push(form),
                Widget::Action {
                    call,
                    primary: is_primary,
                } => {
                    actions.push(call);
                    if !call.valid() {
                        issue(
                            id,
                            "Bind the action to a dotted operation and named arguments",
                        );
                    }
                    if *is_primary && std::mem::replace(&mut primary, true) {
                        issue(id, "Choose one primary action");
                    }
                }
            }
        }
        for call in actions {
            for (argument, path) in &call.arguments {
                let source = root(path);
                if let Some(Widget::OperationForm { operation, fields }) = forms.get(source) {
                    // A nested control such as /order/quantity contributes to
                    // the single top-level order argument.
                    if operation != &call.operation
                        || path.split_once('.').map(|(_, field)| field) != Some(argument.as_str())
                        || !fields
                            .iter()
                            .any(|f| f.path.split('/').nth(1) == Some(argument.as_str()))
                    {
                        issue(
                            path,
                            "Bind this form to the same operation and a matching input field",
                        );
                    }
                } else if !reserved(source)
                    && !self.reads.contains_key(source)
                    && !forms.contains_key(source)
                {
                    issue(
                        path,
                        "Bind this argument to a read, form, selection or context",
                    );
                }
            }
        }
        for form in previews {
            if !forms.contains_key(form.as_str()) {
                issue(form, "Preview a form from this page");
            }
        }
    }
}

fn reserved(source: &str) -> bool {
    matches!(source, "selection" | "context")
}

fn root(path: &str) -> &str {
    path.split_once('.').map_or(path, |(first, _)| first)
}

fn binding(s: &str) -> bool {
    s.split('.').all(name)
}

impl Call {
    fn valid(&self) -> bool {
        qualified(&self.operation)
            && self.arguments.iter().all(|(k, v)| name(k) && binding(v))
            && self
                .constants
                .keys()
                .all(|k| name(k) && !self.arguments.contains_key(k))
    }
}
