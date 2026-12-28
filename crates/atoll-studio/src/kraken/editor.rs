//! Schema and entry editing for one authenticated network and environment.

mod designer;
mod fields;
mod guard;
mod merge;
mod picture;
mod undo;

use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

use atoll_types::{ApiError, ErrorCode};
use atoll_ui::{
    Button, ButtonVariant, Choice, CodeBlock, ContextMenu, ControlSize, Fieldset, Glyph, MenuItem,
    Select, StructuredView, Tabs, TextField, TextKind, Toggle,
    page::{CopyField, Details, PageHead, PageTab, PageTabs},
};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{Cms, View, explorer::Start, review::Preview};
pub(super) use designer::Designer;
use fields::{Body, Definition, Form, Node};
pub(crate) use guard::{Guard, use_guard};
use guard::{LeavePrompt, use_edits};
use merge::{Conflict, Merge};
pub(crate) use picture::register;
use undo::Handoff;

pub(super) fn use_undo_handoff() {
    let undo = use_signal(|| None::<Handoff>);
    use_context_provider(|| undo);
}

fn child(path: &str, name: &str) -> String {
    format!("{path}/{}", name.replace('~', "~0").replace('/', "~1"))
}

fn required(schema: &Value, name: &str) -> bool {
    schema["required"]
        .as_array()
        .is_some_and(|fields| fields.iter().any(|field| field == name))
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().into()
}

fn display(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned)
}

fn key_error(key: &str) -> Option<String> {
    let valid = |s: &str| {
        !matches!(s, "" | "." | "..")
            && s.bytes().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
            })
    };
    if key.len() <= 256
        && key
            .split_once(':')
            .is_some_and(|(namespace, path)| valid(namespace) && path.split('/').all(valid))
    {
        None
    } else {
        Some("Use a lowercase namespace and path, such as hub:welcome.".into())
    }
}

#[derive(Clone, Default, PartialEq)]
struct Record {
    id: String,
    key: String,
    draft: String,
    expected: u64,
    head: Option<u64>,
    base: Value,
    candidate: Option<String>,
    staged: bool,
    changes: usize,
    read_only: Option<String>,
}

impl Record {
    fn request(&self, schema: &Value, payload: &Value) -> (&'static str, Value) {
        let mut input = json!({"draft_id":self.draft,"expected":self.expected});
        if self.id.is_empty() {
            input["key"] = json!(self.key);
            input["schema"] = schema["id"].clone();
            input["version"] = schema["version"].clone();
            input["payload"] = payload.clone();
            ("draft.add", input)
        } else {
            input["id"] = json!(self.id);
            input["edits"] = json!([{"path":"","value":payload}]);
            ("draft.patch", input)
        }
    }

    async fn persist(&self, cms: Cms, op: &str, input: Value) -> Result<Value, ApiError> {
        if self.id.is_empty() {
            cms.dry_run(op, input.clone()).await?;
        }
        let plan = cms.plan(op, input.clone()).await?;
        if !self.id.is_empty() && plan.impact.changes["source"]["revision"].as_u64() != self.head {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "This changed while you were editing. Check the latest version before saving.",
            ));
        }
        // A submission can happen without changing the edit version. Check
        // *after* planning so an intervening submission also invalidates the plan.
        let draft = cms
            .read("draft.get", json!({"draft_id": self.draft}))
            .await?;
        if draft["candidate"].as_str() != self.candidate.as_deref() {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "Someone changed the review. Check it before saving again.",
            ));
        }
        cms.save(op, input, plan).await
    }
}

#[derive(Clone, PartialEq)]
struct Document {
    record: Record,
    definition: Rc<Definition>,
}

async fn load(
    cms: Cms,
    schema: String,
    version: u32,
    id: String,
    draft: String,
    history: bool,
) -> Result<Document, ApiError> {
    let mut details = Value::Null;
    let mut changes = Vec::new();
    if !draft.is_empty() {
        details = cms.read("draft.get", json!({"draft_id": draft})).await?;
        changes = cms.pages("draft.diff", json!({"draft_id": draft})).await?;
    }
    let staged = !id.is_empty() && changes.iter().any(|row| row["id"] == id);
    let entry = if id.is_empty() {
        Value::Null
    } else if staged {
        cms.read("draft.entry", json!({"draft_id":draft,"id":id}))
            .await?
    } else {
        cms.read("entry.get", json!({"id":id})).await?
    };
    // History never mounts field controls. Restoring needs only the type
    // identity to return to the editor, not every possible reference target.
    let schema = if history {
        json!({"id":entry["schema"], "version":entry["schema_version"]})
    } else {
        let query = if id.is_empty() {
            json!({"schema":schema,"version":version})
        } else {
            json!({"schema":entry["schema"], "version":entry["schema_version"]})
        };
        cms.read("schema.get", query).await?
    };
    let mut targets = BTreeMap::new();
    let mut families = schema["references"]
        .as_object()
        .into_iter()
        .flat_map(|map| map.values())
        .filter_map(Value::as_str)
        .collect::<BTreeSet<_>>();
    // Kit entries are checked by the built-in validator, not a static
    // reference path. Resolve item names for all slots with one paged list.
    if !history && schema["id"] == "atoll.kit" {
        families.insert("atoll.item");
    }
    for family in families {
        let rows = cms.pages("entry.search", json!({"schema":family})).await?;
        let mut options = rows
            .iter()
            .map(|row| (text(&row["id"]), text(&row["key"])))
            .collect::<BTreeMap<_, _>>();
        for row in &changes {
            options.remove(&text(&row["id"]));
            if row["after"]["schema"] == family {
                options.insert(text(&row["id"]), text(&row["after"]["key"]));
            }
        }
        let mut values = options
            .into_iter()
            .map(|(id, key)| Choice::new(id, super::names::words(&key)))
            .collect::<Vec<_>>();
        values.sort_by(|a, b| a.label.cmp(&b.label));
        targets.insert(family.to_owned(), values);
    }
    let head = if staged {
        entry["parent"].as_u64()
    } else {
        entry["revision"].as_u64()
    };
    let read_only = if !details["agent"].is_null() {
        Some("Open Publish to copy this proposal and its references before editing.".into())
    } else if details["status"] == "discarded"
        || details["status"].is_object()
        || !details["source_release"].is_null()
        || entry["tombstone"] == true
    {
        Some("This version is locked. You can still inspect its history.".into())
    } else {
        None
    };
    let base = if id.is_empty() {
        fields::seed(&schema["json_schema"], &schema["json_schema"])
    } else {
        entry["payload"].clone()
    };
    Ok(Document {
        record: Record {
            id,
            key: text(&entry["key"]),
            draft,
            expected: details["edit_version"].as_u64().unwrap_or_default(),
            head,
            base,
            candidate: details["candidate"].as_str().map(str::to_owned),
            staged,
            changes: changes.len(),
            read_only,
        },
        definition: Rc::new(Definition { schema, targets }),
    })
}

#[component]
pub(super) fn Entry(
    schema: String,
    version: u32,
    id: String,
    draft: String,
    #[props(default)] history: bool,
) -> Element {
    let cms = use_context::<Cms>();
    let mut start = use_context::<Signal<Option<Start>>>();
    let initial = use_hook(|| {
        start
            .write()
            .take()
            .filter(|seed| id.is_empty() && schema == seed.schema && version == seed.version)
    });
    let mut document = use_resource(move || {
        load(
            cms,
            schema.clone(),
            version,
            id.clone(),
            draft.clone(),
            history,
        )
    });
    match document() {
        None => rsx! { p { aria_busy:"true", "Opening the editor…" } },
        Some(Err(error)) => rsx! {
            p { class:"ui-field-error", role:"alert", "{error.message}" }
            Button { label:"Retry", on_press:move |_| document.restart() }
        },
        Some(Ok(mut doc)) => {
            if let Some(start) = initial {
                (doc.record.key, doc.record.base) = start.fill(doc.record.base);
            }
            rsx! { Editor { doc, history } }
        }
    }
}

#[derive(Clone)]
struct Comparison {
    base: Value,
    current: Option<Value>,
    proposed: Value,
    saved: Record,
    choices: BTreeMap<String, bool>,
    new_draft: bool,
}

impl Comparison {
    fn merge(&self) -> Merge {
        Merge::reconcile(
            &self.base,
            self.current.as_ref(),
            &self.proposed,
            &self.choices,
        )
    }
}

// Read the edit version *before* the entry. A subsequent race will therefore
// fail the next expected-version check, never authorize an unseen replacement.
async fn compare(cms: Cms, mut record: Record, proposed: Value) -> Result<Comparison, ApiError> {
    let details = cms
        .read("draft.get", json!({"draft_id":record.draft}))
        .await?;
    let expected = details["edit_version"].as_u64().ok_or_else(|| {
        ApiError::new(
            ErrorCode::Conflict,
            "Cannot verify the latest draft version.",
        )
    })?;
    let mut base = record.base.clone();
    let mut new_draft = false;
    if expected == record.expected && details["candidate"].as_str() != record.candidate.as_deref() {
        record.candidate = details["candidate"].as_str().map(str::to_owned);
        return Ok(Comparison {
            current: Some(base.clone()),
            base,
            proposed,
            saved: record,
            choices: BTreeMap::new(),
            new_draft,
        });
    }
    let latest = if expected != record.expected {
        record.expected = expected;
        record.candidate = details["candidate"].as_str().map(str::to_owned);
        let changes = cms
            .pages("draft.diff", json!({"draft_id":record.draft}))
            .await?;
        record.changes = changes.len();
        record.staged = changes.iter().any(|row| row["id"] == record.id);
        cms.read(
            "draft.entry",
            json!({"draft_id":record.draft,"id":record.id}),
        )
        .await?
    } else {
        // The global authoring parent advanced. Preserve the staged edits as
        // well as unsaved changes by rebasing from their original parent.
        let head = cms.read("entry.get", json!({"id":record.id})).await?;
        if record.head == head["revision"].as_u64() {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "The draft state changed. Reopen review before retrying.",
            ));
        }
        if let Some(parent) = record.head {
            base = cms
                .read("entry.get", json!({"id":record.id,"revision":parent}))
                .await?["payload"]
                .clone();
        }
        new_draft = true;
        record.draft.clear();
        record.expected = 0;
        record.candidate = None;
        record.staged = false;
        record.changes = 0;
        head
    };
    record.head = if new_draft {
        latest["revision"].as_u64()
    } else {
        latest["parent"].as_u64()
    };
    record.key = text(&latest["key"]);
    record.base = latest["payload"].clone();
    let current = (latest["tombstone"] != true).then(|| record.base.clone());
    Ok(Comparison {
        base,
        current,
        proposed,
        saved: record,
        choices: BTreeMap::new(),
        new_draft,
    })
}

fn shown(value: &Option<Value>) -> String {
    value
        .as_ref()
        .map_or_else(|| "Removed".into(), Value::to_string)
}

#[component]
fn Conflicts(conflicts: Vec<Conflict>, on_choose: EventHandler<(String, bool)>) -> Element {
    rsx! {
        section { class:"k-stack", aria_label:"Concurrent edits",
            h3 { "Resolve concurrent edits" }
            p { "Independent changes are combined. Choose a value for each remaining difference." }
            for conflict in conflicts {
                div { class:"k-stack", key:"{conflict.path}",
                    strong { if conflict.path.is_empty() { "Whole entry" } else { "{conflict.path}" } }
                    div { class:"k-grid",
                        for (name, value) in [("Base", &conflict.base),("Current",&conflict.current),("Proposed",&conflict.proposed)] {
                            CodeBlock { key:"{name}", filename: name, code: shown(value), language: "JSON" }
                        }
                    }
                    div { class:"ui-row",
                        for (label, ours) in [("Keep current",false),("Use proposed",true)] {
                            Button { key:"{label}", label,
                                on_press: {
                                    let path = conflict.path.clone();
                                    move |_| on_choose.call((path.clone(),ours))
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Editing {
    guard: Guard,
    record: Signal<Record>,
    body: Signal<Body>,
    require_save: Signal<bool>,
    notice: Signal<String>,
    failure: Signal<Option<(u64, ApiError)>>,
    comparison: Signal<Option<Comparison>>,
    handoff: Signal<Option<Handoff>>,
    replace_url: Signal<bool>,
}

impl Editing {
    fn accept_merge(mut self, comparison: Comparison) {
        self.guard.dismiss();
        self.require_save.set(true);
        // Requesting review can freeze the current edit without advancing its
        // version. Keep the local buffer and its undo stack in that case.
        if comparison.saved.candidate.is_some()
            && comparison.saved.expected == self.record.peek().expected
            && comparison.saved.draft == self.record.peek().draft
            && comparison.current.as_ref() == Some(&comparison.base)
        {
            self.record.set(comparison.saved);
            self.notice
                .set("Review started while you were editing. Your changes are still here.".into());
            self.comparison.set(None);
            self.failure.set(None);
            return;
        }
        let result = comparison.merge();
        if !result.conflicts.is_empty() {
            self.comparison.set(Some(comparison));
            return;
        }
        let mut saved = comparison.saved;
        let message = if comparison.current.is_none() {
            let Some(payload) = result.value.as_ref() else {
                saved.read_only = Some("The current entry was removed.".into());
                self.record.set(saved);
                self.comparison.set(None);
                self.body.write().tick = 0;
                self.notice.set("Kept the removal.".into());
                return;
            };
            saved.base = payload.clone();
            saved.id.clear();
            saved.key.clear();
            saved.head = None;
            saved.draft.clear();
            saved.expected = 0;
            saved.staged = false;
            saved.changes = 0;
            saved.candidate = None;
            "The original was removed. Give your copy a new key and save it to a new draft."
        } else if comparison.new_draft {
            "A newer version is available. Check the combined changes and save them separately."
        } else {
            "Merged independent edits. Review the result and save the draft."
        };
        let payload = if comparison.current.is_none() {
            saved.base.clone()
        } else {
            result.value.unwrap_or_default()
        };
        if saved.draft.is_empty() || saved.id.is_empty() {
            self.replace_url.set(true);
        }
        self.record.set(saved);
        self.body.set(Body {
            tick: 1,
            ..Body::new(payload)
        });
        self.notice.set(message.into());
        self.comparison.set(None);
        self.failure.set(None);
    }

    async fn save(
        mut self,
        cms: Cms,
        definition: Rc<Definition>,
        restore: Option<(u64, Value)>,
    ) -> Result<(), ApiError> {
        let mut record = (self.record)();
        let tick = self.body.peek().tick;
        let payload = self.body.peek().document();
        let restoring = restore.is_some();
        if record.draft.is_empty() {
            let result = cms.write("draft.create",json!({
                "environment":cms.environment(),
                "name":super::title(&record.key, &payload).chars().take(32).collect::<String>()
            })).await?;
            record.draft = text(&result["draft_id"]);
            record.expected = result["edit_version"].as_u64().unwrap_or_default();
            if record.draft.is_empty() {
                return Err(ApiError::new(
                    ErrorCode::Internal,
                    "Could not open a place to save your changes.",
                ));
            }
            // Keep the new draft on failure, so Retry cannot create another.
            self.record.set(record.clone());
        }
        let (op, input) = if let Some((revision, _)) = &restore {
            (
                "entry.restore",
                json!({
                    "draft_id":record.draft, "expected":record.expected, "id":record.id, "revision":revision
                }),
            )
        } else {
            record.request(&definition.schema, &payload)
        };
        match record.persist(cms, op, input).await {
            Ok(receipt) => {
                let id = text(&receipt["entry_id"]);
                if id.is_empty() || (!record.id.is_empty() && record.id != id) {
                    return Err(ApiError::new(
                        ErrorCode::Conflict,
                        "Check the saved change in Content before trying again.",
                    ));
                }
                record.id = id;
                record.expected = receipt["edit_version"].as_u64().ok_or_else(|| {
                    ApiError::new(
                        ErrorCode::Conflict,
                        "Reopen the saved change to verify its version.",
                    )
                })?;
                record.base = restore.map_or(payload, |(_, payload)| payload);
                record.candidate = None;
                record.changes += usize::from(!record.staged);
                record.staged = true;
                self.record.set(record.clone());
                self.require_save.set(false);
                self.notice.set("Saved".into());
                if self.body.peek().tick == tick {
                    {
                        let mut body = self.body.write();
                        if restoring {
                            body.set("", record.base.clone());
                        }
                        body.tick = 0;
                    }
                    if self.guard.leave() {
                        return Ok(());
                    }
                    if restoring || (self.replace_url)() {
                        let undo = std::mem::take(&mut self.body.write().undo);
                        self.handoff.set(Some(Handoff::new(&record, undo)));
                        let view = View::Entry {
                            schema: text(&definition.schema["id"]),
                            version: definition.schema["version"].as_u64().unwrap_or_default()
                                as u32,
                            id: record.id,
                            draft: record.draft,
                        };
                        cms.nav
                            .replace(view.route(Some(cms.network), &cms.environment()));
                    }
                } else {
                    // More typing during the save belongs to the next version.
                    self.guard.dismiss();
                }
                Ok(())
            }
            Err(error)
                if error.code == ErrorCode::Conflict && !record.id.is_empty() && !restoring =>
            {
                let mut resolution = compare(cms, record, payload).await?;
                resolution.proposed = self.body.peek().document();
                self.accept_merge(resolution);
                Ok(())
            }
            Err(error) => Err(error),
        }
    }
}

#[component]
fn History(
    id: String,
    head: u64,
    enabled: bool,
    on_restore: EventHandler<(u64, Value)>,
) -> Element {
    let cms = use_context::<Cms>();
    let target = id.clone();
    let mut revision = use_signal(|| None::<u64>);
    let mut selected = use_resource(move || {
        let target = target.clone();
        let version = revision();
        async move {
            match version {
                Some(version) => {
                    cms.read("entry.get", json!({"id":target,"revision":version}))
                        .await
                }
                None => Ok(Value::Null),
            }
        }
    });
    let mut rows = use_resource(move || cms.pages("entry.history", json!({"id":id})));
    match rows() {
        Some(Ok(rows)) if !rows.is_empty() => rsx! {
            section { class:"k-stack", aria_label:"Earlier versions",
                for row in &rows {
                    if let Some(number) = row["revision"].as_u64() {
                        article { class:"ce-section k-stack", key:"{number}",
                            Button { id:"kr-inspect-{number}",
                                label:if number == head { format!("Version {number} · Latest") } else { format!("Version {number}") },
                                variant:ButtonVariant::Quiet, full_width:true,
                                expanded:revision() == Some(number), on_press:move |_| {
                                    let next = (revision() != Some(number)).then_some(number);
                                    revision.set(next);
                                } }
                            if revision() == Some(number) {
                                match selected() {
                                    Some(Ok(entry)) if entry["revision"] == number => rsx! {
                                        h3 { {super::title(&text(&entry["key"]), &entry["payload"])} }
                                        if super::picture::available(&text(&entry["schema"]),&entry["payload"]) {
                                            div { class:"ce-history-picture",
                                                super::Picture { schema:text(&entry["schema"]), payload:entry["payload"].clone() }
                                            }
                                        }
                                        if number < head && entry["tombstone"] != true && cms.can("entry.restore") {
                                            p { "This replaces your saved changes. Players keep the published version until you publish again." }
                                            div { class:"ui-row",
                                                Button { id:"kr-restore-{number}", label:"Bring this version back", disabled: !enabled,
                                                    on_press: {
                                                        let payload = entry["payload"].clone();
                                                        move |_| on_restore.call((number,payload.clone()))
                                                    } }
                                            }
                                        }
                                    },
                                    Some(Err(error)) => rsx! { p { class:"ui-field-error", "{error.message}" } Button { label:"Retry", on_press: move |_| selected.restart() } },
                                    _ => rsx! { p { aria_busy:"true", "Loading version…" } }
                                }
                            }
                        }
                    }
                }
            }
            if let Some(number) = revision()
                && let Some(Ok(entry)) = selected()
                && entry["revision"] == number
                && let Some(row) = rows.iter().find(|row| row["revision"] == number)
            {
                Details { label:"Technical details",
                    div { class:"kr-stack",
                        CopyField { label:"Key", value:text(&row["key"]), compact:true }
                        p { {format!("Type version {}",row["schema_version"])} }
                        CopyField { label:"Digest", value:text(&row["digest"]), compact:true }
                        StructuredView { key:"{number}", id:"kr-history-payload", label:"Version {number}",
                            value:entry["payload"].clone(), initially_expanded:true }
                    }
                }
            }
        },
        Some(Ok(_)) => rsx! { p { "No earlier versions are available." } },
        Some(Err(error)) => {
            rsx! { p { class:"ui-field-error", "{error.message}" } Button { label:"Retry", on_press:move |_| rows.restart() } }
        }
        None => rsx! { p { aria_busy:"true", "Loading history…" } },
    }
}

fn tabs(cms: Cms, saved: &Record, history: bool) -> Element {
    let edit = View::Entry {
        schema: String::new(),
        version: 0,
        id: saved.id.clone(),
        draft: saved.draft.clone(),
    };
    let versions = View::History {
        id: saved.id.clone(),
        draft: saved.draft.clone(),
    };
    let tabs = [("Edit", edit), ("History", versions)]
        .into_iter()
        .map(|(label, view)| PageTab {
            label: label.into(),
            href: view.route(Some(cms.network), cms.env).to_string(),
            waiting: 0,
        })
        .collect::<Vec<_>>();
    rsx! { PageTabs { label:"Editor", current:tabs[usize::from(history)].href.clone(), tabs } }
}

#[component]
fn MobPicture(model: String, draft: String) -> Element {
    let cms = use_context::<Cms>();
    let mut rig = use_resource(use_reactive!(|model, draft| async move {
        if draft.is_empty() {
            cms.read("entry.get", json!({"id":model})).await
        } else {
            cms.read("draft.entry", json!({"draft_id":draft,"id":model}))
                .await
        }
    }));
    if rig.state().cloned() != UseResourceState::Ready {
        return rsx! { p { role:"status", "Loading the model…" } };
    }
    match rig() {
        Some(Ok(row))
            if row["schema"] == "atoll.rig"
                && super::picture::available("atoll.rig", &row["payload"]) =>
        {
            rsx! {
                div { class:"ce-still", super::Picture {schema:"atoll.rig",payload:row["payload"].clone()} }
            }
        }
        Some(Err(error)) => rsx! {
            p { role:"alert", class:"ui-field-error", "{error.message}" }
            div { class:"ui-row", Button { label:"Try again", on_press:move |_|rig.restart() } }
        },
        _ => rsx! { p { "Choose a model to preview this mob." } },
    }
}

#[component]
fn PreviewPane(
    family: String,
    version: u64,
    saved: Record,
    payload: Value,
    dirty: bool,
) -> Element {
    let cms = use_context::<Cms>();
    let item = family == "atoll.item";
    let localized = matches!(
        family.as_str(),
        "atoll.message" | "atoll.motd" | "atoll.tab_list" | "atoll.sidebar" | "atoll.server_list"
    );
    let picture = super::picture::available(&family, &payload);
    // Flat item pictures have a layer, but no cube geometry to import.
    // Reuse the library renderer and only reload it when the binding changes.
    let sprite = if item
        && payload["model"]["path"]
            .as_str()
            .is_some_and(crate::library::is_item_picture)
    {
        super::picture::card(&family, payload.clone()).map(|card| {
            rsx! {
                div { class:"ce-still", super::Picture { schema:family.clone(), payload:card } }
            }
        })
    } else {
        None
    };
    let model = crate::content::supported(&family);
    let rich = super::review::rich;
    let picker = try_use_context::<picture::Picker>().filter(|_| item);
    let mut languages = use_signal(|| localized);
    let sample = payload["text"]["packaged"]
        .as_str()
        .filter(|s| !s.is_empty());
    let model_editor = matches!(family.as_str(), "atoll.mob" | "atoll.rig");
    let visible =
        model || picture || model_editor || (localized && saved.staged) || sample.is_some();
    if !visible {
        return rsx! {};
    }
    let styled = payload["display_name"].as_array().is_some_and(|spans| {
        spans.len() > 1
            || spans
                .first()
                .and_then(Value::as_object)
                .is_some_and(|run| run.len() > 1)
    });
    let language = (saved.staged && (localized || item)).then(|| rsx! {
        div { key: "{saved.draft}/{saved.id}/{saved.expected}", class:"kr-stack",
            if dirty { p { "Last saved version" } }
            Preview { draft:saved.draft.clone(), id:saved.id.clone(),
                entry:json!({"id":saved.id,"key":saved.key,"schema":family,"schema_version":version,"payload":saved.base}) }
        }
    });
    let has_lore = payload["lore"]
        .as_array()
        .is_some_and(|rows| !rows.is_empty());
    rsx! {
        aside { class:"ce-preview-column k-stack", aria_label:"Preview",
            ondragover:move |event| { if picker.is_some() { event.prevent_default(); } },
            ondrop:move |event| { if let Some(picker)=picker { picture::on_drop(event,picker); } },
            if item && (styled || has_lore) {
                div { class:"ce-tooltip",
                    for span in payload["display_name"].as_array().into_iter().flatten() { {rich(span)} }
                    for row in payload["lore"].as_array().into_iter().flatten() {
                        div { for span in row.as_array().into_iter().flatten() { {rich(span)} } }
                    }
                }
            }
            if model {
                crate::content::ContentPreview { schema: family.clone(), payload:payload.clone(), language:language.clone(),sprite }
            } else if family == "atoll.mob" {
                if let Some(model) = payload["model"].as_str().filter(|id|!id.is_empty()) {
                    MobPicture { model:model.to_owned(),draft:saved.draft.clone() }
                } else {
                    p { "Choose a model to preview this mob." }
                }
            } else if picture {
                div { class:"ce-still", super::Picture { schema:family.clone(), payload:payload.clone() } }
            } else if (!localized || !saved.staged) && let Some(sample) = sample {
                div { class:"ce-still", p { "{sample}" } }
            }
            if item || family == "atoll.block" {
                crate::content::give::GiveToPlayer { schema:family.clone(), id:saved.id.clone(), environment:cms.environment() }
            }
            if model_editor {
                div { class:"ui-row",
                    Button { label:"Open model editor", shell_link:true, href:View::Models.route(Some(cms.network),cms.env).to_string() }
                }
            }
            if localized && let Some(language) = language {
                details { class:"ui-disclosure", open:languages(),
                    summary { onclick:move |event| {event.prevent_default(); languages.toggle();}, "Language preview" }
                    if languages() { {language} }
                }
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
async fn pause() {
    tokio::time::sleep(std::time::Duration::from_millis(700)).await;
}

#[cfg(any(not(test), target_arch = "wasm32"))]
async fn pause() {
    crate::live::wait(700).await;
}

fn kit_contents(cms: Cms, form: &Form, draft: &str) -> Element {
    let body = form.body.read();
    let options = form.def.targets.get("atoll.item");
    rsx! {
        table { class:"k-plain", aria_label:"Items in this kit",
            tbody {
                for (index,stack) in body.payload["entries"].as_array().into_iter().flatten().enumerate() {
                    if let Some(item) = options.and_then(|rows|rows.iter().find(|row|stack["item"]==row.id)) {
                        tr { key:"{index}",
                            th { scope:"row",
                                Link { to:View::Entry { schema:String::new(), version:0, id:item.id.clone(), draft:draft.to_owned() }
                                    .route(Some(cms.network),cms.env),
                                    "{item.label}"
                                    if let Some(quantity) = stack["quantity"].as_u64().filter(|n|*n>1) { " × {quantity}" }
                                }
                            }
                            td {
                                if let Some(slot) = stack["slot"].as_u64() { "Slot {slot.saturating_add(1)}" }
                                else if let Some(slot) = stack["slot"].as_str() { {super::names::words(slot)} }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn save_problem(mut error: ApiError) -> ApiError {
    if error.message.to_lowercase().contains("schema") {
        let path = error.field_paths().first().copied().unwrap_or_default();
        let field = path
            .strip_prefix("/payload")
            .unwrap_or(path)
            .trim_matches('/');
        error.message = match field {
            "model" | "model/path" | "model/hash" => "Choose a model or add one.".into(),
            "material" => "Choose a base item.".into(),
            "" => "Check that each required field has a value of the right type.".into(),
            name => format!(
                "{} needs a valid value. Check the format and try again.",
                super::names::words(name)
            ),
        };
    }
    error
}

#[component]
fn Editor(doc: Document, history: bool) -> Element {
    let cms = use_context::<Cms>();
    let definition = doc.definition;
    let mut record = use_signal(|| doc.record);
    let mut handoff = use_context::<Signal<Option<Handoff>>>();
    let mut body = use_signal(|| {
        let saved = record.peek();
        let mut body = Body::new(saved.base.clone());
        if saved.id.is_empty() && !saved.key.is_empty() {
            body.tick = 1;
        }
        if let Some(stack) = handoff.write().take().and_then(|h| h.resume(&saved)) {
            body.undo = stack;
        }
        body
    });
    let replace_url = use_signal(|| record.peek().draft.is_empty() || record.peek().id.is_empty());
    let mut pending = use_signal(|| false);
    let mut failure = use_signal(|| None::<(u64, ApiError)>);
    let comparison = use_signal(|| None::<Comparison>);
    let mut require_save = use_signal(|| false);
    let mut notice = use_signal(String::new);
    let saved = record();
    let tick = body.read().tick;
    let document = body.read().document();
    let new = saved.id.is_empty();
    let dirty = if new {
        tick > 0
    } else {
        document != saved.base || require_save()
    };
    let writable = saved.read_only.is_none()
        && cms.can(if new { "draft.add" } else { "draft.patch" })
        && (!saved.draft.is_empty() || cms.can("draft.create"));
    let picker = picture::use_picker(
        body,
        writable && !pending() && !history && definition.schema["id"] == "atoll.item",
    );
    let working = pending() || (picker.busy)();
    let guard = use_edits(dirty || working || comparison.read().is_some());
    let editing = Editing {
        guard,
        record,
        body,
        require_save,
        notice,
        failure,
        comparison,
        handoff,
        replace_url,
    };
    let mut edit_key = use_signal(|| saved.key.is_empty());
    let mut key_issue = key_error(&saved.key);
    let family = text(&definition.schema["id"]);
    let mut errors = if history {
        BTreeMap::new()
    } else {
        let mut errors = fields::validate(&definition, &document);
        for (path, problem) in crate::content::errors(&family, &document) {
            errors.entry(path).or_insert(problem);
        }
        errors
    };
    let available = writable && !working && cms.connected() && comparison.read().is_none();
    let ready = available && key_issue.is_none() && errors.is_empty() && dirty;
    let last_error = failure()
        .filter(|(version, _)| *version == tick)
        .map(|(_, e)| e);
    if let Some(error) = &last_error {
        for path in error.field_paths() {
            if path == "/key" && new {
                key_issue = Some(error.message.clone());
            } else {
                errors.insert(path.to_owned(), error.message.clone());
            }
        }
        if new && error.code == ErrorCode::Conflict && error.message.contains("key") {
            key_issue = Some("This key is in use. Choose another one.".into());
        }
    }
    let can_restore = available && !dirty && cms.can("entry.restore");
    let save = use_callback({
        let definition = definition.clone();
        move |restore: Option<(u64, Value)>| {
            if pending() || (restore.is_some() && !can_restore) || (restore.is_none() && !ready) {
                return;
            }
            pending.set(true);
            notice.set(String::new());
            failure.set(None);
            let definition = definition.clone();
            spawn(async move {
                if let Err(error) = editing.save(cms, definition, restore).await {
                    guard.dismiss();
                    failure.set(Some((tick, save_problem(error))));
                    #[cfg(target_arch = "wasm32")]
                    let _ = atoll_ui::focus_first_invalid("kr-entry-form");
                }
                pending.set(false);
            });
        }
    });
    // The first valid change opens its own draft. A reviewed candidate or a
    // merge needs a deliberate save. Never loop automatically on a failed write.
    let auto = ready
        && last_error.is_none()
        && saved.candidate.is_none()
        && !require_save()
        && !guard.pending()
        && !history;
    let mut sequence = use_signal(|| 0u64);
    use_effect(use_reactive((&tick, &auto), move |(tick, auto)| {
        let run = *sequence.peek() + 1;
        sequence.set(run);
        if auto {
            spawn(async move {
                pause().await;
                if *sequence.peek() == run
                    && body.peek().tick == tick
                    && !*pending.peek()
                    && !guard.pending()
                {
                    save.call(None);
                }
            });
        }
    }));
    let version = &definition.schema["version"];
    let draft = saved.draft.clone();
    let id = saved.id.clone();
    let issues = errors.len() + usize::from(key_issue.is_some());
    let form = Form {
        def: definition.clone(),
        body,
        errors: Rc::new(errors),
    };
    let title = if new && saved.key.is_empty() {
        format!("New {}", super::kind_name(&family))
    } else {
        super::title(&saved.key, &body.read().payload)
    };
    let state = rsx! {
        span { role:"status", class:"ui-field-help",
            if (picker.busy)() { "Adding picture…" }
            else if pending() { "Saving…" }
            else if last_error.is_some() { "Could not save. Your edits are still here." }
            else if require_save() { "{notice}" }
            else if issues > 0 && dirty { if issues == 1 { "Check one field" } else { "Check {issues} fields" } }
            else if dirty { "Unsaved changes" }
            else if saved.staged { "Saved" }
            else if new { "Changes save automatically" }
        }
    };
    let show_key = new && (edit_key() || key_issue.is_some());
    let manual =
        writable && dirty && (last_error.is_some() || require_save() || saved.candidate.is_some());
    let actions = rsx! {
        if !history && comparison.read().is_none() {
            if manual {
                Button { id:"kr-save", label:if last_error.is_some() { "Retry save" } else { "Save draft" },
                    variant:ButtonVariant::Game, disabled:!ready, on_press:move |_|save.call(None) }
            } else if saved.staged && saved.changes > 0 {
                Button { id:"kr-publish", label:super::explorer::publish_label(saved.changes), variant:ButtonVariant::Game,
                    disabled:working || dirty, on_press: move |_| cms.go(View::Review{draft:record.peek().draft.clone()}) }
            }
            if writable {
                ContextMenu { id:"kr-edits", label:"More actions", icon:Glyph::More, subject:title.clone(),
                    items: {
                        let mut items = vec![
                            MenuItem::new("undo","Undo").disabled(!body.read().undo.can_undo()),
                            MenuItem::new("redo","Redo").disabled(!body.read().undo.can_redo()),
                        ];
                        if !manual { items.push(MenuItem::new("save","Save draft").disabled(!ready)); }
                        if new && !show_key { items.push(MenuItem::new("key","Change entry key").disabled(pending())); }
                        items
                    },
                    on_select:move |action:String| match action.as_str() {
                        "undo" => body.write().step(false),
                        "redo" => body.write().step(true),
                        "save" => save.call(None),
                        "key" => {
                            edit_key.set(true);
                            require_save.set(true);
                            notice.set("Save when the key is ready.".into());
                        }
                        _ => {}
                    }
                }
            }
        }
    };
    rsx! {
        PageHead { title, back:super::back(cms), summary:state, actions }
        if saved.head.is_some() && cms.can("entry.history") {
            {tabs(cms,&saved,history)}
        }
        if let Some(error) = last_error.as_ref() {
            p { class:"ui-field-error", role:"alert", "{error.message}" }
            if !error.field_paths().is_empty() {
                details { class:"ui-disclosure", summary { "Error details" } code { {error.field_paths().join(", ")} } }
            }
        }
        if saved.candidate.is_some() && writable && dirty {
            p { class:"ui-field-help", "Saving reopens this review and clears its approvals." }
        }
        if !writable && !history {
            p { {saved.read_only.as_deref().unwrap_or("Ask an administrator for permission to edit this.")} }
        }
        if let Some(mut pending_merge) = comparison() {
            Conflicts { conflicts:pending_merge.merge().conflicts, on_choose:move |(path,ours)| {
                pending_merge.choices.insert(path,ours);
                editing.accept_merge(pending_merge.clone());
            } }
        } else if history {
            History { id:id.clone(), head:saved.head.unwrap_or_default(), enabled:can_restore, on_restore:move |revision| save.call(Some(revision)) }
        } else {
            div { class:"ce-editor",
                if family == "atoll.sound" && !new {
                    super::explorer::SoundSources { id:id.clone() }
                }
                if family == "atoll.kit" && !new {
                    {kit_contents(cms,&form,&saved.draft)}
                }
                PreviewPane { family:family.clone(), version: version.as_u64().unwrap_or_default(),
                    saved:saved.clone(), payload:document.clone(), dirty }
                fieldset { id:"kr-entry-form", class:"k-stack k-form-root", disabled:!writable, aria_label:"Entry fields",
                    if show_key {
                        TextField { id:"kr-key",label:"Entry key",required:true,value:saved.key.clone(),placeholder:"hub:welcome",
                            error:key_issue.filter(|_| tick > 0 || !saved.key.is_empty()),disabled:pending() || !writable,on_edit:move |key| {
                                edit_key.set(true);
                                record.write().key=key;
                                body.write().tick += 1;
                                failure.set(None);
                            } }
                    }
                    if family == "atoll.kit" && !new {
                        details { class:"ui-disclosure", open:issues>0,
                            summary { "Edit kit" }
                            Node { form:form.clone(), node:definition.schema["json_schema"].clone(), path:"",label:"Fields",required:true }
                        }
                    } else {
                        Node { form:form.clone(), node:definition.schema["json_schema"].clone(), path:"",label:"Fields",required:true }
                    }
                }
            }
            Details { label:"Technical details",
                div { class:"kr-stack",
                    if !show_key { CopyField { label:"Key", value:saved.key.clone(), compact:true } }
                    if !new { CopyField { label:"Content ID", value:id.clone(), compact:true } }
                    p { "{family} · Type version {version}" }
                    p { {super::environment_label(cms.env)} }
                    if let Some(head) = saved.head { p { "Version {head}" } }
                    if !draft.is_empty() {
                        CopyField { label:"Draft ID", value:draft.clone(), compact:true }
                        p { "Edit version {saved.expected}" }
                    }
                    StructuredView { id:"kr-current-payload", label:"Document", value:document.clone(), initially_expanded:true }
                }
            }
        }
        LeavePrompt { pending:working, can_save:ready, action:"Save draft and leave", on_save:move |_| save.call(None) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_errors_name_the_missing_choice() {
        let mut error = ApiError::new(
            ErrorCode::InvalidInput,
            "Correct the field to satisfy the schema.",
        );
        error.details = json!({"field_paths":["/payload/model/hash"]});
        assert_eq!(save_problem(error).message, "Choose a model or add one.");
    }

    #[component]
    fn ConflictFixture() -> Element {
        rsx! {
            Conflicts { conflicts: vec![Conflict {path:"/title".into(),base:Some(json!("old")),current:None,proposed:Some(json!("<script>"))}], on_choose: |_| {} }
        }
    }

    #[test]
    fn conflict_controls_label_and_escape_each_value() {
        let html = dioxus::ssr::render_element(rsx! { ConflictFixture {} });
        for part in [
            "Base",
            "Current",
            "Proposed",
            "/title",
            "Removed",
            "Keep current",
            "Use proposed",
        ] {
            assert!(html.contains(part), "{part}");
        }
        assert!(!html.contains("<script>"));
    }

    #[test]
    fn entry_keys_stay_namespaced() {
        assert!(key_error("game:menu/season_1").is_none());
        for key in [
            "game",
            "game:",
            "game:../menu",
            "Game:menu",
            "game:one//two",
        ] {
            assert!(key_error(key).is_some());
        }
    }

    #[test]
    fn a_patch_carries_the_loaded_edit_version_and_full_typed_payload() {
        let schema = json!({"id":"game.quest","version":2});
        let mut record = Record {
            id: String::new(),
            key: "game:arrival".into(),
            draft: "test-draft".into(),
            expected: 4,
            head: None,
            base: Value::Null,
            candidate: None,
            staged: false,
            changes: 0,
            read_only: None,
        };
        let payload = json!({"title":"Arrival","enabled":true, "cost":4});
        let (op, add) = record.request(&schema, &payload);
        assert_eq!(op, "draft.add");
        assert_eq!(
            add,
            json!({"draft_id":"test-draft","expected":4,"key":"game:arrival","schema":"game.quest","version":2,"payload":payload})
        );
        record.id = "test-entry".into();
        record.expected = 5;
        let (op, patch) = record.request(&schema, &payload);
        assert_eq!(op, "draft.patch");
        assert_eq!(
            patch,
            json!({"draft_id":"test-draft","expected":5,"id":"test-entry","edits":[{"path":"","value":payload}]})
        );
    }
}
