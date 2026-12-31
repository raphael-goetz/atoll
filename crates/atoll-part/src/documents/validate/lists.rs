//! A list joins a function, messages and words. Check all three together, so
//! that a player never meets a missing text or a click without an answer.

use std::collections::{BTreeMap, BTreeSet};

use super::{Files, Scope, issue};
use crate::{
    Function, Kind, Problems,
    list::{List, NOTE_CHARS, TITLE_CHARS, placeholders, plain},
    page::{CREDENTIALS, LABEL, credentials},
};

/// Every language of the part with its messages. A file that is no map of
/// messages has its own problem already.
pub(super) fn texts<'a>(
    ctx: &Scope<'a>,
    files: &Files,
) -> Vec<(&'a str, BTreeMap<String, String>)> {
    let provide = ctx.part.provide.iter();
    provide
        .filter(|(_, item)| matches!(item.kind, Kind::Texts {}))
        .filter_map(|(_, item)| {
            let data = files.get(&item.file)?;
            Some((item.file.as_str(), serde_json::from_slice(data).ok()?))
        })
        .collect()
}

fn outputs(function: &Function) -> Result<(), String> {
    for required in ["look", "name"] {
        if function.outputs.get(required).map(String::as_str) != Some("atoll.text") {
            return Err(format!("Return the text {required} for every row"));
        }
    }
    for (port, ty) in &function.outputs {
        let valid = match port.as_str() {
            "picture" => ty == "atoll.item",
            _ => matches!(ty.as_str(), "atoll.text" | "atoll.number"),
        };
        if !valid {
            return Err(format!(
                "Return only texts and numbers for a row, and an atoll.item as picture. {port} is {ty}"
            ));
        }
    }
    Ok(())
}

impl Scope<'_> {
    fn list_function(&self, list: &List) -> Result<&Function, String> {
        let own = || {
            let (component, function) = list.uses.rsplit_once('.')?;
            self.part
                .provide
                .iter()
                .find_map(|(_, item)| match &item.kind {
                    Kind::Service {
                        functions,
                        definitions,
                    } if item.id == component => Some((functions.get(function)?, definitions)),
                    _ => None,
                })
        };
        let Some((function, definitions)) = own() else {
            return Err(format!(
                "Declare the service function {} in this part",
                list.uses
            ));
        };
        if !definitions.contains(&list.entry) {
            return Err(format!(
                "Add {} to the definitions of the service that describes its rows",
                list.entry
            ));
        }
        outputs(function)?;
        Ok(function)
    }

    fn list_texts(
        &self,
        list: &List,
        function: Option<&Function>,
        texts: &[(&str, BTreeMap<String, String>)],
        report: &mut impl FnMut(&str, &str),
    ) {
        for (id, in_row) in list.messages() {
            let limit = if in_row {
                LABEL
            } else if id == list.title {
                TITLE_CHARS
            } else {
                NOTE_CHARS
            };
            let mut found = false;
            for (file, messages) in texts {
                let Some(text) = messages.get(id) else {
                    continue;
                };
                found = true;
                let length = text.chars().count();
                if text.trim().is_empty() || length > limit || !plain(text) {
                    report(
                        id,
                        &format!(
                            "Write {id} in {file} as plain text of 1 to {limit} characters without formatting codes"
                        ),
                    );
                    continue;
                }
                if credentials(text) {
                    report(id, &format!("{CREDENTIALS} ({id} in {file})"));
                }
                let names = placeholders(text);
                let known = |names: &BTreeSet<&str>| {
                    names.is_empty()
                        || in_row
                            && function.is_none_or(|f| {
                                names
                                    .iter()
                                    .all(|name| *name != "picture" && f.outputs.contains_key(*name))
                            })
                };
                if !names.as_ref().is_some_and(known) {
                    report(
                        id,
                        &format!(
                            "Use only names of texts and numbers of the row between braces in {id} of {file}"
                        ),
                    );
                }
            }
            if !found {
                report(
                    id,
                    &format!("Add the message {id} to the texts of this part"),
                );
            }
        }
    }
}

/// Check every list of the part and return their titles for the staff.
pub(super) fn check(
    ctx: &Scope<'_>,
    files: &Files,
    errors: &mut Problems,
) -> BTreeMap<String, String> {
    if ctx.local.lists.is_empty() {
        return BTreeMap::new();
    }
    let texts = texts(ctx, files);
    let title = |list: &List| {
        let english = |file: &&(&str, _)| file.0.rsplit('/').next() == Some("en.json");
        let mut files = texts.iter().filter(english).chain(&texts);
        files.find_map(|(_, messages)| messages.get(&list.title).cloned())
    };
    let titles = ctx.local.lists.iter();
    let titles = titles
        .filter_map(|(id, list)| Some((id.clone(), title(list)?)))
        .collect();
    for (_, item) in &ctx.part.provide {
        if errors.full() {
            break;
        }
        let (Some(list), Some(data)) = (ctx.local.lists.get(&item.id), files.get(&item.file))
        else {
            continue;
        };
        let mut report = issue(item, data, errors);
        if !ctx.content(&list.entry) {
            report(
                "entry",
                &format!(
                    "Declare {} as a type here or in a direct dependency",
                    list.entry
                ),
            );
        }
        let function = match ctx.list_function(list) {
            Ok(function) => Some(function),
            Err(message) => {
                report("uses", &message);
                None
            }
        };
        ctx.list_texts(list, function, &texts, &mut report);
        for look in &list.looks {
            if let Some(word) = &look.click
                && !ctx.word(word, Some(&list.entry))
            {
                report(
                    "click",
                    &format!(
                        "Declare the word {word} for {} here or in a direct dependency",
                        list.entry
                    ),
                );
            }
        }
    }
    titles
}
