//! Plain-text support conversations, ticket triage and case review.
//! Callers supply authorized records in display order and handle operation intents.

mod assistant;
mod composer;
mod conversation;
mod desk;
mod moderation;
mod notifications;
mod thread;

pub use assistant::*;
pub use composer::*;
pub use conversation::*;
pub use desk::*;
pub use moderation::*;
pub use notifications::*;
pub use thread::*;

#[cfg(feature = "gallery")]
mod gallery;
#[cfg(feature = "gallery")]
pub use gallery::*;

pub(crate) fn stylesheet() -> String {
    [
        assistant::CSS,
        composer::CSS,
        conversation::CSS,
        desk::CSS,
        moderation::CSS,
        notifications::CSS,
        thread::CSS,
    ]
    .join("\n")
}

#[cfg(all(test, not(target_arch = "wasm32")))]
fn render(root: fn() -> dioxus::prelude::Element) -> String {
    let mut dom = dioxus::prelude::VirtualDom::new(root);
    dom.rebuild_in_place();
    dioxus::ssr::render(&dom)
}
