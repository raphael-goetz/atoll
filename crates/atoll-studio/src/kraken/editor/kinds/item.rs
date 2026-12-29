//! The item editor. The form of the type already asks its questions, with the
//! picture beside it.

use dioxus::prelude::*;

use super::{Kind, Page, no_check, no_name};
use crate::kraken::editor::{Fields, PreviewPane, fields::Node, text};

pub(super) const KIND: Kind = Kind {
    schema: "atoll.item",
    page: |page| rsx! { Item { page } },
    check: no_check,
    name: no_name,
    shown: &[
        "/display_name",
        "/lore",
        "/material",
        "/model",
        "/components",
        "/tags",
        "/fallback",
        "/permission",
        "/translations",
    ],
    more: &[],
    technical: &[],
};

#[component]
fn Item(page: Page) -> Element {
    let Page {
        form,
        saved,
        payload,
        version,
        dirty,
        writable,
    } = page;
    let node = form.def.schema["json_schema"].clone();
    rsx! {
        PreviewPane { family:text(&form.def.schema["id"]), version, saved, payload, dirty }
        Fields { writable, Node { form, node, path:"", label:"Fields", required:true } }
    }
}
