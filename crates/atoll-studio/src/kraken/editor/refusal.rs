//! Turn technical errors into words for the page. Kraken already supplies
//! one safe, human-readable sentence for each unresolved reference.

use atoll_types::{ApiError, ErrorCode};
use serde_json::Value;

use super::{fields, references::matches};

/// What the host says, and what a person reads. The first match counts.
const WORDS: &[(&str, &str)] = &[
    ("nonblank", "This text is empty. Write something."),
    ("cannot be blank", "This is empty. Write something."),
    (
        "add this required translation",
        "One language is missing here. Write this text in it.",
    ),
    (
        "fallback",
        "These languages lead back to each other. Take one of them out.",
    ),
    ("required locale", "This language is in the list twice."),
    (
        "use a locale",
        "This is not a language code. Use one such as en, de or pt-BR.",
    ),
    ("64 locales", "Use up to 64 languages."),
    ("64 translations", "Use up to 64 languages."),
    (
        "use a typed action",
        "Text cannot be clicked here. Choose what a click does instead.",
    ),
    ("utf-16 units", "This text is too long. Shorten it."),
    (
        "line measures",
        "This line is too wide for the game. Shorten it.",
    ),
    (
        "reduce component formatting",
        "This text has too many colours and styles. Use fewer.",
    ),
    (
        "too much text",
        "This is too much text for one place. Shorten it.",
    ),
    (
        "encoded text",
        "This is too much text for one place. Shorten it.",
    ),
    ("lines", "This text has too many lines."),
    (
        "placeholder",
        "The game cannot fill in one of the parts in < >. Take it out, or use Insert.",
    ),
    (
        "registered viewer binding",
        "The game cannot fill in one of the parts in < >. Take it out, or use Insert.",
    ),
    (
        "closing tag",
        "A colour or style is not closed. Take it out and set it again.",
    ),
    (
        "unterminated tag",
        "A colour or style is not closed. Take it out and set it again.",
    ),
    (
        "unknown tag",
        "One of the parts in < > is not known. Take it out.",
    ),
    ("angle brackets", "Write \\< and \\> to show < and >."),
    ("escape only", "Write \\\\ to show a backslash."),
    (
        "nested tags",
        "This text has too many colours and styles. Use fewer.",
    ),
    ("markup exceeds", "This text is too long. Shorten it."),
    (
        "control characters",
        "This text has signs that the game cannot show. Take them out.",
    ),
    (
        "live revision",
        "Something this uses is gone or not published. Choose it again.",
    ),
    (
        "select a live",
        "Something this uses is gone. Choose it again.",
    ),
    (
        "supported item",
        "This item is gone or too old. Choose another one.",
    ),
    (
        "logical route",
        "The place this leads to is gone. Choose it again.",
    ),
    ("route or event", "Choose where this leads."),
    (
        "registered destination",
        "This cannot be chosen on this network.",
    ),
    (
        "registered group",
        "This server is gone. Choose another one.",
    ),
    (
        "approved operation",
        "This task is not open to players. An Owner can approve it.",
    ),
    (
        "authority",
        "You are not allowed to use this, so you cannot give it to players.",
    ),
    (
        "literal",
        "This task needs simple values: a word, a number, or yes and no.",
    ),
    (
        "unused slot",
        "Two things are in the same place, or one is outside. Move it.",
    ),
    ("1 to 54 slots", "Put at least one item in."),
    ("1 to 16 pages", "Use between 1 and 16 pages."),
    ("1 to 41 stacks", "Put at least one item in."),
    (
        "free inventory",
        "Two items are in the same place. Move one of them.",
    ),
    (
        "equip exactly one",
        "Only one of these can be worn at a time.",
    ),
    (
        "equipment slot declared",
        "This item is worn somewhere else. Move it to its own place.",
    ),
    (
        "stacks to at most",
        "This many do not fit in one slot. Choose fewer.",
    ),
    ("stack of 1 to 99", "Choose between 1 and 99."),
    ("1 to 3600 seconds", "Choose between 1 second and 1 hour."),
    ("select each item once", "This item is in the list twice."),
    ("16 places", "Use up to 16 places."),
    (
        "128 figures",
        "This place already has 128 NPCs and holograms.",
    ),
    (
        "npcs and holograms",
        "There are too many NPCs and holograms. Take some away first.",
    ),
    ("30 million", "This point is outside the world."),
    (
        "-180 to 180",
        "Choose a direction between -180 and 180 degrees.",
    ),
    ("4 to 128 blocks", "Choose between 4 and 128 blocks."),
    ("map id or a map name", "Choose the map again."),
    (
        "child without a parent",
        "Two answers lead to the same step. Let one of them lead somewhere else.",
    ),
    ("next node or one action", "Choose what this answer does."),
    (
        "at most 16 nodes",
        "This talk is too long. Let it end after 16 steps.",
    ),
    ("8 replies", "Use up to 8 answers in one step."),
    ("opening conversation", "No answer leads to this step."),
    (
        "dialogue node",
        "An answer leads to a step that is gone. Choose it again.",
    ),
    ("png", "Choose a PNG picture."),
    ("asset", "A file this uses is missing. Choose it again."),
    ("permission", "Use a permission such as shop:open."),
    ("unique", "This is there twice. Take one away."),
    ("duplicate", "This is there twice. Take one away."),
    ("distinct", "This is there twice. Take one away."),
];

fn known(message: &str) -> Option<&'static str> {
    let message = message.to_lowercase();
    WORDS
        .iter()
        .find(|(part, _)| message.contains(part))
        .map(|(_, words)| *words)
}

/// The same for a problem that Studio finds before a save.
pub(super) fn words(message: &str) -> String {
    known(message)
        .unwrap_or("The game cannot use this. Change it.")
        .into()
}

/// The sentence for one place, from what the host said about it.
fn at(schema: &str, path: &str, message: &str, payload: &Value) -> String {
    if schema == "atoll.item" {
        match path {
            "/model" | "/model/path" | "/model/hash" => return "Choose a model or add one.".into(),
            "/material" => return "Choose a base item.".into(),
            _ => {}
        }
    }
    if matches("/pages/*/slots", path) || matches("/entries", path) {
        return "Put at least one item in.".into();
    }
    if let Some(words) = known(message) {
        return words.into();
    }
    if payload
        .pointer(path)
        .is_none_or(|value| value.is_null() || value == "")
    {
        return "This is missing.".into();
    }
    "The game cannot use this. Change it.".into()
}

fn field(path: &str) -> &str {
    path.strip_prefix("/payload").unwrap_or(path)
}

/// Every place the host named, with a sentence a person can act on.
pub(super) fn places(error: &ApiError, schema: &str, payload: &Value) -> Vec<(String, String)> {
    error
        .field_paths()
        .into_iter()
        .map(|path| {
            let path = field(path);
            (path.to_owned(), at(schema, path, &error.message, payload))
        })
        .collect()
}

/// The sentence at the head of the page.
pub(super) fn sentence(error: &ApiError, schema: &str, payload: &Value) -> String {
    match error.code {
        ErrorCode::InvalidInput if error.details["keyword"] == "reference" => error.message.clone(),
        ErrorCode::Forbidden => {
            "You are not allowed to save this. Ask an Owner for the right to edit content.".into()
        }
        ErrorCode::Unauthorized => "You are signed out. Sign in again to save.".into(),
        ErrorCode::Unavailable => {
            "Atoll does not answer. Your changes are kept. Try again in a moment.".into()
        }
        ErrorCode::NotFound => {
            "Something this uses is gone. Load the page again, then save.".into()
        }
        ErrorCode::Conflict if error.message.to_lowercase().contains("key") => {
            "Something else already has this name in the files. Choose another key.".into()
        }
        ErrorCode::Conflict => {
            "Somebody changed this at the same time. Your changes are kept. Save again.".into()
        }
        _ => match places(error, schema, payload).as_slice() {
            [] => known(&error.message)
                .unwrap_or("This could not be saved. Your changes are kept. Try again.")
                .into(),
            issues => issues
                .iter()
                .map(|(path, words)| {
                    let label = fields::place(schema, path, payload);
                    if label.is_empty() {
                        words.clone()
                    } else {
                        format!("{label}: {words}")
                    }
                })
                .collect::<Vec<_>>()
                .join(" "),
        },
    }
}

#[cfg(test)]
mod tests {
    use atoll_types::ApiError;
    use serde_json::json;

    use super::*;

    fn refused(message: &str, path: &str) -> ApiError {
        let mut error = ApiError::new(ErrorCode::InvalidInput, message);
        error.details = json!({"field_paths":[path]});
        error
    }

    #[test]
    fn a_rejected_save_reports_every_affected_row_in_words() {
        let mut error = ApiError::new(ErrorCode::InvalidInput, "Select a live target.");
        error.details = json!({"field_paths":["/payload/steps/2/map","/payload/steps/4/place"]});
        let explanation = sentence(&error, "game.path", &json!({}));
        assert!(explanation.contains("Step 3, map") && explanation.contains("Step 5, place"));
        assert!(!explanation.contains('/'));
        error.details["keyword"] = json!("reference");
        error.message = "Step 3, the map needs a live entry of type atoll.map. Step 5, the place needs a live entry of type game.place.".into();
        assert_eq!(sentence(&error, "game.path", &json!({})), error.message);
    }

    #[test]
    fn save_errors_name_the_missing_choice() {
        let error = refused(
            "Correct the field to satisfy the schema.",
            "/payload/model/hash",
        );
        let words = sentence(&error, "atoll.item", &json!({}));
        assert!(words.ends_with("Choose a model or add one."), "{words}");
    }

    /// Sentences that the host has today, with places where it says them.
    #[test]
    fn no_sentence_of_the_host_reaches_the_page() {
        let payload = json!({"name":{"packaged":"","translations":{"en":" "}},
            "dialogue":[{"id":"hello","text":{"packaged":"Hi"},"choices":[{"label":{"packaged":"Bye"}}]}],
            "placements":[{"yaw":999}],"pages":[{"slots":[]}],"line_width":3});
        for (message, path) in [
            ("supply nonblank text", "/payload/name/packaged"),
            (
                "add this required translation",
                "/payload/name/translations/de",
            ),
            (
                "use a typed action for interactions",
                "/payload/name/packaged",
            ),
            (
                "supply either a next node or one action",
                "/payload/dialogue/0/choices/0/action",
            ),
            (
                "link this node from the opening conversation",
                "/payload/dialogue/0/id",
            ),
            (
                "use an angle from -180 to 180 degrees",
                "/payload/placements/0/yaw",
            ),
            ("provide 1 to 54 slots", "/payload/pages/0/slots"),
            (
                "select a registered viewer binding",
                "/payload/name/packaged",
            ),
            (
                "match the declared field type and format",
                "/payload/line_width",
            ),
            ("something nobody wrote words for", "/payload/line_width"),
            (
                "Correct the field to satisfy the schema.",
                "/payload/pages/0/slots/0/item",
            ),
        ] {
            let error = refused(message, path);
            let words = sentence(&error, "atoll.npc", &payload);
            assert!(!words.contains(message), "{words}");
            for bad in [
                "/",
                " 0",
                "nonblank",
                "valid value",
                "schema",
                "type",
                "entry",
                "node",
            ] {
                assert!(!words.contains(bad), "{bad} in {words}");
            }
        }
        for code in [
            ErrorCode::Forbidden,
            ErrorCode::Unavailable,
            ErrorCode::Conflict,
            ErrorCode::Internal,
            ErrorCode::NotFound,
        ] {
            let error = ApiError::new(code, "kraken refused frobnicate");
            assert!(!sentence(&error, "atoll.npc", &payload).contains("frobnicate"));
        }
    }
}
