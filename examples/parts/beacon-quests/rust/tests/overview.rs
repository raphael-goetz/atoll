use serde_json::Value;

#[test]
fn published_search_does_not_promise_retired_quests() {
    let page: Value = serde_json::from_str(include_str!("../../studio/quests-page.json")).unwrap();
    let published = page["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["id"] == "published")
        .unwrap();
    let table = &published["widget"];
    let read = &page["reads"][table["read"].as_str().unwrap()];
    assert_eq!(read["operation"], "kraken.entry.search");
    assert_eq!(read["constants"]["schema"], "trail.quest");
    assert!(!published["label"].as_str().unwrap().contains("retired"));
    let columns = table["columns"].as_array().unwrap();
    assert!(columns.iter().all(|c| c["field"] != "tombstone"));
    assert!(columns.iter().any(|c| c["field"] == "revision"));
}
