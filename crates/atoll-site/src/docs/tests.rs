use super::*;

const SUMMARY: &str = "# Summary

[Introduction](README.md)

# Start
- [Try it](guide/quickstart.md)
# Make games
- [Play](guide/make-a-game.md)
# Items, mobs and maps
- [Make an item](guide/publish-content.md)
# Players
- [Moderate](guide/moderation.md)
# Run your server
- [Start again](guide/restart.md)
# Project
- [Developer example](guide/ghost-house.md)";

#[test]
fn five_parts_end_at_project_and_cannot_overwrite_another_page() -> Result<()> {
    let parts = contents(SUMMARY)?;
    assert_eq!(parts.len(), 5);
    assert_eq!(
        parts.iter().map(|p| p.tone).collect::<Vec<_>>(),
        [
            TagTone::Green,
            TagTone::Red,
            TagTone::Pink,
            TagTone::Amber,
            TagTone::Blue
        ]
    );
    let start = dioxus::ssr::render_element(layout::start(&parts, page::REPOSITORY));
    assert_eq!(start.matches("class=\"topic\"").count(), 5);
    assert!(!start.contains("ghost-house"));
    for invalid in ["index", "../outside", "quickstart", "a#bad"] {
        assert!(contents(&SUMMARY.replace("restart", invalid)).is_err());
    }
    assert!(contents(&SUMMARY.replace("# Project", "# Something else")).is_err());
    Ok(())
}

#[test]
fn markdown_keeps_rich_text_and_search_destinations_without_trusting_html() -> Result<()> {
    let parts = contents(SUMMARY)?;
    let source = r#"# Play & learn

Join **your** server.

**You need** a game.

## Try `/play`!

1. Open a game.
2. Start a round.

> **Careful.** Save *first*.

> **Good to know.** [More](restart.md#start-again)

```sh
atoll up
```

```text
Ready
```

```toml
enabled = true
```

| What | When |
| --- | --- |
| Game | Now |

**It worked if** you see a lobby.

<a id="old-alias"></a>
## Try /play!

<script>alert(1)</script>

Hi <b>there</b> [bad](javascript:bad) ![offsite](https://media.test/image)

![Studio](../../crates/atoll-site/pictures/studio-home.webp)

Look for **your** player count.

## Next

- <a id="old-list"></a><a
  id="wrapped"></a>[Read](ghost-house.md#test) a developer example.
- [Roles](../architecture/privacy.md) for your team.
"#;
    let mut index = Vec::new();
    let article = markdown::render(
        source,
        &parts,
        "https://source.test/project",
        "Make games",
        "make-a-game",
        &mut index,
    )?;
    assert_eq!(article.title, "Play & learn");
    assert_eq!(article.description, "Join your server.");
    assert_eq!(article.sections.len(), 3);
    assert_eq!(index[1]["u"], "make-a-game.html#try-play");
    assert_eq!(index[2]["u"], "make-a-game.html#try-play-1");
    assert_eq!(index[1]["t"], "Play & learn");
    assert_eq!(index[1]["h"], "Try /play!");
    assert_eq!(index[1]["g"], "Make games");
    assert!(
        index[2]["x"]
            .as_str()
            .unwrap()
            .contains("Look for your player count.")
    );
    assert!(
        index[1]["x"]
            .as_str()
            .unwrap()
            .contains("Open a game. Start a round.")
    );
    let html = dioxus::ssr::render_element(article.body);
    for marker in [
        "class=\"needs\"",
        "class=\"callout result\"",
        "class=\"callout careful\"",
        "class=\"callout tip-box\"",
        "<ol start=\"1\">",
        "<table>",
        "<th scope=\"col\">What",
        "<td>Now",
        "id=\"old-alias\"",
        "id=\"old-list\"",
        "id=\"wrapped\"",
        "href=\"restart.html#start-again\"",
        "href=\"https://source.test/project/blob/main/docs/guide/ghost-house.md#test\"",
        "href=\"https://source.test/project/blob/main/docs/architecture/privacy.md\"",
        "src=\"../studio-home.webp\"",
        "<figure><img",
        "<figcaption>Look for <strong>your</strong> player count.</figcaption></figure>",
        "id=\"next\"",
        "&#60;script&#62;",
        "&#60;b&#62;",
        "Terminal",
        "Output",
        "TOML",
    ] {
        assert!(html.contains(marker), "{marker} in {html}");
    }
    for forbidden in [
        "<script",
        "<b>",
        "javascript:",
        "media.test",
        "```",
        "**",
        "](",
    ] {
        assert!(!html.contains(forbidden), "{forbidden}");
    }
    assert_eq!(html.matches("data-copy=\"").count(), 2);
    assert!(!html.contains("data-copy=\"sample-2\""));
    Ok(())
}

/// Optional visual fixture. Keep examples outside the exported site, including
/// when this runs in parallel with a publication test.
#[test]
fn search_results_fit_the_reader_contract() -> Result<()> {
    let parts = contents(SUMMARY)?;
    let mut files = Files::new();
    write_page(
        &mut files,
        None,
        "index",
        "Learn Atoll",
        layout::INTRO,
        layout::start(&parts, page::REPOSITORY),
    );
    let mut html = String::from_utf8(files.remove("docs/index.html").unwrap())?;
    let results = html.find("data-found=").unwrap();
    let start = results + html[results..].find('>').unwrap() + 1;
    html.insert_str(start, r#"<a class="found" role="option" aria-selected="true" href="quickstart.html#start-from-source"><span class="found-page">Try Atoll on your computer</span>Start from source<span class="found-text">Start a <mark>lobby</mark> on your computer and join it.</span></a><a class="found" role="option" aria-selected="false" href="make-a-game.html"><span class="found-page">Make a game</span>In Studio<span class="found-text">In the <mark>lobby</mark>, type /play to join.</span></a>"#);
    let html = html
        .replace("<html ", "<html data-reader=\"on\" ")
        .replace("type=\"search\"", "type=\"search\" value=\"lobby\"");
    assert!(html.contains("data-reader=\"on\"") && html.contains("data-find="));
    for part in [
        "[data-found]:empty",
        ".found-page",
        ".found-text",
        ".found mark",
        "[aria-selected=true]",
    ] {
        assert!(style::CSS.contains(part), "{part}");
    }
    if let Some(dir) = std::env::var_os("ATOLL_SITE_EXAMPLE_DIR") {
        fs::write(Path::new(&dir).join("results.html"), html)?;
    }
    Ok(())
}
