//! Advanced fields and form layout. Keep IDs stable across edits and let the
//! form owner validate submissions, persist values and handle uploads.

mod choices;
mod color;
mod dates;
mod files;
mod inline;
mod layout;

pub use choices::*;
pub use color::*;
pub use dates::*;
pub use files::*;
pub use inline::*;
pub use layout::*;

pub(super) fn stylesheet() -> String {
    [
        layout::CSS,
        inline::CSS,
        files::CSS,
        choices::CSS,
        color::CSS,
        dates::CSS,
    ]
    .join("\n")
}

#[cfg(all(test, not(target_arch = "wasm32")))]
fn render(root: fn() -> dioxus::prelude::Element) -> String {
    let mut dom = dioxus::prelude::VirtualDom::new(root);
    dom.rebuild_in_place();
    dioxus::ssr::render(&dom)
}

#[cfg(feature = "gallery")]
mod gallery;
#[cfg(feature = "gallery")]
pub use gallery::*;
