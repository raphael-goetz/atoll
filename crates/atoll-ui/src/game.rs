//! Game authoring previews. Owners supply trusted image URLs, authorized content
//! and a local draft. No preview writes to a running game.

mod cards;
pub(crate) mod chat;
#[cfg(feature = "gallery")]
mod gallery;
mod hud;
mod inventory;
mod item;

pub use cards::*;
pub use chat::*;
#[cfg(feature = "gallery")]
pub use gallery::*;
pub use hud::*;
pub use inventory::*;
pub use item::*;

pub(crate) fn stylesheet() -> String {
    [
        chat::CSS,
        item::CSS,
        inventory::CSS,
        hud::CSS,
        cards::CSS,
        #[cfg(feature = "gallery")]
        gallery::CSS,
    ]
    .join("\n")
}

#[cfg(all(test, not(target_arch = "wasm32")))]
fn render<P: Clone + 'static>(props: P, root: fn(P) -> dioxus::prelude::Element) -> String {
    let mut dom = dioxus::prelude::VirtualDom::new_with_props(root, props);
    dom.rebuild_in_place();
    dioxus::ssr::render(&dom)
}
