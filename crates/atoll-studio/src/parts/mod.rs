//! Installed pages and recipes. All labels and values are plain text.
mod index;
mod page;
mod recipe;
mod review;

use atoll_ui::{
    Button,
    page::{PageHead, Trouble, Waiting},
};
use dioxus::prelude::*;
pub(crate) use index::{Index, Rows, Target, Word, rows, use_directory, words};
pub(crate) use review::{effects, lists, notices};
use serde_json::Value;
use std::collections::BTreeSet;

use crate::{Route, instances::read, live, workspace::Session};
use index::{Directory, GET};

/// Resolve the address again on every visit. Never trust a title, permission
/// or operation name from a link, history or a different network.
#[component]
pub(crate) fn Open() -> Element {
    let directory = use_context::<Directory>();
    let route = use_route::<Route>();
    let state = directory.data.read();
    let Some(index) = &state.value else {
        return if state.error.is_some() {
            rsx! { Trouble { title:"Couldn’t open this page", body:"Check your connection and try again.", on_retry:directory.refresh } }
        } else {
            rsx! { Waiting { what:"pages" } }
        };
    };
    let Some(item) = index.find(&route) else {
        return rsx! { PageHead { title:"Page unavailable", summary:rsx! {
            "This page is off or you don’t have permission to see it."
        } } };
    };
    let generation = index.generation;
    let input = item.request(generation);
    let operations = match &item.target {
        Target::Page { operations, .. } => operations.clone(),
        Target::Recipe { .. } => BTreeSet::new(),
    };
    // Drop every private result immediately if this page loses a grant.
    let key = format!("{route}/{operations:?}");
    rsx! {
        p { class:"ui-page-summary", {item.origin()} }
        if let Some(last_success) = state.stale_since() {
            live::RefreshNotice { last_success, on_retry:directory.refresh }
        }
        for (input, operations) in [(input, operations)] {
            Document { key:"{key}", input, operations, title:item.title.clone(), stale:state.error.is_some() }
        }
    }
}

#[component]
fn Document(input: Value, operations: BTreeSet<String>, title: String, stale: bool) -> Element {
    let session = use_context::<Session>();
    let directory = use_context::<Directory>();
    let (mut data, since) =
        live::reads::use_kept(use_reactive((&input,), move |(input,)| async move {
            let value = read::<Value>(&(session.client)(), GET, &input).await?;
            Ok((input, value))
        }));
    let result = data.read();
    let retry = move |_| {
        directory.refresh.call(());
        data.restart();
    };
    rsx! {
        {live::reads::warning(since, "this page")}
        match result.as_ref() {
            None => rsx! { Waiting { what:title } },
            Some(Err(_)) => rsx! { Trouble { title:"Couldn’t open this page",
                body:"Check that the part is still available and try again.", on_retry:retry } },
            Some(Ok((loaded, value))) => rsx! {
                if loaded != &input { p { role:"status", "The part changed. Checking your edits…" } }
                if since().is_some() { Button { label:"Refresh", on_press:retry } }
                if let Some(name) = loaded["recipe"].as_str() {
                    {recipe::render(title, name, loaded["generation"].as_u64().unwrap_or_default(),
                        value, stale || since().is_some() || loaded != &input)}
                } else if let Some(address) = loaded["address"].as_str() {
                    {page::screen(address, loaded, value, operations,
                        stale || since().is_some() || loaded != &input)}
                }
            },
        }
    }
}
