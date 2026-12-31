//! Shared decoding for the game editor and released games.

/// New games use literal schema IDs, including IDs defined by the network.
pub const GAME_VERSION: u32 = 2;

/// Interpret the short resource names of a v1 game without changing any
/// bytes in its signed-off revision. Only a new edit stores the expanded IDs.
pub fn game_payload(
    version: u32,
    payload: &serde_json::Value,
) -> std::borrow::Cow<'_, serde_json::Value> {
    use serde_json::Value;

    if version != 1 {
        return std::borrow::Cow::Borrowed(payload);
    }
    fn qualify(value: Option<&mut Value>) {
        let Some(Value::String(name)) = value else {
            return;
        };
        // Frozen v1 spellings. A v2 part can own a literal ID such as "kit".
        let schema = match name.as_str() {
            "kit" => "atoll.kit",
            "reward" => "atoll.reward",
            "message" => "atoll.message",
            "item" => "atoll.item",
            "block" => "atoll.block",
            "menu" => "atoll.menu",
            "npc" => "atoll.npc",
            "font" => "atoll.font",
            "hud" => "atoll.hud",
            "sidebar" => "atoll.sidebar",
            "tab_list" => "atoll.tab_list",
            "sound" => "atoll.sound",
            "mob" => "atoll.mob",
            "scene" => "atoll.scene",
            _ => return,
        };
        *name = schema.into();
    }
    let mut game = payload.clone();
    if let Some(Value::Object(settings)) = game.get_mut("settings_schema") {
        for setting in settings.values_mut() {
            if setting["kind"] == "reference" {
                qualify(setting.get_mut("target"));
            }
        }
    }
    if let Some(Value::Array(dependencies)) = game.get_mut("dependencies") {
        for dependency in dependencies {
            qualify(dependency.get_mut("kind"));
        }
    }
    std::borrow::Cow::Owned(game)
}
