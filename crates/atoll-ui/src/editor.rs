//! Authoring and review surfaces. The caller owns draft values, permissions and persistence.

mod diff;
mod format;
#[cfg(feature = "gallery")]
mod gallery;
mod key_value;
mod markdown;
mod structured;
mod view;

pub use diff::*;
#[cfg(feature = "gallery")]
pub use gallery::*;
pub use key_value::*;
pub use markdown::*;
pub use structured::*;
pub use view::*;

pub(super) fn stylesheet() -> String {
    [
        diff::CSS,
        key_value::CSS,
        markdown::CSS,
        structured::CSS,
        view::CSS,
        #[cfg(feature = "gallery")]
        gallery::CSS,
    ]
    .join("\n")
}
