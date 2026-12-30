use std::collections::BTreeSet;

use super::*;

/// The browser program reads a docs page with this code before it takes the
/// place of the open one.
#[path = "../../../atoll-voyage/src/web/reader/chapter.rs"]
mod chapter;

fn chapters() -> Result<Vec<String>> {
    let source = fs::read_to_string(root().join("docs/SUMMARY.md"))?;
    Ok(source
        .split_once("# Project")
        .unwrap()
        .0
        .lines()
        .filter_map(|line| {
            let (_, path) = line.split_once("](guide/")?;
            Some(format!("{}.html", path.strip_suffix(".md)")?))
        })
        .collect())
}

#[test]
fn the_guide_is_complete_and_portable_under_a_project_path() -> Result<()> {
    let temp = tempdir()?;
    let config = configure(temp.path(), COMPLETE)?;
    let files = export::build(root(), Some(&config), Vec::new())?;
    let read = |key: &str| std::str::from_utf8(&files[key]).unwrap();
    let sitemap = read("sitemap.xml");
    let headers = read("_headers");
    let chapters = chapters()?;
    let summary = fs::read_to_string(root().join("docs/SUMMARY.md"))?;
    let parts: Vec<_> = summary
        .lines()
        .take_while(|line| *line != "# Project")
        .filter_map(|line| line.strip_prefix("# "))
        .filter(|heading| *heading != "Summary")
        .collect();
    assert_eq!(parts.len(), 6);
    assert_eq!(parts.last(), Some(&"Change Atoll"));
    let mut titles = BTreeSet::new();
    let mut descriptions = BTreeSet::new();
    let mut pages = BTreeSet::new();
    let mut indexed = BTreeSet::new();
    let css = read("docs/docs.css");
    assert!(css.len() < 24_000);
    assert!(!css.contains("@import") && !css.contains("url("));
    for (name, bytes) in &files {
        let Some(file) = name.strip_prefix("docs/").filter(|f| f.ends_with(".html")) else {
            continue;
        };
        let html = std::str::from_utf8(bytes)?;
        check_document(html);
        assert!(bytes.len() < 60_000, "{file} is {} bytes", bytes.len());
        let title = html
            .split_once("<title>")
            .unwrap()
            .1
            .split_once("</title>")
            .unwrap()
            .0;
        assert!(title.starts_with("Atoll Docs · ") && titles.insert(title));
        let description = attributes(html, "name=\"description\" content=\"")
            .next()
            .unwrap();
        assert!(
            !description.is_empty() && descriptions.insert(description),
            "{name}"
        );
        let url = format!("{}/{}", config.address, name);
        assert!(html.contains(&format!("rel=\"canonical\" href=\"{url}\"")));
        assert!(html.contains(&format!("property=\"og:url\" content=\"{url}\"")));
        assert!(sitemap.contains(&format!("<loc>{url}</loc>")));
        assert!(headers.contains(&format!(
            "\n/atoll/{name}\n  Cache-Control: public, max-age=300, no-transform"
        )));
        assert!(html.contains("href=\"../site.css\"") && html.contains("href=\"docs.css\""));
        assert!(
            html.contains("href=\"../privacy.html\"") && html.contains("href=\"../imprint.html\"")
        );
        assert!(
            html.contains("href=\"../index.html#studio\"")
                && html.contains("aria-current=\"true\">Docs")
        );
        assert!(html.contains("type=\"search\"") && html.contains("data-index=\"search.json\""));
        assert_eq!(html.matches("data-find=").count(), 1);
        assert_eq!(html.matches("data-found=").count(), 1);
        assert!(attributes(html, "src=\"").all(|src| src.starts_with("../") && !src.contains(':')));
        let mut ids = BTreeSet::new();
        for id in attributes(html, " id=\"") {
            assert!(ids.insert(id), "{file} has two {id} targets");
        }
        for id in attributes(html, "data-copy=\"") {
            assert!(html.contains(&format!("<code id=\"{id}\">")));
        }
        if file == "index.html" {
            assert_eq!(html.matches("class=\"topic\"").count(), parts.len());
            for label in ["Learn Atoll", "Your first evening", "For developers"] {
                assert!(html.contains(label));
            }
            let developer = html
                .split_once("class=\"dev-links\"")
                .unwrap()
                .1
                .split_once("</section>")
                .unwrap()
                .0;
            assert_eq!(
                attributes(developer, "href=\"").collect::<Vec<_>>(),
                [
                    "code-tour.html",
                    "first-change.html",
                    "add-a-template.html",
                    "game-rules.html",
                    page::repository(Some(&config)),
                ]
            );
            for chapter in &chapters {
                assert!(html.contains(&format!("href=\"{chapter}\"")), "{chapter}");
            }
            continue;
        }
        pages.insert(file);
        let nav = html
            .split_once("class=\"chapters\"")
            .unwrap()
            .1
            .split_once("</nav>")
            .unwrap()
            .0;
        assert_eq!(nav.matches("aria-current=\"page\"").count(), 1);
        let headings: Vec<_> = nav
            .split("<h2>")
            .skip(1)
            .map(|s| s.split_once("</h2>").unwrap().0)
            .collect();
        assert_eq!(headings, parts, "{file}");
        assert!(nav.contains(&format!("href=\"{file}\" aria-current=\"page\"")));
        assert_eq!(
            attributes(nav, "href=\"").skip(1).collect::<Vec<_>>(),
            chapters
        );
        let article = html
            .split_once("<article")
            .unwrap()
            .1
            .split_once("</article>")
            .unwrap()
            .0;
        let outline = html
            .split_once("data-spy=")
            .map_or("", |(_, tail)| tail.split_once("</nav>").unwrap().0);
        let links: Vec<_> = attributes(outline, "href=\"#").collect();
        // Reading begins with the first part. The reader has nothing to add.
        assert_eq!(
            outline.matches(" aria-current=\"true\"").count(),
            usize::from(!links.is_empty())
        );
        assert!(
            links.is_empty() || outline.contains(&format!("href=\"#{}\" aria-current", links[0])),
            "{file}"
        );
        let sections: Vec<_> = attributes(article, "<h2 id=\"").collect();
        assert_eq!(links, sections, "{file}");
        // The chat filter's literal mask is three stars. Check the prose
        // around code samples without rejecting what users should type.
        for segment in article.split("</code>") {
            let prose = segment.split("<code").next().unwrap();
            assert!(
                !prose.contains("```") && !prose.contains("](") && !prose.contains("**"),
                "{file}"
            );
        }
        assert!(html.contains("Improve this page") && html.contains("class=\"doc-pager\""));

        // Every page can take the place of any other one.
        let program = "../voyage/reader-1.js";
        let online = html.replace(
            "</body>",
            &format!("<script type=\"module\" src=\"{program}\"></script></body>"),
        );
        let loaded = ["../site.css", "docs.css", program].map(str::to_owned);
        let taken = chapter::read(&online, file.trim_end_matches(".html"), &loaded)
            .unwrap_or_else(|| panic!("{file} is always loaded anew"));
        assert_eq!(page::escape(&taken.title), title);
        assert_eq!(page::escape(&taken.description), description);
        assert_eq!(taken.canonical, Some(url));
        assert!(html.contains(&format!(
            "tabindex=\"-1\">{}</main>{}</div><div class=\"shore\">",
            taken.main, taken.outline
        )));
        assert!(taken.main.contains(article) && taken.main.contains("class=\"improve\""));
        assert!(taken.outline.contains(outline));
        assert!(html.contains(&format!(
            "{}/blob/main/docs/guide/{}.md",
            page::repository(Some(&config)),
            file.trim_end_matches(".html")
        )));
    }
    assert_eq!(pages.len(), chapters.len());
    let index: Vec<serde_json::Value> = serde_json::from_slice(&files["docs/search.json"])?;
    for item in &index {
        for key in ["u", "t", "h", "g", "x"] {
            assert!(item[key].is_string(), "{key}");
        }
        let url = item["u"].as_str().unwrap();
        let (file, id) = url
            .split_once('#')
            .map_or((url, None), |(f, id)| (f, Some(id)));
        assert!(pages.contains(file), "{url}");
        if let Some(id) = id {
            assert!(
                read(&format!("docs/{file}")).contains(&format!(" id=\"{id}\"")),
                "{url}"
            );
        } else {
            assert!(indexed.insert(file));
        }
    }
    assert_eq!(indexed, pages);
    Ok(())
}

/// Whatever waits for the reader has its place in the first paint already.
#[test]
fn nothing_on_a_docs_page_moves_when_the_reader_arrives() -> Result<()> {
    let files = export::build(root(), None, Vec::new())?;
    let read = |key: &str| std::str::from_utf8(&files[key]).unwrap();
    let css = read("docs/docs.css");
    // Only a browser without scripts hides the search field and Copy.
    let (before, after) = css.split_once("@media (scripting:none) {").unwrap();
    let (inside, after) = after.split_once("\n}").unwrap();
    assert!(inside.contains(".doc-search,.prose [data-copy] { display:none }"));
    let screen = after.split_once("@media print").unwrap().0;
    for rule in before.split('}').chain(screen.split('}')) {
        let hides = rule.contains("display:none") || rule.contains("visibility:hidden");
        let waits = [
            "data-reader",
            "[data-copy]",
            ".doc-search {",
            ".doc-search,",
        ]
        .iter()
        .any(|part| rule.contains(part));
        assert!(!(hides && waits), "{rule}");
    }
    // The list opens at the current page without the reader.
    assert!(css.contains("scroll-initial-target:nearest"));
    assert!(css.contains("@supports not (scroll-initial-target:nearest)"));
    // A picture takes its whole place before it arrives.
    for (name, _, width, _) in crate::assets::SHOTS {
        let rule = format!(".prose img[width=\"{width}\"] {{ width:{width}px }}");
        assert!(css.contains(&rule), "{name}");
    }
    for (name, bytes) in files.iter().filter(|(name, _)| name.starts_with("docs/")) {
        let html = std::str::from_utf8(bytes)?;
        for tag in html.split("<figure><img ").skip(1) {
            let tag = tag.split_once('>').unwrap().0;
            assert!(
                tag.contains(" width=\"") && tag.contains(" height=\""),
                "{name}"
            );
        }
    }
    Ok(())
}

#[test]
fn a_broken_guide_link_or_remote_picture_blocks_installation() -> Result<()> {
    let mut files = export::build(root(), None, Vec::new())?;
    let guide = files.get_mut("docs/restart.html").unwrap();
    guide.extend_from_slice(br##"<a href="missing.html">Missing</a><a href="quickstart.html#absent">Absent</a><img src="https://media.test/image" alt="Off site"><input data-find="" data-index="https://media.test/index">"##);
    let mut issues = Vec::new();
    audit::inspect(&files, None, &mut issues);
    assert_eq!(issues.len(), 4, "{issues:?}");
    assert!(
        issues
            .iter()
            .all(|issue| issue.contains("docs/restart.html"))
    );
    Ok(())
}

#[test]
fn each_guide_page_loads_only_its_own_verified_reader() {
    let mut files = export::Files::from([
        ("index.html".into(), Vec::new()),
        ("site.css".into(), Vec::new()),
        (
            format!("voyage/reader-{}.js", "a".repeat(64)),
            b"reader".to_vec(),
        ),
    ]);
    let reader = crate::program::reader(&files).unwrap();
    let tag = format!("<{reader}></script>");
    for (html, valid) in [
        (tag.clone(), true),
        (String::new(), false),
        (tag.repeat(2), false),
        (tag.replace("sha384-", "sha384-bad"), false),
    ] {
        files.insert("docs/index.html".into(), html.into_bytes());
        let mut issues = Vec::new();
        audit::inspect(&files, None, &mut issues);
        assert_eq!(issues.is_empty(), valid, "{issues:?}");
    }
}

#[test]
fn the_guide_budget_applies_before_installation() {
    let files = export::Files::from([
        ("index.html".into(), Vec::new()),
        ("site.css".into(), Vec::new()),
        ("docs/docs.css".into(), vec![b' '; 24_000]),
        ("docs/long.html".into(), vec![b' '; 60_000]),
        ("docs/short.html".into(), vec![b' '; 59_999]),
    ]);
    let mut issues = Vec::new();
    audit::inspect(&files, None, &mut issues);
    assert_eq!(issues.len(), 2);
    assert!(issues.iter().any(|issue| issue.contains("docs/long.html")));
    assert!(issues.iter().any(|issue| issue.contains("docs/docs.css")));
}
