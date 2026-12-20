//! Square player portraits with a local fallback for missing artwork.

use crate::{Icon, Status};
use dioxus::prelude::*;

/// Portrait size at the default text scale.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AvatarSize {
    /// 32 pixels for dense rows.
    Small,
    /// 48 pixels for rosters.
    #[default]
    Medium,
    /// 80 pixels for profiles.
    Large,
}

/// A player head or initials. Use a trusted image source. Set `decorative`
/// beside a visible name to avoid reading the identity twice. A supplied
/// status has its own accessible name even when the portrait is decorative.
#[component]
pub fn Avatar(
    name: String,
    src: Option<String>,
    #[props(default)] size: AvatarSize,
    #[props(default)] decorative: bool,
    status: Option<Status>,
) -> Element {
    let size = match size {
        AvatarSize::Small => "sm",
        AvatarSize::Medium => "md",
        AvatarSize::Large => "lg",
    };
    let src = src.unwrap_or_default();
    let indicator = status.map(|value| (value, value.presentation()));
    rsx! {
        span { class: "ui-avatar ui-avatar-{size}",
            // Reset the load error when the owner supplies a different portrait.
            for source in [src] {
                Portrait { key: "{source}", source, name: name.clone(), decorative }
            }
            if let Some((value, (tone, glyph))) = indicator {
                span { class: "ui-avatar-status", "data-tone": tone, role: "img",
                    aria_label: "{value:?}", title: "{value:?}",
                    Icon { glyph, size: 14 }
                }
            }
        }
    }
}

#[component]
fn Portrait(source: String, name: String, decorative: bool) -> Element {
    let mut failed = use_signal(|| false);
    let name = name.trim();
    let label = if name.is_empty() {
        "Unknown player"
    } else {
        name
    };
    if !source.trim().is_empty() && !failed() {
        return rsx! {
            img { src: source, alt: if decorative { "" } else { label },
                referrerpolicy: "no-referrer", onerror: move |_| failed.set(true) }
        };
    }

    let initials = name
        .split_whitespace()
        .filter_map(|word| word.chars().next())
        .flat_map(char::to_uppercase)
        .take(2)
        .collect::<String>();
    rsx! {
        span { class: "ui-avatar-initials", role: (!decorative).then_some("img"),
            aria_label: (!decorative).then_some(label), aria_hidden: decorative.then_some("true"),
            if initials.is_empty() { "?" } else { "{initials}" }
        }
    }
}

/// A named, wrapping row of portraits. Give each child a stable player key
/// when iterating over a roster.
#[component]
pub fn AvatarGroup(label: String, children: Element) -> Element {
    rsx! {
        span { class: "ui-avatar-group", role: "group", aria_label: label, {children} }
    }
}

pub(super) const CSS: &str = r#"
.ui-avatar-group {
    display:inline-flex; flex-wrap:wrap; align-items:center; gap:var(--space-1);
    max-inline-size:100%; padding:var(--space-1)
}
.ui-avatar {
    --avatar-size:3rem;
    display:inline-grid; place-items:center; position:relative; flex:none; vertical-align:middle;
    outline:var(--stroke-hairline) solid var(--card-edge); outline-offset:calc(-1 * var(--stroke-hairline));
    inline-size:var(--avatar-size); aspect-ratio:1; color:var(--text); background:var(--raised);
    font:400 calc(var(--avatar-size) * .46)/1 var(--font-display)
}
.ui-avatar-sm {--avatar-size:2rem}
.ui-avatar-lg {--avatar-size:5rem}
.ui-avatar > img {
    position:absolute; inset:0; inline-size:100%; block-size:100%; object-fit:cover; image-rendering:pixelated
}
.ui-avatar-status {
    position:absolute; inset-inline-end:calc(-1 * var(--space-1)); inset-block-end:calc(-1 * var(--space-1));
    display:grid; place-items:center; inline-size:18px; block-size:18px; border-radius:var(--radius-pill);
    background:var(--muted); color:var(--canvas); border:var(--stroke-strong) solid var(--canvas)
}
.ui-avatar-status .ui-icon {stroke-width:3}
.ui-avatar-status[data-tone=success] {background:var(--success); color:var(--success-soft)}
.ui-avatar-status[data-tone=warning] {background:var(--warning); color:var(--warning-soft)}
.ui-avatar-status[data-tone=danger] {background:var(--danger); color:var(--danger-soft)}
.ui-avatar-status[data-tone=info] {background:var(--info); color:var(--info-soft)}
@media (forced-colors:active) {
    .ui-avatar, .ui-avatar-status {outline:var(--stroke-hairline) solid CanvasText}
}
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn image_alt_depends_on_whether_the_name_is_already_visible() {
        let html = dioxus::ssr::render_element(rsx! {
            AvatarGroup { label: "Builders",
                Avatar { name: "Player 042", src: "/head.png", size: AvatarSize::Large }
                Avatar { name: "Player 043", src: "/head.png", size: AvatarSize::Small,
                    decorative: true, status: Status::Healthy }
            }
        });
        assert!(html.contains(r#"role="group" aria-label="Builders""#));
        assert!(html.contains("ui-avatar-lg"));
        assert!(html.contains("ui-avatar-sm"));
        assert!(html.contains(r#"alt="Player 042""#));
        assert!(html.contains(r#"alt="""#));
        assert!(!html.contains("Player 043"));
        assert!(html.contains(r#"data-tone="success""#));
        assert!(html.contains(r#"aria-label="Healthy""#));
        assert!(html.contains("<svg"));
    }

    #[test]
    fn initials_keep_the_full_accessible_name_or_stay_decorative() {
        let html = dioxus::ssr::render_element(rsx! {
            Avatar { name: "  reef  scout ", src: "  " }
            Avatar { name: "cove", decorative: true }
            Avatar { name: "" }
        });
        assert!(!html.contains("<img"));
        assert!(html.contains("ui-avatar-md"));
        assert!(html.contains(r#"role="img" aria-label="reef  scout">RS</span>"#));
        assert!(html.contains(r#"aria-hidden="true">C</span>"#));
        assert!(html.contains(r#"aria-label="Unknown player">?</span>"#));
    }
}
