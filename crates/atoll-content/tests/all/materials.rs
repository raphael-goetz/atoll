//! Keep the small, engine-independent Java carrier profile aligned with the pin.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

use serde_json::{Value, json};

#[test]
fn material_defaults_match_the_pinned_profile() {
    let source: Value =
        serde_json::from_str(include_str!("../../../../vendor/pumpkin/assets/items.json")).unwrap();
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for (name, entry) in source.as_object().unwrap() {
        if name != "air" {
            let components = &entry["components"];
            let size = components["minecraft:max_stack_size"].as_u64().unwrap();
            let damageable = components.get("minecraft:max_damage").is_some();
            groups.entry((size, damageable)).or_default().push(name);
        }
    }
    let profile: Vec<_> = groups
        .into_iter()
        .map(|((size, damageable), mut names)| {
            names.sort();
            json!({"max_stack_size":size, "damageable":damageable, "names":names})
        })
        .collect();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/items/materials.json");
    if std::env::var("ATOLL_BLESS_MATERIALS").as_deref() == Ok("1") {
        std::fs::write(
            &path,
            serde_json::to_string_pretty(&profile).unwrap() + "\n",
        )
        .unwrap();
    }
    let actual: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(actual, json!(profile));
}
