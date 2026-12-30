//! What a docs page hands over when it takes the place of another one.
//!
//! The markup comes from this site's own generator, so exact tags are enough
//! to find the parts. Its tests read every page of the guide this way.

/// The parts that differ from one docs page to the next.
#[derive(Debug)]
pub(super) struct Chapter {
    pub(super) title: String,
    pub(super) description: String,
    /// Only a published site has one.
    pub(super) canonical: Option<String>,
    /// The article with next and previous.
    pub(super) main: String,
    /// "On this page". A short page has none.
    pub(super) outline: String,
}

/// Read the page called `name`. `files` are the program and the style sheets
/// that the open page has loaded. `None` asks for a normal page load.
pub(super) fn read(html: &str, name: &str, files: &[String]) -> Option<Chapter> {
    // After an update of the site a page can need another program or style.
    for tag in [
        "<link rel=\"stylesheet\" href=\"",
        "<script type=\"module\" src=\"",
    ] {
        let mut needed = html.split(tag).skip(1).peekable();
        needed.peek()?;
        if !needed.all(|rest| {
            files
                .iter()
                .any(|file| rest.starts_with(&format!("{file}\"")))
        }) {
            return None;
        }
    }
    let (head, body) = html.split_once("</head>")?;
    // An error page or a page from elsewhere does not mark itself in the list.
    if !body.contains(&format!("\"{name}.html\" aria-current=\"page\"")) {
        return None;
    }
    let (main, rest) = between(body, "<main ", "</main>")?;
    let main = main.split_once('>')?.1;
    let outline = rest.split_once("</div>")?.0;
    if runs(main) || runs(outline) {
        return None;
    }
    Some(Chapter {
        title: plain(between(head, "<title>", "</title>")?.0),
        description: plain(between(head, "<meta name=\"description\" content=\"", "\"")?.0),
        canonical: between(head, "<link rel=\"canonical\" href=\"", "\"").map(|part| plain(part.0)),
        main: main.to_owned(),
        outline: outline.to_owned(),
    })
}

/// The text between two marks and everything after the second.
fn between<'a>(text: &'a str, start: &str, end: &str) -> Option<(&'a str, &'a str)> {
    text.split_once(start)?.1.split_once(end)
}

/// Markup from here enters the open page. Take nothing that could run in it.
/// Quotation marks in the text itself are always written as `&quot;`.
fn runs(html: &str) -> bool {
    html.contains("<script")
        || html.match_indices(" on").any(|(at, on)| {
            html[at + on.len()..]
                .trim_start_matches(|c: char| c.is_ascii_alphabetic())
                .starts_with("=\"")
        })
}

/// Undo the escaping of the page head. The ampersand comes last.
fn plain(text: &str) -> String {
    [
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&#39;", "'"),
        ("&amp;", "&"),
    ]
    .iter()
    .fold(text.to_owned(), |text, (code, sign)| {
        text.replace(code, sign)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r##"<!doctype html>
<html lang="en"><head>
<title>Atoll Docs · Tern&#39;s &quot;one &amp; only&quot; &amp;lt;</title>
<meta name="description" content="You&#39;ll restart a server.">
<link rel="canonical" href="https://example.test/docs/restart.html">
<link rel="stylesheet" href="../site.css?v=1">
<link rel="stylesheet" href="docs.css?v=1">
</head><body><header>Bar</header><div class="doc-layout"><aside><a href="quickstart.html">Try Atoll</a><a href="restart.html" aria-current="page">Restart a server</a></aside><main id="main" tabindex="-1"><article class="prose"><h1 id="top">Restart</h1><p>Turn it on =&quot;now&quot;.</p></article></main><nav class="doc-toc"><a href="#top">Restart</a></nav></div><div class="shore">Footer</div><script type="module" src="../voyage/reader-1.js" integrity="sha384-x"></script></body></html>"##;

    fn files() -> Vec<String> {
        ["../site.css?v=1", "docs.css?v=1", "../voyage/reader-1.js"]
            .map(str::to_owned)
            .to_vec()
    }

    #[test]
    fn a_page_hands_over_its_content_and_the_facts_about_it() {
        let page = read(PAGE, "restart", &files()).unwrap();
        assert_eq!(page.title, "Atoll Docs · Tern's \"one & only\" &lt;");
        assert_eq!(page.description, "You'll restart a server.");
        assert_eq!(
            page.canonical.as_deref(),
            Some("https://example.test/docs/restart.html")
        );
        assert!(page.main.starts_with("<article") && page.main.ends_with("</article>"));
        assert_eq!(
            page.outline,
            r##"<nav class="doc-toc"><a href="#top">Restart</a></nav>"##
        );

        // A preview has no address of its own, a short page no outline.
        let short = PAGE
            .replace("<link rel=\"canonical\"", "<link rel=\"other\"")
            .replace(&page.outline, "");
        let page = read(&short, "restart", &files()).unwrap();
        assert!(page.canonical.is_none() && page.outline.is_empty());
    }

    #[test]
    fn an_unknown_or_newer_page_is_loaded_the_normal_way() {
        let files = files();
        assert!(read(PAGE, "quickstart", &files).is_none());
        assert!(read(PAGE, "start", &files).is_none());
        for (part, instead) in [
            // Another program, another style, one more style, none at all.
            ("reader-1.js", "reader-2.js"),
            ("docs.css?v=1", "docs.css?v=2"),
            (
                "</head>",
                "<link rel=\"stylesheet\" href=\"new.css\"></head>",
            ),
            ("type=\"module\"", "type=\"text/plain\""),
            // Cut off on the way, or no docs page.
            ("</main>", ""),
            ("</div>", ""),
            (" aria-current=\"page\"", ""),
            // Nothing that could run is taken over.
            ("<article", "<script>1</script><article"),
            ("<article", "<article onclick=\"run()\""),
            ("<nav class", "<nav onfocus=\"run()\" class"),
        ] {
            let page = PAGE.replace(part, instead);
            assert_ne!(page, PAGE);
            assert!(read(&page, "restart", &files).is_none(), "{part}");
        }
        assert!(read("", "restart", &files).is_none());
    }
}
