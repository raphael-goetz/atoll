use crate::CodeBlock;
use dioxus::prelude::*;
use pulldown_cmark::{CodeBlockKind, Event as MdEvent, HeadingLevel, LinkType, Parser, Tag};

// Check the parser's decoded destination, including for references and autolinks.
// Never hand relative URLs to Studio's router or load remote media in a draft.
fn allowed_link(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once(':') else {
        return false;
    };
    if rest.is_empty() || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }
    scheme.eq_ignore_ascii_case("mailto")
        || ((scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
            && rest.strip_prefix("//").is_some_and(|authority| {
                !authority.is_empty() && !authority.starts_with(['/', '\\', '?', '#'])
            }))
}

// Consume the balanced subtree as text. Code blocks contain text events only.
// Image descriptions can contain nested formatting and links.
fn literal(events: &mut Parser<'_>) -> String {
    let mut text = String::new();
    let mut depth = 1;
    for event in events {
        match event {
            MdEvent::Start(_) => depth += 1,
            MdEvent::End(_) => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            MdEvent::Text(s) | MdEvent::Code(s) | MdEvent::Html(s) | MdEvent::InlineHtml(s) => {
                text.push_str(&s);
            }
            MdEvent::SoftBreak | MdEvent::HardBreak => text.push('\n'),
            _ => {}
        }
    }
    text
}

fn wrap(tag: Tag<'_>, children: Element) -> Element {
    match tag {
        Tag::Paragraph => rsx! { p { {children} } },
        Tag::Heading { level, .. } => match level {
            HeadingLevel::H1 => rsx! { h1 { {children} } },
            HeadingLevel::H2 => rsx! { h2 { {children} } },
            HeadingLevel::H3 => rsx! { h3 { {children} } },
            HeadingLevel::H4 => rsx! { h4 { {children} } },
            HeadingLevel::H5 => rsx! { h5 { {children} } },
            HeadingLevel::H6 => rsx! { h6 { {children} } },
        },
        Tag::BlockQuote(_) => rsx! { blockquote { {children} } },
        Tag::List(Some(first)) => rsx! { ol { start: "{first}", {children} } },
        Tag::List(None) => rsx! { ul { {children} } },
        Tag::Item => rsx! { li { {children} } },
        Tag::Emphasis => rsx! { em { {children} } },
        Tag::Strong => rsx! { strong { {children} } },
        Tag::HtmlBlock => rsx! { div { class: "ui-md-literal", {children} } },
        Tag::Link {
            link_type,
            dest_url,
            ..
        } => {
            let url = if link_type == LinkType::Email {
                format!("mailto:{dest_url}")
            } else {
                dest_url.into_string()
            };
            if allowed_link(&url) {
                rsx! { a { href: url, rel: "noopener noreferrer", {children} } }
            } else {
                children
            }
        }
        _ => children,
    }
}

// Build only known Dioxus elements. HTML events and code are ordinary text
// nodes in both SSR and WASM. Bound recursion for deeply nested pasted input.
fn render_events(events: &mut Parser<'_>, depth: usize) -> (Element, bool) {
    let mut nodes = Vec::new();
    let mut has_text = false;
    while let Some(event) = events.next() {
        let node = match event {
            MdEvent::End(_) => break,
            MdEvent::Start(Tag::CodeBlock(kind)) => {
                let language = match kind {
                    CodeBlockKind::Fenced(info) => {
                        info.split_whitespace().next().unwrap_or("").to_owned()
                    }
                    CodeBlockKind::Indented => String::new(),
                };
                let code = literal(events);
                rsx! { CodeBlock { language, code } }
            }
            MdEvent::Start(Tag::Image { .. }) => {
                let alt = literal(events);
                has_text |= !alt.trim().is_empty();
                rsx! { "{alt}" }
            }
            MdEvent::Start(_) if depth >= 32 => {
                let text = literal(events);
                has_text |= !text.trim().is_empty();
                rsx! { "{text}" }
            }
            MdEvent::Start(tag) => {
                let (children, labelled) = render_events(events, depth + 1);
                has_text |= labelled;
                // Empty descriptions must not create invisible keyboard stops.
                if !labelled && matches!(tag, Tag::Link { .. }) {
                    children
                } else {
                    wrap(tag, children)
                }
            }
            MdEvent::Text(s) | MdEvent::Html(s) | MdEvent::InlineHtml(s) => {
                has_text |= !s.trim().is_empty();
                rsx! { "{s}" }
            }
            MdEvent::Code(s) => {
                has_text |= !s.trim().is_empty();
                rsx! { code { class: "ui-md-inline", "{s}" } }
            }
            MdEvent::SoftBreak => rsx! { " " },
            MdEvent::HardBreak => rsx! { br {} },
            MdEvent::Rule => rsx! { hr {} },
            _ => continue,
        };
        nodes.push(node);
    }
    (rsx! { {nodes.into_iter()} }, has_text)
}

/// Display CommonMark with Studio typography and copyable code blocks.
/// Raw HTML is literal text. Only HTTP, HTTPS and mailto destinations become
/// links. Images show their descriptions without making network requests.
#[component]
pub fn MarkdownView(source: String) -> Element {
    rsx! {
        div { class: "ui-markdown-view",
            {render_events(&mut Parser::new(&source), 0).0}
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-markdown-view {
  color:var(--text); font:var(--type-body); letter-spacing:var(--tracking-body);
  overflow-wrap:anywhere; min-inline-size:0;
}
.ui-markdown-view :where(ul,ol,blockquote) { margin:0; padding-inline-start:var(--space-6) }
.ui-markdown-view :where(p,li) { max-inline-size:65ch }
.ui-markdown-view :where(a) { display:inline }
.ui-markdown-view > * + *, .ui-markdown-view :where(blockquote,li) > * + :where(p,ul,ol,figure,blockquote) {
  margin-block-start:var(--space-3);
}
.ui-markdown-view > * + :where(h1,h2,h3,h4,h5,h6) { margin-block-start:var(--space-6) }
.ui-markdown-view blockquote {
  border-inline-start:var(--stroke-strong) solid var(--accent);
  padding-inline-start:var(--space-4); color:var(--muted);
}
.ui-markdown-view hr { border:0; border-block-start:var(--stroke-hairline) solid var(--border); margin-inline:0 }
.ui-md-literal { white-space:pre-wrap }
.ui-md-inline { background:var(--raised); color:var(--text); padding:var(--space-half) var(--space-1) }
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    fn render(source: &str) -> String {
        dioxus::ssr::render_element(rsx! { MarkdownView { source } })
    }

    #[test]
    fn block_and_inline_html_are_escaped_even_inside_markdown() {
        let html = render(
            "<script>alert(1)</script>\n\n<img src=x onerror=alert(1)>\n\n\
             Text <b onclick='bad()'>here</b> and **<svg onload=bad()>**",
        );
        for name in ["script", "img", "b ", "svg"] {
            assert!(!html.contains(&format!("<{name}")), "{html}");
            assert!(html.contains(&format!("&#60;{name}")), "{html}");
        }
        assert!(html.contains("onerror=alert(1)&#62;"));
        assert!(html.contains("&#60;/script&#62;"));
        assert!(html.contains("&#60;/b&#62;"));
    }

    #[test]
    fn blocked_destinations_keep_their_labels_and_images_never_load() {
        for url in [
            "javascript:alert(1)",
            "JaVaScRiPt:alert%281%29",
            "javascript&#x3a;alert(1)",
            "data:text/html,bad",
            "file:///local",
            "//example.invalid",
            "/internal",
            "#target",
            "java&#9;script:bad",
            "https:",
            "blob:https://example.invalid",
        ] {
            let html = render(&format!("[**label**]({url})"));
            assert!(html.contains("<strong>label</strong>"), "{html}");
            assert!(!html.contains("href="), "{html}");
        }
        let html =
            render("[blocked][x]\n\n[x]: data:text/html,bad\n\n![alt](https://example.invalid/a)");
        assert!(html.contains("blocked") && html.contains("alt"));
        assert!(!html.contains("href=") && !html.contains("<img"));
    }

    #[test]
    fn only_visible_link_labels_become_keyboard_stops() {
        let html = render(
            "[](https://example.invalid) [ ](https://example.invalid) \
             [![](image)](https://example.invalid) [**guide**](https://example.invalid)",
        );
        assert_eq!(html.matches("href=").count(), 1, "{html}");
        assert!(html.contains("<strong>guide</strong></a>"));
    }

    #[test]
    fn links_allow_only_supported_schemes_with_safe_attributes() {
        let html = render(
            "[help](https://example.invalid) <HTTP://example.invalid> [contact](mailto:help) \
             [test](https://example.invalid/&quot;onload=&quot;bad)",
        );
        assert_eq!(html.matches("href=").count(), 4, "{html}");
        assert_eq!(html.matches("rel=\"noopener noreferrer\"").count(), 4);
        assert!(html.contains("href=\"mailto:help\""));
        assert!(!html.contains("\"onload=\"bad"));
    }

    #[test]
    fn markdown_uses_native_structure_and_the_shared_code_block() {
        let html = render(
            "## Tide pool\n\n> **Swim** *east*  \nUse `/map`.\n\n3. Dock\n4. Pier\n\n\
             ```toml extra\nopen = true\n```\n\n---\n\n- End",
        );
        for expected in [
            "ui-markdown-view",
            "<h2>Tide pool</h2>",
            "<blockquote>",
            "<strong>Swim</strong>",
            "<em>east</em>",
            "<br",
            "ui-md-inline",
            "<ol start=\"3\"",
            "<li>Dock</li>",
            "ui-code-block",
            "toml",
            "Copy code",
            "<hr",
            "<ul>",
        ] {
            assert!(html.contains(expected), "{expected} in {html}");
        }
    }

    #[test]
    fn deep_input_preserves_text_with_bounded_markup() {
        let html = render(&format!("{}deep", "> ".repeat(512)));
        assert!(html.contains("deep"));
        assert_eq!(html.matches("<blockquote>").count(), 32);
    }
}
