use super::{ShellNavigation, follow};
use crate::{Glyph, Icon};
use dioxus::prelude::*;

// Keep both ends and a maximum of seven slots, including the gaps. Never
// allocate a list proportional to an unbounded page count from the server.
fn page_numbers(current: usize, total: usize) -> Vec<usize> {
    if total <= 7 {
        return (1..=total).collect();
    }
    let middle = if current <= 4 {
        2..=5
    } else if current >= total - 3 {
        total - 4..=total - 1
    } else {
        current - 1..=current + 1
    };
    [1].into_iter().chain(middle).chain([total]).collect()
}

/// One-based page links with a named navigation landmark. Supply a pure
/// `href` builder for internal routes, including any active filters. Normal
/// clicks use [`ShellNavigation`] when provided. Modified clicks stay native.
/// A zero total shows an empty message. Other totals clamp the current page
/// into range, including when a filter reduces the result count.
#[component]
pub fn Pagination(
    current: usize,
    total: usize,
    href: Callback<usize, String>,
    #[props(default = "Pagination".into())] label: String,
    #[props(default)] disabled: bool,
) -> Element {
    if total == 0 {
        return rsx! { p { class: "ui-caption", role: "status", "No pages" } };
    }
    let current = current.clamp(1, total);
    let pages = page_numbers(current, total);
    let navigate = try_consume_context::<ShellNavigation>();
    let link = |page: Option<usize>, name: String, selected: bool, content: Element| {
        let url = page.filter(|_| !disabled).map(|p| href.call(p));
        rsx! {
            a {
                href: url.clone(), aria_label: name, aria_current: selected.then_some("page"),
                role: url.is_none().then_some("link"), aria_disabled: url.is_none().then_some("true"),
                onclick: move |event| {
                    if let Some(url) = &url {
                        follow(event, url, navigate);
                    }
                },
                {content}
            }
        }
    };
    let previous = (current > 1).then_some(current - 1);
    let next = (current < total).then(|| current + 1);
    rsx! {
        nav { class: "ui-pagination", aria_label: label,
            ul {
                li { class: "ui-page-prev",
                    {link(previous, "Previous page".into(), false, rsx! {
                        Icon { glyph: Glyph::ChevronRight }
                        span { class: "ui-page-direction", "Previous" }
                    })}
                }
                for (index, &page) in pages.iter().enumerate() {
                    li { key: "{page}", class: "ui-page-number", "data-current": "{page == current}",
                        if index > 0 && page - pages[index - 1] > 1 {
                            span { class: "ui-page-gap", aria_hidden: "true", Icon { glyph: Glyph::More } }
                        }
                        {link(Some(page), format!("Page {page} of {total}"), page == current, rsx! {
                            "{page}"
                            if page == current {
                                span { class: "ui-page-total", aria_hidden: "true", "/ {total}" }
                            }
                        })}
                    }
                }
                li { class: "ui-page-next",
                    {link(next, "Next page".into(), false, rsx! {
                        span { class: "ui-page-direction", "Next" }
                        Icon { glyph: Glyph::ChevronRight }
                    })}
                }
            }
        }
    }
}

pub(crate) const CSS: &str = r#"
.ui-pagination { container: ui-pages / inline-size; inline-size:100%; --page-size:max(var(--ui-target),var(--size-md)) }
.ui-pagination ul,.ui-pagination li,.ui-pagination a,.ui-page-gap {
  display:flex; align-items:center; justify-content:center; gap:var(--space-1); max-inline-size:100% }
.ui-pagination ul { flex-wrap:wrap; padding:var(--space-1); margin:0; list-style:none }
.ui-pagination li { flex:none }
.ui-pagination a,.ui-page-gap { min-block-size:var(--page-size); min-inline-size:var(--page-size) }
.ui-pagination a { padding-inline:var(--space-2); color:var(--text); border:var(--stroke-hairline) solid transparent;
  text-decoration:none; text-transform:uppercase; font:var(--type-label); letter-spacing:var(--tracking-label);
  font-variant-numeric:tabular-nums }
.ui-pagination a[aria-current] { border-color:var(--edge); background:var(--raised); text-decoration:underline }
.ui-page-gap { color:var(--muted) }
.ui-pagination a[aria-disabled=true] { color:var(--muted); background:var(--canvas); border-color:var(--border) }
.ui-pagination a[href]:hover,.ui-preview-hover .ui-page-next a {
  border-color:var(--edge-strong,var(--text)); background:var(--raised) }
.ui-pagination a[href]:active,.ui-preview-press .ui-page-next a { background:var(--action); color:var(--on-action) }
.ui-preview-focus .ui-page-next a { outline:var(--stroke-focus) solid var(--focus); outline-offset:var(--stroke-offset) }
.ui-page-prev svg { scale:-1 1 }
.ui-page-total { display:none }
@container ui-pages (width < 40rem) { .ui-page-direction { display:none } }
@container ui-pages (width < 26rem) {
  .ui-pagination .ui-page-number[data-current=false],.ui-page-gap { display:none }
  .ui-page-total { display:inline }
}
"#;

#[cfg(feature = "gallery")]
#[component]
pub(crate) fn PaginationGallery() -> Element {
    rsx! {
        div { class: "ui-stack",
            h3 { "Pagination" }
            for (name, state, current, total) in [
                ("Revisions", "", 8, 24),
                ("First page · hover", "ui-preview-hover", 1, 4),
                ("Keyboard focus", "ui-preview-focus", 2, 4),
                ("Pressed", "ui-preview-press", 3, 4),
                ("Last page", "", 4, 4),
                ("Loading revisions…", "", 1, 1),
                ("Could not load the next page. Try again.", "", 2, 3),
                ("No matching revisions", "", 0, 0),
            ] {
                div { key: "{name}", class: state,
                    p { class: "ui-caption", "{name}" }
                    Pagination { current, total, label: name, disabled: total == 1, href: |_| "#navigation".to_owned() }
                }
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[component]
    fn Sample(current: usize, total: usize, #[props(default)] disabled: bool) -> Element {
        rsx! { Pagination { current, total, disabled, href: |page| format!("?page={page}") } }
    }

    #[test]
    fn page_window_is_bounded_even_at_the_last_representable_page() {
        assert_eq!(page_numbers(1, 8), [1, 2, 3, 4, 5, 8]);
        assert_eq!(page_numbers(5, 9), [1, 4, 5, 6, 9]);
        assert_eq!(page_numbers(8, 8), [1, 4, 5, 6, 7, 8]);
        let end = usize::MAX;
        assert_eq!(page_numbers(end, end).len(), 6);
        let html = dioxus::ssr::render_element(rsx! { Sample { current: end, total: end } });
        assert_eq!(html.matches("aria-disabled=\"true\"").count(), 1);
    }

    #[test]
    fn landmark_has_one_current_page_and_noninteractive_gaps() {
        let html = dioxus::ssr::render_element(rsx! { Sample { current: 8, total: 24 } });
        assert!(html.contains("<nav class=\"ui-pagination\""));
        assert!(html.contains("aria-label=\"Pagination\""));
        assert_eq!(html.matches("aria-current=\"page\"").count(), 1);
        assert!(html.contains("aria-label=\"Page 8 of 24\""));
        assert_eq!(html.matches("class=\"ui-page-gap\"").count(), 2);
        assert_eq!(html.matches("href=\"?page=7\"").count(), 2);
        assert_eq!(html.matches("href=\"?page=9\"").count(), 2);
        assert!(html.contains("class=\"ui-page-total\""));
        assert!(CSS.contains("@container ui-pages (width < 26rem)"));
    }

    #[test]
    fn no_dead_links_for_boundaries_disabled_or_empty_pages() {
        let html = dioxus::ssr::render_element(rsx! { Sample { current: 0, total: 2 } });
        assert!(!html.contains("?page=0"));
        assert!(html.contains("aria-label=\"Previous page\""));
        assert_eq!(html.matches("aria-disabled=\"true\"").count(), 1);
        let html =
            dioxus::ssr::render_element(rsx! { Sample { current: 8, total: 3, disabled: true } });
        assert!(!html.contains("href="));
        assert!(html.contains("aria-label=\"Page 3 of 3\""));
        let html = dioxus::ssr::render_element(rsx! { Sample { current: 0, total: 0 } });
        assert!(html.contains("No pages"));
        assert!(!html.contains("aria-current"));
    }
}
