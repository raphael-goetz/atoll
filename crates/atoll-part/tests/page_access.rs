//! Two people can open one page and see different parts of it.
#![cfg(test)]

use std::collections::BTreeSet;

use atoll_part::page::Page;

fn quests() -> Page {
    serde_json::from_str(include_str!(
        "../../../examples/parts/beacon-quests/studio/quests-page.json"
    ))
    .unwrap()
}

fn blocks(page: &Page) -> Vec<&str> {
    page.blocks.iter().map(|block| block.id.as_str()).collect()
}

fn valid(page: &Page) {
    page.validate(&mut |id, message| panic!("{id}: {message}"));
}

#[test]
fn a_page_keeps_only_what_one_person_can_use() {
    let page = quests();
    assert_eq!(page.operations().len(), 10);
    let full = page.only(|_| true).unwrap();
    assert_eq!(
        serde_json::to_value(&full).unwrap(),
        serde_json::to_value(&page).unwrap()
    );
    assert!(page.only(|_| false).is_none());

    let reader = page.only(|name| name == "kraken.entry.search").unwrap();
    assert_eq!(blocks(&reader), ["published"]);
    assert_eq!(reader.operations(), BTreeSet::from(["kraken.entry.search"]));
    valid(&reader);

    // Approving and publishing need the checked candidate. Without that read
    // both buttons could never work, although the person may use them.
    let page = page.only(|name| name != "kraken.draft.validate").unwrap();
    assert!(!page.reads.contains_key("candidate"));
    let shown = blocks(&page);
    assert!(shown.contains(&"review"));
    assert!(!shown.contains(&"approve") && !shown.contains(&"publish"));
    valid(&page);
}

#[test]
fn a_form_goes_with_the_entry_that_it_edits() {
    let page: Page = serde_json::from_str(include_str!(
        "../../../examples/parts/beacon-quests/studio/quest-form.json"
    ))
    .unwrap();
    assert!(page.picks_entries() && !quests().picks_entries());
    assert_eq!(page.definitions(), BTreeSet::from(["trail.quest"]));
    let viewer = page.only(|name| name == "kraken.draft.entry").unwrap();
    assert_eq!(blocks(&viewer), ["quest", "preview"]);
    valid(&viewer);
    // The form, its preview and the button all start from this read.
    assert!(page.only(|name| name != "kraken.draft.entry").is_none());
}

#[test]
fn a_page_that_helps_one_player_looks_for_players_and_entries() {
    let page: Page = serde_json::from_str(include_str!(
        "../../../examples/parts/beacon-quests/studio/players-page.json"
    ))
    .unwrap();
    valid(&page);
    assert!(page.picks_entries() && page.picks_players());
    assert!(!quests().picks_players());
    assert!(page.only(|name| name != "trail.reset").is_none());
}
