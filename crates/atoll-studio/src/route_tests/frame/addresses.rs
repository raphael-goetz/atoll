//! Check both detail preferences after a direct navigation. Exercise real
//! records so a loading view or a missing-record message cannot stand in for
//! a detail page. Report all mismatches together by public route pattern.

use super::*;
use crate::route_tests::games::with_templates;

fn patterns() -> impl Iterator<Item = &'static str> {
    include_str!("../../main.rs").lines().filter_map(|line| {
        let line = line.trim();
        let route = line
            .strip_prefix("#[route(\"")
            .or_else(|| line.strip_prefix("#[redirect(\""))?;
        route.split(['?', '"']).next()
    })
}

fn page(html: &str) -> Option<&str> {
    let main = html.split_once("<main ")?.1;
    let (attributes, content) = main.split_once('>')?;
    let content = content.split_once("</main>")?.0;
    (attributes.contains("id=\"ui-page-title\"")
        && !content.is_empty()
        && !content.contains("ui-page-wait")
        && !content.contains("ui-spinner")
        && !content.contains("ui-skeleton"))
    .then_some(content)
}

fn counts(page: &str) -> (usize, usize, usize) {
    let tags = page.split('<').filter_map(|part| part.split_once('>'));
    let headings = tags
        .clone()
        .filter(|(tag, _)| tag.split_ascii_whitespace().next() == Some("h1"))
        .count();
    let blue = tags
        .clone()
        .filter(|(tag, _)| {
            tag.contains("data-variant=\"game\"") || tag.contains("data-variant=\"primary\"")
        })
        .count();
    let details = tags
        .filter(|(tag, title)| tag.starts_with("summary") && title.trim() == "Technical details")
        .count();
    (headings, blue, details)
}

#[test]
fn count_visible_controls_without_matching_body_text_or_the_header() {
    let markup = r#"<header>Show technical details</header><main id="ui-page-title">
        <h1 tabindex="-1">Settings</h1><h1>Another</h1><h2>Other</h2>
        <a data-variant="game">Start</a><button data-variant="primary">Go</button>
        <button data-variant="ghost">Other</button><p>Technical details</p>
        <details><summary>Technical details</summary></details></main>"#;
    assert_eq!(counts(page(markup).unwrap()), (2, 2, 1));
}

#[tokio::test]
async fn every_address_has_one_title_and_at_most_one_blue_action_and_one_technical_section() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (client, host) = with_templates(&store).await;
    let network = sample_network(&client, &store).await;
    let scoped = client.clone().with_scope(Scope::Network(network));
    let groups =
        control::list::<instances::GroupInfo>(&client, "group.list", json!({"network_id":network}))
            .await
            .unwrap();
    let group = groups[0].id;
    let copies = control::list::<instances::Replica>(
        &client,
        "instance.list",
        json!({"network_id":network, "group_id":group}),
    )
    .await
    .unwrap();
    let instance = copies[0].base.id;
    let map = change(
        &scoped,
        "map.create",
        json!({"generator":"void","name":"Island"}),
    )
    .await;
    change(
        &scoped,
        "game.scaffold",
        json!({"template":"capture","key":"hill","name":"Hill","values":{}}),
    )
    .await;

    let mut failures = Vec::new();
    let mut visited = 0;
    for pattern in patterns() {
        let path = pattern
            .replace(":map", map["id"].as_str().unwrap())
            .replace(":branch", "main")
            .replace(":revision", map["branches"]["main"].as_str().unwrap())
            .replace(":group", &group.to_string())
            .replace(":instance", &instance.to_string())
            .replace(":game_key", "hill")
            .replace(":name", "system.info")
            .replace(":..path", "servers/old");
        assert!(!path.contains(':'), "Add a fixture for {pattern}");
        let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(format!(
            "{path}?network={network}"
        )));
        let mut dom = VirtualDom::new(App)
            .with_root_context(history)
            .with_root_context(client.clone());
        dom.rebuild_in_place();
        let result = timeout(Duration::from_secs(20), async {
            let mut initial = None;
            loop {
                let html = dioxus::ssr::render(&dom);
                if let Some(content) = page(&html) {
                    if let Some(before) = initial {
                        let switch = html.split_once("id=\"studio-show-technical\"").unwrap().1;
                        if switch
                            .split_once('>')
                            .unwrap()
                            .0
                            .contains("aria-checked=\"true\"")
                        {
                            return [before, counts(content)];
                        }
                    } else {
                        initial = Some(counts(content));
                        interact(&mut dom, "studio-account-trigger", None);
                        interact(&mut dom, "studio-show-technical", Some("true"));
                        continue;
                    }
                }
                dom.wait_for_work().await;
                dom.render_immediate(&mut NoOpMutations);
            }
        })
        .await;
        visited += 1;
        match result {
            Ok(states) => {
                for (mode, counts) in ["off", "on"].into_iter().zip(states) {
                    if !matches!(counts, (1, 0..=1, 0..=1)) {
                        let (headings, blue, details) = counts;
                        failures.push(format!("{pattern} with details {mode} has {headings} headings, {blue} blue actions and {details} technical sections"));
                    }
                }
            }
            Err(_) => failures.push(format!("{pattern} did not finish loading")),
        }
    }
    host.abort();
    assert!(visited >= 28, "Found only {visited} routes and redirects");
    assert!(
        failures.is_empty(),
        "Checked {visited} addresses. {}",
        failures.join("\n")
    );
}

/// The host answers an address that no page has with Studio itself.
#[tokio::test]
async fn an_unknown_address_says_so_and_leads_home_after_the_sign_in() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (client, host) = with_templates(&store).await;
    let network = sample_network(&client, &store).await;
    let path = "/servers/old";
    let stranger = client.clone().cookie("ended");
    open(&stranger, path, &["id=\"sign-in-form\""]).await;
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(path));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(client);
    dom.rebuild_in_place();
    let html = settle(&mut dom, "the missing page", |html| {
        html.contains("This page doesn’t exist</h1>")
    })
    .await;
    let home = format!("href=\"/overview?network={network}\"");
    assert!(page(&html).unwrap().contains(&home));
    assert!(!html.contains("aria-current"), "no place holds this page");
    host.abort();
}
