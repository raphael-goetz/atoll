use serde_json::Value;

/// A player's running cooldown stays under its original group. Changing
/// the duration affects the next use. Removing the check or looking under
/// a different key would let the player bypass the remainder of the wait.
pub(super) fn replacement_reason(old: &Value, next: &Value) -> Option<&'static str> {
    if old["material"] != next["material"] {
        return Some("The item's base material changed.");
    }
    let before = &old["components"]["use_cooldown"];
    if before.is_null() {
        return None;
    }
    let after = &next["components"]["use_cooldown"];
    if after.is_null() {
        return Some("An item lost its use cooldown.");
    }
    // Pumpkin's implicit group is the pack selector for modeled items and
    // the permanent item ID otherwise. Replacing a model keeps its selector.
    let implicit_changed =
        before["group"].is_null() && old["model"].is_null() != next["model"].is_null();
    if before["group"] != after["group"] || implicit_changed {
        return Some("An item's cooldown group changed.");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn switching_between_id_and_model_selector_would_bypass_a_running_cooldown() {
        let plain =
            json!({"material":"minecraft:paper","components":{"use_cooldown":{"seconds":3}}});
        let mut modeled = plain.clone();
        modeled["model"] = json!({"path":"hub:ticket.bbmodel"});
        modeled["components"]["use_cooldown"]["group"] = Value::Null;
        assert!(replacement_reason(&plain, &modeled).is_some());
        assert!(replacement_reason(&modeled, &plain).is_some());
        let mut edited = modeled.clone();
        edited["model"]["path"] = json!("hub:pass.bbmodel");
        edited["components"]["use_cooldown"]["seconds"] = json!(5);
        assert_eq!(replacement_reason(&modeled, &edited), None);
    }

    #[test]
    fn a_shared_cooldown_can_change_duration_and_model_but_must_keep_its_group() {
        let plain = json!({"material":"minecraft:paper"});
        let old = json!({"material":"minecraft:paper",
            "components":{"use_cooldown":{"seconds":3,"group":"hub:travel"}}});
        let mut next = old.clone();
        next["model"] = json!({"path":"hub:ticket.bbmodel"});
        next["components"]["use_cooldown"]["seconds"] = json!(4);
        assert_eq!(replacement_reason(&plain, &old), None);
        assert_eq!(replacement_reason(&old, &next), None);
        assert!(replacement_reason(&old, &plain).is_some());
        next["components"]["use_cooldown"]["group"] = json!("hub:other");
        assert!(replacement_reason(&old, &next).is_some());
        next["components"]["use_cooldown"]["group"] = Value::Null;
        assert!(replacement_reason(&old, &next).is_some());
        assert!(replacement_reason(&next, &old).is_some());
        assert!(replacement_reason(&plain, &json!({"material":"minecraft:book"})).is_some());
    }
}
