//! Present one before/after pair at a time. A large import can touch thousands
//! of entries. Read only the two exact revisions the person selected.

use atoll_types::{ApiError, ErrorCode};
use atoll_ui::{Button, ButtonVariant};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{Cms, ReviewPin, text};
use crate::kraken::{Picture, kind_name, title};

pub(super) fn count(amount: usize) -> String {
    if amount == 1 {
        "1 change".into()
    } else {
        format!("{amount} changes")
    }
}

pub(super) fn label(row: &Value) -> String {
    let entry = if row["after"].is_null() {
        &row["before"]
    } else {
        &row["after"]
    };
    title(text(entry, "key"), &Value::Null)
}

pub(super) fn field(path: &str) -> String {
    let path = path
        .strip_prefix("/payload/")
        .unwrap_or(path)
        .trim_start_matches('/');
    if let Some(locale) = path.strip_prefix("text/translations/") {
        return format!("Text ({locale})");
    }
    match path {
        "key" => "Name in code".into(),
        "material" => "Base item".into(),
        "display_name" => "Name".into(),
        "lore" => "Description".into(),
        "" | "payload" => "Content".into(),
        _ => {
            let path = path
                .replace("~1", "/")
                .replace("~0", "~")
                .replace('_', " ")
                .replace('/', " / ");
            let mut letters = path.chars();
            match letters.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), letters.as_str()),
                None => "Content".into(),
            }
        }
    }
}

pub(super) fn description(row: &Value) -> String {
    if row["after"].is_null() {
        return "Removed".into();
    }
    if row["before"].is_null() {
        return format!("New {}", kind_name(text(&row["after"], "schema")));
    }
    let names = row["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .take(2)
        .map(field)
        .collect::<Vec<_>>();
    if names.is_empty() {
        "Updated".into()
    } else if row["more_fields"] == true || row["fields"].as_array().is_some_and(|f| f.len() > 2) {
        format!("{} and more", names.join(", "))
    } else {
        names.join(", ")
    }
}

// The delivery API reports what servers did on the *last* publication. Its
// replacement count cannot predict the next one. Explain known boundaries
// and warn about the consequences for writable worlds and required packs.
pub(super) fn player_effect(changes: &[Value]) -> String {
    if let [change] = changes
        && change["before"].is_null()
        && change["after"]["schema"] == "atoll.item"
    {
        return "Players can use the new item after their server updates and they load any required pack. Rounds in progress keep the current version.".into();
    }
    let replacement = changes.iter().any(|change| {
        ["before", "after"].iter().any(|side| {
            matches!(
                text(&change[*side], "schema"),
                "atoll.block" | "atoll.scene"
            )
        })
    });
    let base_item = changes.iter().any(|change| {
        change["after"]["schema"] == "atoll.item"
            && change["fields"]
                .as_array()
                .is_some_and(|fields| fields.iter().any(|field| field == "/payload/material"))
    });
    let timing = if replacement {
        "Servers using these blocks or scenes need a restart."
    } else if base_item {
        "The base item changed. Servers using it need a restart."
    } else if changes.iter().any(|change| {
        ["before", "after"]
            .iter()
            .any(|side| change[*side]["schema"] == "atoll.menu")
    }) {
        "Players who have one of these menus open will see it close."
    } else {
        "Compatible changes take effect while people play."
    };
    let rejoin = if replacement || base_item {
        " Players in a world that restarts will need to rejoin."
    } else {
        ""
    };
    format!(
        "{timing}{rejoin} Rounds in progress keep the current version. If the resource pack changes, players will be asked to load it."
    )
}

fn matches_revision(expected: &Value, entry: &Value) -> bool {
    [
        "id",
        "revision",
        "digest",
        "key",
        "schema",
        "schema_version",
    ]
    .iter()
    .all(|key| expected[*key] == entry[*key] && !entry[*key].is_null())
}

async fn load_pair(
    cms: Cms,
    draft: &str,
    row: &Value,
    guard: ReviewPin,
) -> Result<[Option<Value>; 2], ApiError> {
    let mut result = [None, None];
    for (index, side) in ["before", "after"].iter().enumerate() {
        let expected = &row[*side];
        if expected.is_null() {
            continue;
        }
        let entry = if index == 0 {
            cms.read(
                "entry.get",
                json!({"id":row["id"], "revision":expected["revision"]}),
            )
            .await?
        } else {
            cms.read("draft.entry", json!({"id":row["id"], "draft_id":draft}))
                .await?
        };
        if !matches_revision(expected, &entry) {
            let mut stale = guard.stale;
            stale.set(true);
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "This change was edited. Refresh to see the latest version.",
            ));
        }
        result[index] = Some(entry);
    }
    super::verify(cms, Some(guard)).await?;
    Ok(result)
}

fn simple(value: Option<&Value>) -> Option<String> {
    match value {
        None | Some(Value::Null) => Some("Not set".into()),
        Some(Value::String(s)) if s.is_empty() => Some("Empty".into()),
        Some(Value::String(s))
            if s.parse::<atoll_types::ContentId>().is_ok()
                || (s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())) =>
        {
            None
        }
        Some(Value::String(s)) if s.chars().count() > 140 => {
            Some(format!("{}…", s.chars().take(140).collect::<String>()))
        }
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        Some(Value::Bool(v)) => Some(if *v { "Yes".into() } else { "No".into() }),
        _ => None,
    }
}

// New entries have no changed field paths. Show their primary text without
// needing to open the full, interactive language comparison.
fn message(entry: &Value) -> Option<String> {
    let payload = &entry["payload"];
    let text = &payload["text"];
    let primary = payload["locales"]["network_default"].as_str();
    let value = primary
        .and_then(|locale| text["translations"].get(locale))
        .or_else(|| text.get("packaged"))
        .or_else(|| text.is_string().then_some(text))?;
    simple(Some(value))
}

fn side(label: &str, entry: &Value, row: &Value) -> Element {
    let single = row["before"].is_null() || row["after"].is_null();
    let fields = row["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str);
    let show_base = entry["schema"] == "atoll.item"
        && (single || fields.clone().any(|path| path == "/payload/material"));
    rsx! {
        div {
            span { class: "kr-subtle", "{label}" }
            Picture { schema: text(entry,"schema").to_owned(), payload: entry["payload"].clone() }
            strong { {title(text(entry, "key"), &entry["payload"])} }
            if single && let Some(message) = message(entry) {
                p { "{message}" }
            }
            if show_base && let Some(key) = entry["payload"]["material"].as_str() {
                p { span { class: "kr-subtle", "Base item · " } {crate::kraken::names::words(key)} }
            }
            for path in fields.filter(|path| !show_base || *path != "/payload/material") {
                if let Some(value) = simple(entry.pointer(path)) {
                    p { key: "{path}", span { class: "kr-subtle", {field(path)} " · " } "{value}" }
                }
            }
        }
    }
}

#[component]
pub(super) fn BeforeAfter(draft: String, row: Value) -> Element {
    let cms = use_context::<Cms>();
    let guard = use_context::<ReviewPin>();
    let summary = description(&row);
    let mut preview = use_signal(|| false);
    let source = draft.clone();
    let target = row.clone();
    let mut pair = use_resource(move || {
        let draft = source.clone();
        let target = target.clone();
        async move { load_pair(cms, &draft, &target, guard).await }
    });
    match pair.read().as_ref() {
        Some(Ok([before, after])) => rsx! {
            if before.is_some() && after.is_some() { p { class: "kr-subtle", "{summary}" } }
            div { class: "kr-comparison",
                if let Some(entry) = before {
                    {side(if after.is_some() { "Before" } else { "Removed" }, entry, &row)}
                }
                if let Some(entry) = after {
                    {side(if before.is_some() { "After" } else { &summary }, entry, &row)}
                }
            }
            if let Some(entry) = after {
                Button { id: "kr-preview", variant: ButtonVariant::Quiet,
                    label: if matches!(text(entry, "schema"), "atoll.message" | "atoll.motd"
                            | "atoll.tab_list" | "atoll.sidebar" | "atoll.server_list" | "atoll.item") {
                        "Preview in the game"
                    } else { "Saved fields" },
                    expanded: preview(), on_press: move |_| preview.toggle() }
                if preview() {
                    super::Preview { draft, id: text(&row, "id").to_owned(), entry: entry.clone() }
                }
            }
        },
        Some(Err(error)) => rsx! {
            p { role: "alert", class: "ui-field-error", "{error.message}" }
            Button { label: "Try comparison again", on_press: move |_| pair.restart() }
        },
        None => rsx! { p { class: "ui-loading", role: "status", "Comparing changes…" } },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explains_edits_and_rejects_a_different_revision_even_with_the_same_digest() {
        let entry = json!({"id":"a", "revision":4, "key":"hub:arrival", "schema":"atoll.message",
            "schema_version":1, "digest":"hello", "payload":{"text":{"translations":{"de":"Guten Tag"}}}});
        let mut next = entry.clone();
        next["revision"] = json!(5);
        assert!(matches_revision(&entry, &entry));
        assert!(!matches_revision(&entry, &next));
        let row = json!({"before":entry,"after":next,"fields":["/payload/text/translations/de"]});
        assert_eq!(description(&row), "Text (de)");
        assert_eq!(
            simple(entry.pointer("/payload/text/translations/de")).as_deref(),
            Some("Guten Tag")
        );
        assert_eq!(simple(None).as_deref(), Some("Not set"));
        assert_eq!(simple(Some(&json!(false))).as_deref(), Some("No"));
        assert!(simple(Some(&json!("a".repeat(64)))).is_none());
    }

    #[test]
    fn new_messages_show_the_network_language_then_the_packaged_text() {
        let mut entry = json!({"payload":{"locales":{"network_default":"de"},
            "text":{"translations":{"de":"Guten Tag"},"packaged":"Hello"}}});
        assert_eq!(message(&entry).as_deref(), Some("Guten Tag"));
        entry["payload"]["locales"]["network_default"] = json!("fr");
        assert_eq!(message(&entry).as_deref(), Some("Hello"));
        assert_eq!(message(&Value::Null), None);
    }

    #[test]
    fn a_new_item_explains_when_it_can_be_used_without_guessing_a_restart() {
        let copy = json!({"before":null, "after":{"schema":"atoll.item"}});
        let effect = player_effect(&[copy]);
        assert!(effect.contains("new item") && effect.contains("required pack"));
        assert!(effect.contains("Rounds in progress"));
        assert!(!effect.contains("restart"));
    }

    #[test]
    fn a_removed_block_also_needs_replacement_and_no_count_is_invented() {
        let removed = json!({"before":{"schema":"atoll.block","key":"reef:wall"},"after":null});
        assert_eq!(description(&removed), "Removed");
        assert!(player_effect(&[removed]).contains("need a restart"));
        let message = json!({"before":null, "after":{"schema":"atoll.message"}});
        assert!(player_effect(&[message]).contains("Compatible changes"));
        let sword = json!({"before":{"schema":"atoll.item"}, "after":{"schema":"atoll.item"},
            "fields":["/payload/material"]});
        assert_eq!(description(&sword), "Base item");
        assert!(player_effect(&[sword]).contains("Servers using it need a restart"));
    }
}
