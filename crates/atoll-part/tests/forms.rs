//! Authoring a page requires only the controls and labels it customizes.
#![cfg(test)]

use atoll_part::page::Page;
use serde_json::{Value, json};

fn errors(page: &Page) -> Vec<String> {
    let mut errors = Vec::new();
    page.validate(&mut |_, reason| errors.push(reason.to_owned()));
    errors
}

#[test]
fn studio_supplies_each_omitted_state_label() {
    let mut description = json!({
        "version":1,"address":"sales","title":"Sales",
        "reads":{"sales":{"operation":"shop.daily"}},
        "blocks":[{"id":"total","label":"Daily total","widget":{"kind":"figure","read":"sales","field":"total"}}]
    });
    let page: Page = serde_json::from_value(description.clone()).unwrap();
    assert!(errors(&page).is_empty());
    assert!(serde_json::to_value(page).unwrap().get("states").is_none());
    for name in ["loading", "empty", "stale", "error"] {
        description["states"] = json!({(name):"Custom label"});
        let page: Page = serde_json::from_value(description.clone()).unwrap();
        assert!(errors(&page).is_empty());
        assert_eq!(
            serde_json::to_value(page).unwrap()["states"],
            description["states"]
        );
        description["states"][name] = Value::String(" ".into());
        let page: Page = serde_json::from_value(description.clone()).unwrap();
        assert!(!errors(&page).is_empty());
    }
}
