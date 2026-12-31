//! One checked page and only its permitted reads. No markup, CSS, URLs,
//! event handlers or confirmation text come from the description.
mod controls;
mod data;
mod forms;
mod player;
mod table;

use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

use atoll_part::{
    Definition,
    page::{Block, Column, Page, Widget, cell},
};
use atoll_types::{ApiError, ErrorCode};
use atoll_ui::{
    Button, ButtonVariant, TableCell, TableColumn,
    page::{Ago, Figure, PageHead},
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::Value;

use super::review::{Request, Review};
use crate::{Route, kraken::EntryTable, workspace::Session};
use data::{Catalog, Snapshot, field, invalid, missing, text};
pub(super) use player::Names;

atoll_types::define_id!(DraftId, "drf");

#[derive(Deserialize)]
struct Description {
    page: Page,
    #[serde(default)]
    definitions: BTreeMap<String, Definition>,
}

impl Description {
    fn parse(raw: Value, address: &str) -> Result<Self, String> {
        let document: Self =
            serde_json::from_value(raw).map_err(|_| "This page couldn’t be read.".to_owned())?;
        if document.page.address != address {
            return Err("The part returned a different page.".into());
        }
        let mut issue = None;
        document.page.validate(&mut |id, message| {
            issue.get_or_insert_with(|| format!("{id} · {message}."));
        });
        issue.map_or(Ok(document), Err)
    }
}

pub(super) fn screen(
    address: &str,
    input: &Value,
    value: &Value,
    operations: BTreeSet<String>,
    stale: bool,
) -> Element {
    let generation = input["generation"].as_u64().unwrap_or_default();
    rsx! { PageVersion { address:address.to_owned(),raw:value.clone(),operations,generation,stale } }
}

/// A generation change elsewhere in the network must not erase a form.
/// A changed description cannot reinterpret edits made to the old fields.
/// The enclosing document is still unmounted immediately on a grant change.
#[derive(Clone)]
struct Version {
    generation: u64,
    raw: Value,
}

impl Version {
    fn accepts(&self, raw: &Value, dirty: bool) -> bool {
        !dirty || self.raw == *raw
    }
}

#[component]
fn PageVersion(
    address: String,
    raw: Value,
    operations: BTreeSet<String>,
    generation: u64,
    stale: bool,
) -> Element {
    let drafts = use_signal(forms::Drafts::new);
    use_context_provider(|| Names(Signal::new(BTreeMap::new())));
    let dirty = !drafts.read().is_empty();
    let mut active = use_signal(|| Version {
        generation,
        raw: raw.clone(),
    });
    use_effect(use_reactive(
        (&generation, &raw, &dirty),
        move |(generation, raw, dirty)| {
            let advance =
                active.peek().generation != generation && active.peek().accepts(&raw, dirty);
            if advance {
                active.set(Version { generation, raw });
            }
        },
    ));
    let shown = active.read();
    let changed = shown.generation != generation;
    rsx! {
        if changed && !shown.accepts(&raw,dirty) {
            p { role:"alert", "This page changed. Your edits are still here. Discard them to open the updated page." }
        }
        for operations in [operations] {
            View { key:"{shown.generation}", address:address.clone(), raw:shown.raw.clone(), operations,
                generation:shown.generation, stale:stale || changed, drafts }
        }
    }
}

#[component]
fn View(
    address: String,
    raw: Value,
    generation: u64,
    operations: BTreeSet<String>,
    stale: bool,
    mut drafts: Signal<forms::Drafts>,
) -> Element {
    let session = use_context::<Session>();
    let route = use_route::<Route>();
    let nav = use_navigator();
    let document = use_hook(|| Description::parse(raw, &address).map(Rc::new));
    let Ok(document) = document else {
        return rsx! { PageHead { title:"Page unavailable" }
            if let Err(message) = document { p { role:"alert", "{message}" } }
        };
    };
    let catalog = use_hook(|| Rc::new(data::permitted(&session.catalog.peek(), &operations)));
    let mut report = use_signal(|| Snapshot::from_route(&route));
    let request = use_signal(|| None::<Request>);
    let mut options = use_signal(forms::Options::new);
    let submitted = use_signal(BTreeSet::<String>::new);
    let mut saved = use_signal(|| false);
    let source = document.clone();
    let available = catalog.clone();
    let mut loading = use_resource(move || {
        let mut next = report.peek().clone();
        let doc = source.clone();
        let available = available.clone();
        async move {
            next.refresh(&doc.page, &available, session).await;
            options.set(forms::pickers(&doc, &available, &next, session).await);
            report.set(next);
        }
    });
    let busy = loading.pending();
    let pending = request.read().is_some();
    let page = &document.page;
    let states = &page.states;
    let dirty = !drafts.read().is_empty();
    crate::kraken::use_edits(dirty, false);
    let mut snapshot = report.read().clone();
    let loaded = snapshot.sources.len() > 2;
    let prepared = forms::prepare(&document, &catalog, &mut snapshot, &drafts.read());
    let picker_rows = options.read();
    let current = route.clone();
    let turn = use_callback(move |(alias, forward): (String, bool)| {
        if loading.pending() || !drafts.peek().is_empty() || request.peek().is_some() {
            return;
        }
        if let Some(window) = report.write().windows.get_mut(&alias) {
            window.turn(forward);
        }
        loading.restart();
    });
    let about = page.about_player();
    let mut chosen = use_signal(|| None::<String>);
    let view = ViewState {
        route: &route,
        page,
        catalog: &catalog,
        snapshot: &snapshot,
        request,
        drafts,
        submitted,
        forms: &prepared,
        options: &picker_rows,
        turn,
        generation,
        disabled: stale || busy || pending || !session.connected(),
    };
    rsx! {
        PageHead { title:page.title.clone(), actions:rsx! {
            if dirty {
                Button { label:"Discard changes", variant:ButtonVariant::Quiet, disabled:pending,
                    on_press:move |_| { drafts.write().clear(); saved.set(false); } }
            }
            Button { label:"Refresh", variant:ButtonVariant::Quiet, disabled:stale || busy || pending,
                on_press:move |_| { report.write().windows.clear(); loading.restart(); } }
        } }
        if dirty { p { role:"status", "Unsaved changes" } }
        else if saved() { p { role:"status", "Change applied." } }
        if let Some(at) = snapshot.stale() {
            p { role:"status", "Last updated " Ago { at:at.to_string() } ". "
                {states.stale.as_deref().unwrap_or("Some results are out of date.")}
            }
        }
        if busy {
            p { role:"status", aria_busy:"true", {states.loading.as_deref().unwrap_or("Loading this page…")} }
        }
        if about {
            player::PlayerField { id:"part-player", label:"Player", value:chosen(), disabled:stale || pending || dirty,
                on_choose:move |next:Option<String>| {
                    if *chosen.peek() != next {
                        report.write().select_player(next.as_deref());
                        chosen.set(next);
                        loading.restart();
                    }
                } }
        }
        if (!busy || loaded) && (!about || chosen.read().is_some()) {
            div { class:"ui-stack", {view.blocks(&page.blocks)} }
        }
        if pending {
            Review { request, on_saved:move |output:Value| {
                drafts.write().retain(|id,_| !submitted.peek().contains(id));
                saved.set(true);
                if drafts.peek().is_empty()
                    && let Some(next) = after_save(&current,&output) {
                    nav.replace(next);
                } else {
                    loading.restart();
                }
            } }
        }
        crate::kraken::LeavePrompt { pending, can_save:false, action:"Review changes",on_save:move |_|{} }
    }
}

/// Carry the server's edit version into the next review and reload. An
/// arbitrary receipt cannot redirect the browser to another entry or draft.
fn after_save(route: &Route, output: &Value) -> Option<Route> {
    let mut next = route.clone();
    let Route::PartPage {
        draft: Some(id),
        expected,
        ..
    } = &mut next
    else {
        return None;
    };
    if output["draft_id"].as_str()? != id.as_str() {
        return None;
    }
    let version = output["edit_version"].as_u64()?;
    if version <= expected.as_deref()?.parse::<u64>().ok()? {
        return None;
    }
    *expected = Some(version.to_string());
    Some(next)
}

struct ViewState<'a> {
    route: &'a Route,
    page: &'a Page,
    catalog: &'a Catalog,
    snapshot: &'a Snapshot,
    request: Signal<Option<Request>>,
    drafts: Signal<forms::Drafts>,
    submitted: Signal<BTreeSet<String>>,
    forms: &'a forms::Prepared,
    options: &'a forms::Options,
    turn: Callback<(String, bool)>,
    generation: u64,
    disabled: bool,
}

impl ViewState<'_> {
    fn blocks(&self, blocks: &[Block]) -> Element {
        rsx! {
            for block in blocks {
                div { key:"{block.id}", {self.block(block).unwrap_or_else(|error| {
                    let message = match error.code {
                        ErrorCode::InvalidInput | ErrorCode::Forbidden => error.message,
                        _ => self.page.states.error.clone().unwrap_or_else(|| "Couldn’t load this. Try refreshing the page.".into()),
                    };
                    rsx! { p { role:"status", strong { "{block.label} " } "{message}" } }
                })} }
            }
        }
    }

    fn result(&self, alias: &str) -> Result<&Value, ApiError> {
        if let Some(answer) = self.snapshot.sources.get(alias)
            && let Some(value) = &answer.value
        {
            return Ok(value);
        }
        self.snapshot.value(alias)
    }

    /// The schema of a column, from the operation that fills the table.
    fn column(&self, read: &str, rows: Option<&str>, column: &Column) -> Option<&Value> {
        let op = self.catalog.get(&self.page.reads.get(read)?.operation)?;
        cell(&op.output_schema, rows, &column.field)
    }

    /// Every entry of a type, with the numbers that the read has about it.
    fn entries(
        &self,
        block: &Block,
        schema: &str,
        (read, rows): (&str, Option<&str>),
        found: &Value,
        columns: &[Column],
    ) -> Result<Element, ApiError> {
        let (Some((first, rest)), Route::PartPage { network, .. }) =
            (columns.split_first(), self.route)
        else {
            return Err(invalid("This table has no column."));
        };
        let network = network.as_deref().and_then(|id| id.parse().ok());
        let network = network.ok_or_else(|| invalid("Choose a network first."))?;
        let counts = |column: &Column| {
            let schema = self.column(read, rows, column);
            schema.is_some_and(|own| own["type"] == "integer" || own["type"] == "number")
        };
        let cells = found.as_array().into_iter().flatten().filter_map(|row| {
            let id = field(row, &first.field)?.as_str()?.to_owned();
            let cells = rest.iter().map(|own| table::cell(field(row, &own.field)));
            Some((id, cells.collect()))
        });
        let nothing = rest.iter().map(|column| match counts(column) {
            true => TableCell::Number(0.0, "0".into()),
            false => TableCell::Text(String::new()),
        });
        let headings = rest.iter().map(|column| TableColumn {
            label: column.label.clone(),
            numeric: counts(column),
            secondary: false,
        });
        let environment = self.snapshot.value("context.environment")?;
        Ok(rsx! {
            EntryTable { id:format!("part-table-{}", block.id), title:block.label.clone(), network,
                environment:text(environment), schema, primary:first.label.clone(),
                columns:headings.collect::<Vec<_>>(), cells:cells.collect::<BTreeMap<_,_>>(),
                nothing:nothing.collect::<Vec<_>>(),
                empty:self.page.states.empty.as_deref().unwrap_or("Make the first one here.") }
        })
    }

    fn block(&self, block: &Block) -> Result<Element, ApiError> {
        let label = &block.label;
        Ok(match &block.widget {
            Widget::Section { children } => rsx! {
                section { class:"ui-stack", h2 { "{label}" } {self.blocks(children)} }
            },
            Widget::Details { children } => rsx! {
                details { class:"ui-page-details", summary { "{label}" }
                    div { class:"ui-stack", {self.blocks(children)} }
                }
            },
            Widget::Figure { read, field: name } => {
                let value = field(self.result(read)?, name)
                    .ok_or_else(|| invalid(format!("The field {name} is missing.")))?;
                rsx! { Figure { label:label.clone(), value:text(value) } }
            }
            Widget::Table {
                read,
                rows,
                entries,
                columns,
            } => {
                let mut value = self.result(read)?;
                if let Some(name) = rows {
                    value = field(value, name)
                        .ok_or_else(|| invalid(format!("The field {name} is missing.")))?;
                }
                if let Some(schema) = entries {
                    let read = (read.as_str(), rows.as_deref());
                    return self.entries(block, schema, read, value, columns);
                }
                let held = columns.iter().filter_map(|column| {
                    let schema = self.column(read, rows.as_deref(), column)?;
                    let known = self.options.get(schema["x-atoll-type"].as_str()?)?;
                    Some((column.field.as_str(), known.as_deref().ok()?))
                });
                let table = table::render(
                    self.route,
                    block,
                    value,
                    columns,
                    &held.collect(),
                    self.page.states.empty.as_deref().unwrap_or("No rows yet."),
                );
                let turn = self.turn;
                let previous = read.clone();
                let next = read.clone();
                let locked = self.disabled || !self.drafts.read().is_empty();
                rsx! {
                    {table}
                    if let Some(window) = self.snapshot.windows.get(read) && (window.previous() || window.more()) {
                        div { class:"ui-row", role:"group", aria_label:format!("More rows in {label}"),
                            Button { label:"Previous results", variant:ButtonVariant::Quiet, disabled:locked || !window.previous(),
                                on_press:move |_| turn.call((previous.clone(),false)) }
                            Button { label:"Next results", variant:ButtonVariant::Quiet, disabled:locked || !window.more(),
                                on_press:move |_| turn.call((next.clone(),true)) }
                        }
                    }
                }
            }
            Widget::Action { call, primary } => {
                let op = self
                    .catalog
                    .get(&call.operation)
                    .ok_or_else(|| missing(&call.operation))?;
                let input = self.snapshot.input(call, op)?;
                let used = call
                    .arguments
                    .values()
                    .filter_map(|path| path.split('.').next())
                    .filter(|root| self.forms.contains_key(*root))
                    .map(str::to_owned)
                    .collect::<BTreeSet<_>>();
                let empty_patch = call.arguments.values().any(|path| {
                    path.strip_suffix(".changes").is_some_and(|id| {
                        self.forms.contains_key(id) && !self.drafts.read().contains_key(id)
                    })
                });
                let mut submitted = self.submitted;
                let action = Request {
                    generation: self.generation,
                    operation: call.operation.clone(),
                    input,
                };
                let mut request = self.request;
                rsx! { Button { label:label.clone(), id:format!("part-action-{}", block.id),
                    variant:if *primary { ButtonVariant::Game } else { ButtonVariant::Secondary },
                    disabled:self.disabled || empty_patch, on_press:move |_| {
                        if request.peek().is_none() {
                            submitted.set(used.clone());
                            request.set(Some(action.clone()));
                        }
                    }
                } }
            }
            Widget::Form { .. } | Widget::OperationForm { .. } => {
                self.form(&block.id, label, false)?
            }
            Widget::Preview { form } => self.form(form, label, true)?,
        })
    }

    fn form(&self, id: &str, label: &str, preview: bool) -> Result<Element, ApiError> {
        let form = self
            .forms
            .get(id)
            .ok_or_else(|| invalid("This form is unavailable."))?
            .as_ref()
            .map_err(Clone::clone)?;
        Ok(controls::Controls {
            id,
            form,
            preview,
            drafts: self.drafts,
            options: self.options,
            disabled: self.disabled || form.problem.is_some(),
        }
        .render(label))
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn unsaved_values_only_follow_an_unchanged_form() {
        let page = Version {
            generation: 3,
            raw: json!({"page":{"version":1},"definitions":{"island":{"version":1}}}),
        };
        let mut next = page.raw.clone();
        assert!(page.accepts(&next, true));
        next["definitions"]["island"]["version"] = json!(2);
        assert!(!page.accepts(&next, true));
        assert!(page.accepts(&next, false));
    }

    #[test]
    fn only_a_newer_receipt_for_the_selected_draft_updates_the_link() {
        let id = DraftId::generate();
        let route = format!("/parts/garden?draft={id}&expected=3")
            .parse::<Route>()
            .unwrap();
        assert!(
            after_save(
                &route,
                &json!({"draft_id":DraftId::generate(),"edit_version":4})
            )
            .is_none()
        );
        assert!(after_save(&route, &json!({"draft_id":id,"edit_version":2})).is_none());
        let updated = after_save(&route, &json!({"draft_id":id,"edit_version":4})).unwrap();
        let again = updated.to_string().parse::<Route>().unwrap();
        let snapshot = Snapshot::from_route(&again);
        assert_eq!(snapshot.value("selection.draft_id").unwrap(), &json!(id));
        assert_eq!(snapshot.value("selection.edit_version").unwrap(), 4);
    }

    #[cfg(unix)]
    #[test]
    fn beacon_quests_reopens_by_its_checked_address_with_a_failed_delivery_beside_the_draft() {
        use crate::parts::Index;
        use atoll_part::ActiveSet;
        use atoll_types::{ContentId, NetworkId, OperationDescriptor};
        use std::path::Path;

        fn mount() -> Element {
            let (route, document, entry) = use_context::<(Route, Rc<Description>, ContentId)>();
            let mut snapshot = Snapshot::from_route(&route);
            snapshot.put("published", json!({"revision":3}));
            snapshot.put("proposed", json!({"revision":4}));
            snapshot.put(
                "entries",
                json!({"items":[{"id":entry,"key":"Light the beacon","revision":3}]}),
            );
            snapshot.put(
                "drafts",
                json!({"items":[{"draft_id":"drf_01J00000000000000000000001",
                "name":"New route","edit_version":6,"status":"draft","changes":[{"id":entry}]}]}),
            );
            snapshot.put("progress", json!({"active":12,"completed":4,"steps":[]}));
            snapshot.put(
                "delivery",
                json!({"items":[{"consumer":"Lobby","desired":4,"active":3,
                "reason":"The map is missing.","blocked_reason":null}]}),
            );
            let view = ViewState {
                route: &route,
                page: &document.page,
                catalog: &Catalog::new(),
                snapshot: &snapshot,
                request: use_signal(|| None),
                drafts: use_signal(forms::Drafts::new),
                submitted: use_signal(BTreeSet::new),
                forms: &forms::Prepared::new(),
                options: &forms::Options::new(),
                turn: use_callback(|_| {}),
                generation: 3,
                disabled: false,
            };
            view.blocks(&document.page.blocks)
        }

        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/parts/beacon-quests");
        let set = ActiveSet::from_folders(3, &[root]).unwrap();
        let pages = set
            .parts()
            .flat_map(|part| part.documents.pages.values())
            .collect::<Vec<_>>();
        let items = pages
            .iter()
            .map(|page| {
                json!({
                    "kind":"page","part":"trail.beacon_quests",
                    "address":page.address,"title":page.title,"area":page.area,
                    "operations":page.reads.values().map(|call|&call.operation).collect::<Vec<_>>()
                })
            })
            .collect::<Vec<_>>();
        let index: Index =
            serde_json::from_value(json!({"generation":set.generation(),"items":items})).unwrap();
        let network = NetworkId::generate();
        let url = format!("/parts/quests?network={network}");
        let route = url.parse::<Route>().unwrap();
        let item = index.find(&route).unwrap();
        let input = item.request(index.generation);
        assert_eq!(input, json!({"generation":3,"address":"quests"}));
        let page = pages
            .iter()
            .find(|p| p.address == input["address"].as_str().unwrap())
            .unwrap();
        let doc = Description::parse(json!({"page":page}), "quests").unwrap();
        let registry = atoll_auth::registry().unwrap();
        let read = &doc.page.reads["entries"];
        let descriptor = registry.descriptor(&read.operation).unwrap();
        let op: OperationDescriptor = serde_json::from_value(json!(descriptor)).unwrap();
        assert_eq!(
            Snapshot::from_route(&route).input(read, &op).unwrap(),
            json!({"schema":"trail.quest"})
        );
        let entry = ContentId::generate();
        let doc = Rc::new(doc);
        for route in [item.route(network), route] {
            let mut dom = VirtualDom::new(mount).with_root_context((route, doc.clone(), entry));
            dom.rebuild_in_place();
            let html = dioxus::ssr::render(&dom);
            for label in [
                "Light the beacon",
                "New route",
                "The map is missing.",
                "Draft revision",
            ] {
                assert!(html.contains(label), "{label}");
            }
            assert!(!html.contains("part-action-publish"));
        }
    }

    #[test]
    fn unknown_operations_and_fields_stay_beside_their_controls() {
        fn page() -> Element {
            let route = "/parts/garden".parse::<Route>().unwrap();
            let document = Description::parse(json!({
                "page":{"version":1,"title":"Garden","address":"garden",
                "reads":{"counts":{"operation":"garden.count"}},
                "blocks":[
                    {"id":"details","label":"<script>more</script>","widget":{"kind":"details","children":[
                        {"id":"ready","label":"Ready","widget":{"kind":"figure","read":"counts","field":"ready"}},
                        {"id":"missing","label":"Late","widget":{"kind":"figure","read":"counts","field":"late"}}
                    ]}},
                    {"id":"go","label":"Start","widget":{"kind":"action","primary":true,"call":{"operation":"gone.start"}}}
                ]}
            }), "garden").unwrap();
            let mut snapshot = Snapshot::from_route(&route);
            snapshot.put("counts", json!({"ready":42}));
            let view = ViewState {
                route: &route,
                page: &document.page,
                catalog: &Catalog::new(),
                snapshot: &snapshot,
                request: use_signal(|| None),
                drafts: use_signal(forms::Drafts::new),
                submitted: use_signal(BTreeSet::new),
                forms: &forms::Prepared::new(),
                options: &forms::Options::new(),
                turn: use_callback(|_| {}),
                generation: 1,
                disabled: false,
            };
            view.blocks(&document.page.blocks)
        }
        let mut dom = VirtualDom::new(page);
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        assert!(html.contains("Ready") && html.contains("42"));
        assert!(html.contains("field late") && html.contains("gone.start"));
        assert!(!html.contains("<script>") && !html.contains("part-action-go"));
    }
}
