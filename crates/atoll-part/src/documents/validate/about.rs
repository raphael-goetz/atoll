//! A function that runs after a click gets its player and its entry from that
//! click. Whoever starts an operation names them as inputs instead, so its
//! description has to say which inputs those are.

use std::collections::BTreeSet;

use super::{Scope, records::state_key};
use crate::{Function, KeyKind, Operation, page::PLAYER};

impl Scope<'_> {
    pub(super) fn about(
        &self,
        operation: &Operation,
        function: &Function,
        report: &mut impl FnMut(&str, &str),
    ) {
        let about = operation.about.clone().unwrap_or_default();
        let (player, entry) = (about.player.as_ref(), about.entry.as_ref());
        let input = |name: &String| function.inputs.get(name).map(String::as_str);
        let mut problems = BTreeSet::new();
        if operation.about.is_some() && player.is_none() && entry.is_none() {
            problems.insert(
                "Name the input that selects a player or an entry in about, or leave about out"
                    .to_owned(),
            );
        }
        if player.is_some_and(|name| input(name) != Some(PLAYER)) {
            problems.insert(format!(
                "Name an input of the type {PLAYER} for the player in about"
            ));
        }
        if entry.is_some_and(|name| !input(name).is_some_and(|ty| self.content(ty))) {
            problems.insert("Name an input with a content type for the entry in about".to_owned());
        }

        let mut needs = |missing: bool, reason: String, what: &str| {
            if missing {
                problems.insert(format!(
                    "{reason}. Name the input that selects {what} in about"
                ));
            }
        };
        let named = player.filter(|&name| input(name) == Some(PLAYER));
        let mut others = BTreeSet::new();
        for read in function.reads.values() {
            // A page shows the records of many. Only a deadline ties it to
            // one version of the entry.
            if read.limit.is_some() && read.cutoff.is_none() {
                continue;
            }
            let state = &read.state;
            let columns = self.owners().find_map(|(part, _)| state_key(part, state));
            let columns = columns.unwrap_or_default();
            let bound = |kind| {
                let columns = columns.iter().filter(move |column| column.kind == kind);
                columns.filter_map(|column| read.key.get(&column.name))
            };
            // One of several entries is enough. Its version holds the others.
            needs(
                bound(KeyKind::Entry).next().is_some()
                    && !bound(KeyKind::Entry).any(|source| Some(source) == entry),
                format!("A record of {state} keeps the version of its entry"),
                "the entry",
            );
            needs(
                player.is_none() && bound(KeyKind::Player).any(|source| source != "caller"),
                format!("A record of {state} belongs to a player"),
                "the player",
            );
            let other = |name| input(name) == Some(PLAYER) && Some(name) != named;
            if named.is_some() && read.limit.is_none() && bound(KeyKind::Player).any(other) {
                others.insert(state);
            }
        }
        let keys = function.reads.values().map(|read| &read.key);
        let mut sources = keys
            .chain(function.facts.values().map(|usage| &usage.key))
            .chain([&function.accounts])
            .flat_map(|key| key.values());
        needs(
            player.is_none() && sources.any(|source| source == "subject"),
            "The subject of an operation is its player".to_owned(),
            "the player",
        );
        needs(
            player.is_none() && function.effects.contains("atoll.notify"),
            "A message goes to one player".to_owned(),
            "the player",
        );
        needs(
            (player.is_none() || entry.is_none()) && function.effects.contains("atoll.pay"),
            "A reward belongs to a player and an entry".to_owned(),
            "each of them",
        );
        needs(
            entry.is_none() && !function.accounts.is_empty(),
            "The currency of an account comes from an entry".to_owned(),
            "the entry",
        );
        // The function can change every record that it does not read in pages.
        // The review, the audit log and the message name one player only.
        for state in others {
            problems.insert(format!(
                "Read the record of {state} for the caller or for the player in about"
            ));
        }
        for (alias, source) in &function.accounts {
            if input(source) == Some(PLAYER) && Some(source) != player {
                problems.insert(format!(
                    "Open the account {alias} for the caller or for the player in about"
                ));
            }
        }
        let line = if operation.about.is_some() {
            "about"
        } else {
            "uses"
        };
        for problem in problems {
            report(line, &problem);
        }
    }
}
