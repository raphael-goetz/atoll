//! A type whose entries start over names the field that says how often. The
//! host has to know that field and the fact that keeps an entry longer.

use serde_json::Value;

use super::{Files, Scope, issue, lists::texts, records::fact_signature};
use crate::{
    Definition, Kind, Pace, Problems,
    list::{NOTE_CHARS, placeholders, plain},
    page::{PLAYER, credentials},
    recipe::Ports,
};

fn paces(definition: &Definition, path: &str) -> bool {
    let field = definition.field(path);
    let Some(field) = field.filter(|field| field["type"] == "string") else {
        return false;
    };
    let choices = field["enum"].as_array().map(Vec::as_slice);
    let known = |value: &Value| serde_json::from_value::<Pace>(value.clone()).is_ok();
    !path.split('/').any(|part| part == "*")
        && !definition.references.contains_key(path)
        && choices.is_some_and(|choices| !choices.is_empty() && choices.iter().all(known))
}

/// Everybody reads this message, so there is nobody whose numbers it could
/// show.
fn reads(ctx: &Scope<'_>, files: &Files, id: &str) -> bool {
    let texts = texts(ctx, files);
    let mut known = texts.iter().filter_map(|(_, messages)| messages.get(id));
    let fits = |text: &String| {
        !text.trim().is_empty()
            && text.chars().count() <= NOTE_CHARS
            && plain(text)
            && !credentials(text)
            && placeholders(text).is_some_and(|names| names.is_empty())
    };
    known.next().is_some_and(fits) && known.all(fits)
}

pub(super) fn check(ctx: &Scope<'_>, files: &Files, errors: &mut Problems) {
    for (_, item) in &ctx.part.provide {
        let definition = ctx.local.definitions.get(&item.id);
        let (Some(definition), Some(data)) = (definition, files.get(&item.file)) else {
            continue;
        };
        let Some(rhythm) = &definition.rhythm else {
            continue;
        };
        let mut report = issue(item, data, errors);
        if !matches!(item.kind, Kind::Type {}) {
            report(
                "rhythm",
                "Remove the rhythm here. Only the entries of a type can start over",
            );
            continue;
        }
        if !paces(definition, &rhythm.field) {
            report(
                "rhythm",
                "Name a text field of this type whose enum offers only once, day and week",
            );
        }
        if let Some(id) = &rhythm.message {
            if !reads(ctx, files, id) {
                report(
                    "message",
                    &format!(
                        "Write {id} in the texts of this part, as plain text of 1 to {NOTE_CHARS} characters without braces"
                    ),
                );
            }
            if !ctx.part.rights.contains("messages.send") {
                report(
                    "message",
                    "Request messages.send in part.toml to tell players about a new day",
                );
            }
        }
        let Some(name) = &rhythm.keep_while else {
            continue;
        };
        let signature = ctx.local.facts.get(name);
        let signature = signature.and_then(|fact| fact_signature(fact, ctx.part, ctx.local));
        let fits = signature.is_some_and(|signature| {
            let mut key: Vec<_> = signature.inputs.values().map(String::as_str).collect();
            let mut wanted = [item.id.as_str(), PLAYER];
            key.sort_unstable();
            wanted.sort_unstable();
            key == wanted
                && signature.outputs == Ports::from([("value".into(), "atoll.boolean".into())])
        });
        if !fits {
            report(
                "keep_while",
                "Name a fact of this part that says yes or no about one player and one entry of this type",
            );
        }
    }
}
