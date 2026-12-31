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

fn refund() -> Value {
    json!({
        "version":1,"address":"refund","title":"Refund a sale","reads":{},
        "blocks":[
            {"id":"editor","label":"Refund details","widget":{
                "kind":"operation_form","operation":"shop.refund",
                "fields":[{"path":"/reason","label":"Reason"},{"path":"/sale/receipt","label":"Receipt"}]
            }},
            {"id":"send","label":"Request refund","widget":{
                "kind":"action","primary":true,
                "call":{"operation":"shop.refund","arguments":{"reason":"editor.reason","sale":"editor.sale"}}
            }}
        ]
    })
}

#[test]
fn an_operation_form_supplies_inputs_without_a_content_entry() {
    let description = refund();
    let page: Page = serde_json::from_value(description.clone()).unwrap();
    assert!(errors(&page).is_empty());
    assert_eq!(
        serde_json::to_value(&page).unwrap()["blocks"][0]["widget"]["kind"],
        "operation_form"
    );
    #[cfg(unix)]
    jsonschema::validator_for(&serde_json::to_value(atoll_part::page::schema()).unwrap())
        .unwrap()
        .validate(&description)
        .unwrap();
}

#[test]
fn operation_forms_keep_named_fields_and_actions_together() {
    let reject = |description| {
        let page: Page = serde_json::from_value(description).unwrap();
        assert!(!errors(&page).is_empty());
    };
    let mut other = refund();
    other["blocks"][1]["widget"]["call"]["operation"] = json!("shop.buy");
    reject(other);
    let mut wrong = refund();
    wrong["blocks"][1]["widget"]["call"]["arguments"]["reason"] = json!("editor.sale");
    reject(wrong);
    let mut missing = refund();
    missing["blocks"][1]["widget"]["call"]["arguments"]["private"] = json!("editor.private");
    reject(missing);
    let mut duplicate = refund();
    duplicate["blocks"][0]["widget"]["fields"][1]["path"] = json!("/reason");
    reject(duplicate);
    let mut bad = refund();
    bad["blocks"][0]["widget"]["operation"] = json!("refund");
    reject(bad);
}
