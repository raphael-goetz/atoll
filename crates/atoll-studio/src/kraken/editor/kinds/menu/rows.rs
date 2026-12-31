//! A menu can show the list of an installed part in place of its own pages.
//! The part brings the words, the pictures and the order, and each player
//! sees rows of their own. The author only says what opens it.
use atoll_ui::{Choice, Select};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{Fields, Languages, MoreOptions, Page, Problem, openers, title, words};
use crate::kraken::editor::fields::Definition;

/// First version of the type that can show a list.
pub(in crate::kraken) const VERSION: u32 = 3;
const OWN: &str = "own";

/// Whether this version of the type can show a list.
fn able(def: &Definition) -> bool {
    !def.schema["json_schema"]["properties"]["list"].is_null()
}

pub(super) fn chosen(document: &Value) -> Option<&str> {
    document["list"].as_str().filter(|list| !list.is_empty())
}

/// The same menu with a list, or with one empty page of its own.
fn showing(document: &Value, list: Option<&str>, name: &str) -> Value {
    let mut next = document.clone();
    let Some(fields) = next.as_object_mut() else {
        return next;
    };
    fields.remove("list");
    let pages = match list {
        Some(list) => {
            fields.insert("list".into(), json!(list));
            json!([])
        }
        None => {
            let title = words::fresh(document, &title(name));
            json!([{"title":title,"rows":3,"background":null,"slots":[]}])
        }
    };
    fields.insert("pages".into(), pages);
    next
}

/// What stands in the window. Without an installed list there is nothing to
/// choose.
#[component]
pub(super) fn Contents(page: Page) -> Element {
    let mut body = page.form.body;
    let lists = crate::parts::rows();
    let list = chosen(&page.payload).map(str::to_owned);
    if lists.is_empty() && list.is_none() {
        return rsx! {};
    }
    if !able(&page.form.def) {
        return rsx! { p { class:"ui-field-help", "This menu is older than the lists of installed parts. Make a new menu to show one." } };
    }
    let mut options = vec![Choice::new(OWN, "Items that you place")];
    options.extend(lists.iter().map(|row| Choice::new(&row.list, &row.title)));
    if let Some(list) = &list
        && !lists.iter().any(|row| row.list == *list)
    {
        options.push(Choice::new(list, "A list that is not here"));
    }
    let name = crate::kraken::names::words(&page.saved.key);
    rsx! {
        Select { id:"kr-shows", label:"What players see", options, value:list.unwrap_or_else(||OWN.into()),
            on_select:move |next:String| {
                let document = body.peek().payload.clone();
                let next = Some(next.as_str()).filter(|next| *next != OWN);
                if next != chosen(&document) {
                    body.write().set("",showing(&document,next,&name));
                }
            } }
    }
}

/// The page of a menu that shows a list.
#[component]
pub(super) fn Listed(page: Page) -> Element {
    let list = chosen(&page.payload).unwrap_or_default().to_owned();
    let lists = crate::parts::rows();
    let row = lists.iter().find(|row| row.list == list);
    let command = row
        .filter(|row| row.on)
        .and_then(|row| row.command.as_ref())
        .map(|name| format!("Players can also type /{name} in the chat."));
    let Page {
        form,
        saved,
        writable,
        dirty,
        ..
    } = page.clone();
    rsx! {
        aside { class:"ce-preview-column k-stack", aria_label:"What players see",
            if let Some(row) = row {
                h3 { "{row.title}" }
                p { "Every player sees rows of their own here, such as how far they are. The installed part brings the texts, the pictures and what a click does." }
                if let Some(command) = command { p { class:"ui-field-help", "{command}" } }
            } else {
                p { role:"status", "No part that is turned on has this list, so players only read that it is not there. Turn the part on in Settings, or choose something else." }
            }
            openers::Openers { form:form.clone(), id:saved.id.clone(), draft:saved.draft.clone(), writable, dirty }
        }
        Fields { writable,
            Contents { page }
            Problem { form:form.clone(), path:"/list" }
            MoreOptions { form:form.clone(), paths:vec!["/locales".into()],
                Languages { form:form.clone() }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_menu_shows_a_list_or_pages_but_never_both() {
        let own = crate::kraken::editor::kinds::start("atoll.menu", "Quests").unwrap();
        let mut list = showing(&own, Some("trail.quest_list"), "Quests");
        assert_eq!(chosen(&list), Some("trail.quest_list"));
        assert_eq!(list["pages"], json!([]));
        assert_eq!(list["locales"], own["locales"]);
        list["opened_by"] = json!(["cnt_compass"]);
        let back = showing(&list, None, "Quests");
        assert_eq!(chosen(&back), None);
        assert_eq!(back["pages"][0]["title"]["packaged"], "Quests");
        assert_eq!(back["opened_by"], list["opened_by"]);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_version_with_lists_is_the_one_that_atoll_installs() {
        let catalog = atoll_kraken::builtin::BindingCatalog::default();
        let menu = catalog
            .schemas()
            .into_iter()
            .find(|schema| schema.id == "atoll.menu")
            .unwrap();
        assert!(menu.version >= VERSION);
        assert!(!menu.json_schema["properties"]["list"].is_null());
    }
}
