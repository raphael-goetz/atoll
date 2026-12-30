//! One checked page and only its permitted reads. No markup, CSS, URLs,
//! event handlers or confirmation text come from the description.
mod data;
mod table;

use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

use atoll_part::{
    Definition,
    page::{Block, Page, Widget},
};
use atoll_types::{ApiError, ErrorCode};
use atoll_ui::{
    Button, ButtonVariant,
    page::{Ago, Figure, PageHead},
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::Value;

use super::review::{Request, Review};
use crate::{Route, workspace::Session};
use data::{Catalog, Snapshot, field, invalid, missing, text};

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
    rsx! {
        for operations in [operations] {
            View { key:"{generation}", address:address.to_owned(), raw:value.clone(), operations, generation, stale }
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
) -> Element {
    let session = use_context::<Session>();
    let route = use_route::<Route>();
    let document = use_hook(|| Description::parse(raw, &address).map(Rc::new));
    let Ok(document) = document else {
        return rsx! { PageHead { title:"Page unavailable" }
            if let Err(message) = document { p { role:"alert", "{message}" } }
        };
    };
    let catalog = use_hook(|| Rc::new(data::permitted(&session.catalog.peek(), &operations)));
    let mut report = use_signal(|| Snapshot::from_route(&route));
    let mut request = use_signal(|| None::<Request>);
    let mut saved = use_signal(|| false);
    let source = document.clone();
    let available = catalog.clone();
    let mut loading = use_resource(move || {
        let mut next = report.peek().clone();
        let doc = source.clone();
        let available = available.clone();
        async move {
            next.refresh(&doc.page, &available, session).await;
            report.set(next);
        }
    });
    let busy = loading.pending();
    let pending = request.read().is_some();
    let page = &document.page;
    let states = &page.states;
    let snapshot = report.read();
    let view = ViewState {
        route: &route,
        page,
        catalog: &catalog,
        snapshot: &snapshot,
        request,
        generation,
        disabled: stale || busy || pending || !session.connected(),
    };
    rsx! {
        PageHead { title:page.title.clone(), actions:rsx! {
            Button { label:"Refresh", variant:ButtonVariant::Quiet, disabled:busy || pending,
                on_press:move |_| loading.restart() }
        } }
        if saved() { p { role:"status", "Change applied." } }
        if let Some(at) = snapshot.stale() {
            p { role:"status", "Last updated " Ago { at:at.to_string() } ". "
                {states.stale.as_deref().unwrap_or("Some results are out of date.")}
            }
        }
        if busy {
            p { role:"status", aria_busy:"true", {states.loading.as_deref().unwrap_or("Loading this page…")} }
        }
        if !busy || snapshot.sources.len() > 2 {
            div { class:"ui-stack", {view.blocks(&page.blocks)} }
        }
        if pending {
            Review { request, on_saved:move |_| { saved.set(true); loading.restart(); } }
        }
    }
}

struct ViewState<'a> {
    route: &'a Route,
    page: &'a Page,
    catalog: &'a Catalog,
    snapshot: &'a Snapshot,
    request: Signal<Option<Request>>,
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
                columns,
            } => {
                let mut value = self.result(read)?;
                if let Some(name) = rows {
                    value = field(value, name)
                        .ok_or_else(|| invalid(format!("The field {name} is missing.")))?;
                }
                table::render(
                    self.route,
                    block,
                    value,
                    columns,
                    self.page.states.empty.as_deref().unwrap_or("No rows yet."),
                )
            }
            Widget::Action { call, primary } => {
                let op = self
                    .catalog
                    .get(&call.operation)
                    .ok_or_else(|| missing(&call.operation))?;
                let input = self.snapshot.input(call, op)?;
                let action = Request {
                    generation: self.generation,
                    operation: call.operation.clone(),
                    input,
                };
                let mut request = self.request;
                rsx! { Button { label:label.clone(), id:format!("part-action-{}", block.id),
                    variant:if *primary { ButtonVariant::Game } else { ButtonVariant::Secondary },
                    disabled:self.disabled, on_press:move |_| {
                        if request.peek().is_none() { request.set(Some(action.clone())); }
                    }
                } }
            }
            Widget::Form { .. } | Widget::OperationForm { .. } | Widget::Preview { .. } => {
                return Err(invalid("The form is unavailable."));
            }
        })
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use serde_json::json;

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
