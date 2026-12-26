//! Schema and entry editing for one authenticated network and environment.

mod designer;
mod fields;
mod guard;
mod merge;

use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

use atoll_types::{ApiError, ErrorCode};
use atoll_ui::{
    Button, ButtonVariant, Card, Choice, CodeBlock, ControlSize, Fieldset, Glyph, Select, Status,
    StatusPill, StructuredView, Tabs, Tag, TagTone, TextField, TextKind, Toggle,
};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{Cms, View, review::Preview};
pub(super) use designer::Designer;
use fields::{Body, Definition, Form, Node};
pub(crate) use guard::{Guard, use_guard};
use guard::{LeavePrompt, use_edits};
use merge::{Conflict, Merge};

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

fn diagnostic(error: &ApiError) -> String {
    let path = error.field_paths().join(", ");
    if path.is_empty() {
        error.message.clone()
    } else {
        format!("{path} · {}", error.message)
    }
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

#[derive(Clone, PartialEq)]
struct Record {
    id: String,
    key: String,
    draft: String,
    expected: u64,
    head: Option<u64>,
    base: Value,
    submitted: bool,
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
    let schema = if id.is_empty() {
        json!({"schema":schema,"version":version})
    } else {
        json!({"schema":entry["schema"],"version":entry["schema_version"]})
    };
    let schema = cms.read("schema.get", schema).await?;
    let mut targets = BTreeMap::new();
    for family in schema["references"]
        .as_object()
        .into_iter()
        .flat_map(|map| map.values())
        .filter_map(Value::as_str)
        .collect::<BTreeSet<_>>()
    {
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
            .map(|(id, label)| Choice::new(id, label))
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
        Some("Open review to copy this proposal into your own draft and keep its references together.".into())
    } else if details["status"] == "discarded"
        || details["status"].is_object()
        || !details["source_release"].is_null()
        || entry["tombstone"] == true
    {
        Some("This revision is locked. View its history or open review.".into())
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
            submitted: !details["candidate"].is_null(),
            read_only,
        },
        definition: Rc::new(Definition { schema, targets }),
    })
}

#[component]
pub(super) fn Entry(schema: String, version: u32, id: String, draft: String) -> Element {
    let cms = use_context::<Cms>();
    let mut document =
        use_resource(move || load(cms, schema.clone(), version, id.clone(), draft.clone()));
    match document() {
        None => rsx! { p { aria_busy:"true", "Loading entry and references…" } },
        Some(Err(error)) => rsx! {
            p { class:"ui-field-error", role:"alert", "{error.message}" }
            Button { label:"Retry", on_press:move |_| document.restart() }
        },
        Some(Ok(doc)) => rsx! { Editor { doc } },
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
    let latest = if expected != record.expected {
        record.expected = expected;
        record.submitted = !details["candidate"].is_null();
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
        record.submitted = false;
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
}

impl Editing {
    fn accept_merge(mut self, comparison: Comparison) {
        self.guard.dismiss();
        self.require_save.set(true);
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
            "The original was removed. Give your copy a new key and save it to a new draft."
        } else if comparison.new_draft {
            "The authoring revision changed. Review the merged fields and save to a new draft."
        } else {
            "Merged independent edits. Review the result and save the draft."
        };
        let payload = if comparison.current.is_none() {
            saved.base.clone()
        } else {
            result.value.unwrap_or_default()
        };
        self.record.set(saved);
        self.body.set(Body { payload, tick: 1 });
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
        let body = (self.body)();
        let opened = record.draft.is_empty();
        if opened {
            let result = cms.write("draft.create",json!({"environment":cms.environment(),"name":record.key.chars().take(32).collect::<String>()})).await?;
            record.draft = text(&result["draft_id"]);
            record.expected = result["edit_version"].as_u64().unwrap_or_default();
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
            record.request(&definition.schema, &body.payload)
        };
        let check = if opened {
            cms.dry_run(op, input.clone()).await.map(|_| ())
        } else {
            Ok(())
        };
        let saved = match check {
            Err(error) => Err(error),
            Ok(()) if restore.is_some() => {
                let plan = cms.plan(op, input.clone()).await?;
                if plan.impact.changes["source"]["revision"].as_u64() != record.head {
                    return Err(ApiError::new(
                        ErrorCode::Conflict,
                        "The entry changed. Reopen its history to review the latest revision.",
                    ));
                }
                cms.save(op, input, plan).await
            }
            Ok(()) if record.id.is_empty() => cms.write(op, input).await,
            Ok(()) => cms.patch(input, record.head).await,
        };
        match saved {
            Ok(receipt) => {
                let first = record.id.is_empty() || record.expected == 0;
                record.id = text(&receipt["entry_id"]);
                record.expected = receipt["edit_version"].as_u64().ok_or_else(|| {
                    ApiError::new(
                        ErrorCode::Conflict,
                        "Reload the saved draft to verify its version.",
                    )
                })?;
                record.base = restore.map_or(body.payload, |(_, payload)| payload);
                record.submitted = false;
                self.record.set(record.clone());
                self.require_save.set(false);
                self.notice
                    .set(format!("Saved · Edit version {}", record.expected));
                if self.body.peek().tick == body.tick {
                    self.body.set(Body {
                        payload: record.base.clone(),
                        tick: 0,
                    });
                    if self.guard.leave() {
                        return Ok(());
                    }
                    if first {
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
                    self.guard.dismiss();
                }
                Ok(())
            }
            Err(error)
                if error.code == ErrorCode::Conflict
                    && !record.id.is_empty()
                    && restore.is_none() =>
            {
                let mut resolution = compare(cms, record, body.payload).await?;
                resolution.proposed = self.body.peek().payload.clone();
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
            div { class:"k-stack",
            for row in rows {
                div { class:"k-stack",
                    strong { {format!("{} · Revision {}", text(&row["key"]),row["revision"])} }
                    span { class:"ui-field-help", {format!("Schema version {} · {}",row["schema_version"],text(&row["digest"]))} }
                    if let Some(number) = row["revision"].as_u64() {
                        div { class:"ui-row",
                            Button { label:"Inspect revision {number}", size: ControlSize::Small,
                                pressed:revision() == Some(number), on_press:move |_| revision.set(Some(number)) }
                        }
                        if revision() == Some(number) {
                            match selected() {
                                Some(Ok(entry)) if entry["revision"] == number => rsx! {
                                    StructuredView { key:"{number}", id:"kr-history-payload", label:"Revision {number}",
                                        value:entry["payload"].clone(), initially_expanded:true }
                                    if number < head && entry["tombstone"] != true && cms.can("entry.restore") {
                                        p { "Copy these values into a draft using the current key and schema. Published history stays intact." }
                                        Button { label:"Restore revision {number} to draft", disabled: !enabled,
                                            on_press: move |_| on_restore.call((number,entry["payload"].clone())) }
                                    }
                                },
                                Some(Err(error)) => rsx! { p { class:"ui-field-error", "{error.message}" } Button { label:"Retry revision", on_press: move |_| selected.restart() } },
                                _ => rsx! { p { aria_busy:"true", "Loading revision…" } }
                            }
                        }
                    }
                }
            }
            }
        },
        Some(Ok(_)) => rsx! { p { "No retained revisions." } },
        Some(Err(error)) => {
            rsx! { p { class:"ui-field-error", "{error.message}" } Button { label:"Retry", on_press:move |_| rows.restart() } }
        }
        None => rsx! { p { aria_busy:"true", "Loading history…" } },
    }
}

#[component]
fn Editor(doc: Document) -> Element {
    let cms = use_context::<Cms>();
    let definition = doc.definition;
    let mut record = use_signal(|| doc.record);
    let mut body = use_signal(|| Body {
        payload: record.read().base.clone(),
        tick: 0,
    });
    let mut pending = use_signal(|| false);
    let mut failure = use_signal(|| None::<(u64, ApiError)>);
    let comparison = use_signal(|| None::<Comparison>);
    let require_save = use_signal(|| false);
    let mut notice = use_signal(String::new);
    let guard = use_edits(body.read().tick > 0 || pending() || comparison.read().is_some());
    let editing = Editing {
        guard,
        record,
        body,
        require_save,
        notice,
        failure,
        comparison,
    };
    let mut tab = use_signal(|| "edit".to_owned());
    let saved = record();
    let tick = body.read().tick;
    let new = saved.id.is_empty();
    let staged = !saved.draft.is_empty() && !new;
    let dirty = new || tick > 0;
    let writable = saved.read_only.is_none()
        && cms.can(if new { "draft.add" } else { "draft.patch" })
        && (!saved.draft.is_empty() || cms.can("draft.create"));
    let key_issue = key_error(&saved.key);
    let mut errors = fields::validate(&definition, &body.read().payload);
    let family = text(&definition.schema["id"]);
    for (path, problem) in crate::content::errors(&family, &body.read().payload) {
        errors.entry(path).or_insert(problem);
    }
    let ready = writable
        && !pending()
        && key_issue.is_none()
        && errors.is_empty()
        && dirty
        && cms.connected()
        && comparison.read().is_none();
    let last_error = failure()
        .filter(|(version, _)| *version == tick)
        .map(|(_, e)| e);
    if let Some(error) = &last_error {
        for path in error.field_paths() {
            errors.insert(path.to_owned(), error.message.clone());
        }
    }
    let can_restore =
        writable && !pending() && !dirty && cms.connected() && comparison.read().is_none();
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
                let restoring = restore.is_some();
                if let Err(error) = editing.save(cms, definition, restore).await {
                    guard.dismiss();
                    failure.set(Some((tick, error)));
                    #[cfg(target_arch = "wasm32")]
                    let _ = atoll_ui::focus_first_invalid("kr-entry-form");
                } else if restoring {
                    tab.set("edit".into());
                }
                pending.set(false);
            });
        }
    });
    // Autosave valid edits only after an explicit first save. A reviewed
    // candidate or a merge always needs a deliberate save to invalidate votes.
    #[cfg(target_arch = "wasm32")]
    {
        let validate = !saved.draft.is_empty() && ready && last_error.is_none();
        let auto = staged && !saved.submitted && !require_save();
        let definition = definition.clone();
        let mut sequence = use_signal(|| 0u64);
        use_effect(use_reactive(
            (&tick, &validate, &auto),
            move |(tick, validate, auto)| {
                let run = *sequence.peek() + 1;
                sequence.set(run);
                if !validate {
                    return;
                }
                let definition = definition.clone();
                spawn(async move {
                    let stale =
                        || *sequence.peek() != run || body.peek().tick != tick || *pending.peek();
                    gloo_timers::future::TimeoutFuture::new(500).await;
                    if stale() {
                        return;
                    }
                    let (op, input) = record
                        .peek()
                        .request(&definition.schema, &body.peek().payload);
                    let result = cms.dry_run(op, input).await;
                    if stale() {
                        return;
                    }
                    match result {
                        Err(error) if error.code == ErrorCode::Conflict && auto => save.call(None),
                        Err(error) => failure.set(Some((tick, error))),
                        Ok(_) if auto => {
                            gloo_timers::future::TimeoutFuture::new(300).await;
                            if !stale() {
                                save.call(None);
                            }
                        }
                        Ok(_) => {
                            notice.set("Entry checks passed. Save to update this draft.".into())
                        }
                    }
                });
            },
        ));
    }
    let schema = text(&definition.schema["id"]);
    let version = &definition.schema["version"];
    let draft = saved.draft.clone();
    let id = saved.id.clone();
    let expected = saved.expected;
    let issues = errors.len() + usize::from(key_issue.is_some());
    let form = Form {
        def: definition.clone(),
        body,
        errors: Rc::new(errors),
    };
    let title = if new { "New entry" } else { &saved.key };
    let mut tabs = vec![Choice::new("edit", "Edit")];
    if staged {
        tabs.push(Choice::new("preview", "Preview"));
    }
    if saved.head.is_some() {
        tabs.push(Choice::new("history", "History"));
    }
    let details = rsx! {
        p { "{schema} · Version {version}" }
        p { {super::environment_label(cms.env)} }
        if let Some(head) = saved.head { p { "Authoring revision {head}" } }
        if !draft.is_empty() { code { "{draft}" } }
    };
    rsx! {
        div { class:"k-split",
            details { class:"ui-band ui-disclosure kr-compact-details",
                summary { "Release details · " {super::environment_label(cms.env)} }
                div { class:"kr-stack", {details.clone()} }
            }
            Card {
                title: if staged { format!("{title} · Draft {expected}") } else { title.to_owned() },
                tag: rsx! { Tag { label: "Entry editor", tone: TagTone::Blue } },
                footer: rsx! {
                    span { role:"status", class:"ui-field-help",
                        if pending() { "Saving…" }
                        else if last_error.is_some() { "Could not save. Your edits are still here." }
                        else if require_save() { "{notice}" }
                        else if dirty { "Unsaved changes" }
                        else if !notice.read().is_empty() { "{notice}" }
                        else if staged { "Saved · Edit version {expected}" }
                        else { "Editing the latest authoring revision" }
                    }
                },
                if let Some(mut pending_merge) = comparison() {
                    Conflicts { conflicts:pending_merge.merge().conflicts, on_choose:move |(path,ours)| {
                        pending_merge.choices.insert(path,ours);
                        editing.accept_merge(pending_merge.clone());
                    } }
                } else {
                    Tabs { id:"kr-entry",label:"Entry views",selected:tab(),tabs,on_select: move |name| tab.set(name),
                        if tab() == "preview" {
                            if dirty { p { "Preview shows the last saved draft." } }
                            for revision in [expected] {
                                Preview { key: "{draft}/{id}/{revision}", draft: draft.clone(), id:id.clone() }
                            }
                        } else if tab() == "history" {
                            History { id:id.clone(), head:saved.head.unwrap_or_default(), enabled:can_restore, on_restore:move |revision| save.call(Some(revision)) }
                        } else {
                            fieldset { id:"kr-entry-form", class:"k-stack k-form-root", disabled:!writable,
                                aria_label:"Entry fields",
                                if new {
                                    TextField { id:"kr-key",label:"Entry key",required:true,autofocus:true,value:saved.key.clone(),placeholder:"hub:welcome",
                                        error:key_issue.clone(),disabled:pending(),on_edit:move |key| {
                                            record.write().key=key;
                                            body.write().tick += 1;
                                            failure.set(None);
                                        } }
                                }
                                Node { form:form.clone(), node:definition.schema["json_schema"].clone(), path:"",label:"Fields",required:true }
                            }
                            if crate::content::supported(&family) {
                                crate::content::ContentPreview { schema: family.clone(), payload: body.read().payload.clone() }
                            }
                            if matches!(family.as_str(), "atoll.item" | "atoll.block") {
                                crate::content::give::GiveToPlayer { schema: family.clone(), id: saved.id.clone() }
                            }
                        }
                    }
                }
            }
            aside { aria_label:"Release checks and actions",
                Card { title:"Checks and actions", compact:true,
                    div { class:"k-stack",
                        div { class:"kr-stack kr-wide-details", h4 { "Release details" } {details} }
                        if issues > 0 {
                            StatusPill { status: Status::Blocked,
                                label: if issues == 1 { "1 field issue".to_owned() } else { format!("{} field issues", atoll_ui::format_number(issues)) } }
                            if let Some(problem) = key_issue {
                                p { class:"ui-field-error", "Entry key · {problem}" }
                            }
                            for (path,problem) in form.errors.iter() { p { class:"ui-field-error", key:"{path}", "{path} · {problem}" } }
                        } else {
                            StatusPill { status: Status::Healthy, label:"Local field checks passed." }
                            p { class:"ui-field-help", "Kraken checks the full entry on save." }
                        }
                        if saved.submitted && writable { p { "Saving reopens this submission and clears its approvals." } }
                        if let Some(error) = last_error.as_ref() { p { class:"ui-field-error", role:"alert", {diagnostic(error)} } }
                        if writable {
                            div { class:"ui-row",
                                Button { label:if last_error.is_some() { "Retry save" } else { "Save draft" }, icon: Glyph::Files,
                                    variant:if dirty { ButtonVariant::Primary } else { ButtonVariant::Neutral }, disabled:!ready,
                                    on_press:move |_|save.call(None) }
                            }
                        } else {
                            p { {saved.read_only.as_deref().unwrap_or("Read only. Editing requires cms.write.")} }
                        }
                        if !draft.is_empty() {
                            div { class:"ui-row",
                                Button { label:"Compare and review", icon: Glyph::ArrowRight, disabled:pending() || dirty || comparison.read().is_some(),
                                    variant:if dirty { ButtonVariant::Neutral } else { ButtonVariant::Primary },
                                    on_press: move |_| cms.go(View::Review{draft:record.read().draft.clone()}) }
                            }
                        }
                    }
                }
            }
            LeavePrompt { pending:pending(), can_save:ready, action:"Save draft and leave", on_save:move |_| save.call(None) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            submitted: false,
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
