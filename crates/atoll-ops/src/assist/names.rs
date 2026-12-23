//! Replace the names a case knows by stable placeholders.
//!
//! Reasons and chat lines are free text, and people write names into them.
//! Before an excerpt leaves for a model, every current and earlier name of
//! the reported player, of the reporters, of the authors of preserved chat
//! and of the staff who handled the case becomes a placeholder such as
//! `Player A`, in any letter case. The reported player is always `Player A`.
//! Nothing is mapped back: an answer keeps the placeholders.
//!
//! Erasure removes a person's names, but an unresolved case keeps its text.
//! A case with a person nobody knows any more is therefore never sent. Nor is
//! one with a player who came back after an erasure under a reference that a
//! restriction had held, because their earlier names are gone.

use std::sync::Arc;

use atoll_moderation::cases::{Case, EventKind, Reporter};
use atoll_types::{ApiError, NetworkId, players::PlayerRef};

use crate::{Context, moderation_staff::StaffAccounts, social::PlayerReferences};

/// Everyone a case knows, in a fixed order, with their names.
pub(super) struct Names {
    people: Vec<(Reporter, String)>,
    /// Characters of a name and its placeholder, longest name first.
    names: Vec<(Vec<char>, String)>,
}

/// `A` to `Z`, then `AA`, `AB` and so on.
fn letters(mut index: usize) -> String {
    let mut out = Vec::new();
    loop {
        out.push(char::from(b'A' + (index % 26) as u8));
        if index < 26 {
            break;
        }
        index = index / 26 - 1;
    }
    out.iter().rev().collect()
}

impl Names {
    /// Look up the names of everyone in the case. `None` when one of them is
    /// unknown, an error when the host has no directory of names: text is
    /// never sent with names that were not looked for.
    pub(super) fn of(
        ctx: &Context,
        network: NetworkId,
        case: &Case,
    ) -> Result<Option<Self>, ApiError> {
        let players = ctx.service::<Arc<dyn PlayerReferences>>()?;
        Self::collect(case, |person| match person {
            Reporter::Player(player) => players.names(network, player),
            Reporter::Staff(account) => ctx.service::<Arc<dyn StaffAccounts>>()?.names(account),
        })
    }

    fn collect(
        case: &Case,
        lookup: impl Fn(Reporter) -> Result<Option<Vec<String>>, ApiError>,
    ) -> Result<Option<Self>, ApiError> {
        let reporters = case.timeline.iter().filter_map(|event| match event.kind {
            EventKind::Reported { reporter, .. } => Some(reporter),
            _ => None,
        });
        let authors = case
            .evidence
            .iter()
            .map(|snapshot| Reporter::Player(snapshot.evidence.dispatch.record.sender));
        let handlers = case
            .timeline
            .iter()
            .flat_map(|event| match event.kind {
                EventKind::Claimed { by }
                | EventKind::Commented { by, .. }
                | EventKind::Resolved { by, .. }
                | EventKind::AppealDecided { by, .. } => [Some(by), None, None],
                EventKind::Reassigned { by, from, to } => [Some(by), from, to],
                _ => [None; 3],
            })
            .flatten()
            .chain(case.assignee)
            .map(Reporter::Staff);
        let (mut people, mut names) = (Vec::new(), Vec::new());
        let (mut players, mut staff) = (0, 0);
        for person in std::iter::once(Reporter::Player(case.subject))
            .chain(reporters)
            .chain(authors)
            .chain(handlers)
        {
            if people.iter().any(|(known, _)| *known == person) {
                continue;
            }
            let (kind, count) = match person {
                Reporter::Player(_) => ("Player", &mut players),
                Reporter::Staff(_) => ("Staff", &mut staff),
            };
            let label = format!("{kind} {}", letters(*count));
            *count += 1;
            let Some(known) = lookup(person)? else {
                return Ok(None);
            };
            for name in known {
                let name: Vec<char> = name.trim().chars().collect();
                if !name.is_empty() {
                    names.push((name, label.clone()));
                }
            }
            people.push((person, label));
        }
        names.sort_by_key(|(name, _)| std::cmp::Reverse(name.len()));
        Ok(Some(Self { people, names }))
    }

    /// Who said it: the placeholder and the role in the case.
    pub(super) fn speaker(&self, person: Reporter, subject: PlayerRef) -> String {
        let label = self
            .people
            .iter()
            .find(|(known, _)| *known == person)
            .map_or("Player", |(_, label)| label.as_str());
        if person == Reporter::Player(subject) {
            format!("{label} (reported)")
        } else {
            label.to_owned()
        }
    }

    /// Replace every known name that stands as a word of its own, also with
    /// an attached `s`, behind a color code or between underscores.
    pub(super) fn mask(&self, text: &str) -> String {
        let chars: Vec<char> = text.chars().collect();
        let mut out = String::with_capacity(text.len());
        let mut at = 0;
        while let Some(&c) = chars.get(at) {
            let found = self.names.iter().find(|(name, _)| fits(&chars, at, name));
            if let Some((name, label)) = found {
                out.push_str(label);
                at += name.len();
            } else {
                out.push(c);
                at += 1;
            }
        }
        out
    }
}

/// Only letters and digits join a name to more text. An underscore does not:
/// players decorate names with it.
fn word(c: char) -> bool {
    c.is_ascii_alphanumeric()
}

/// Does the text end in a color code, such as `&c`, `§c` or `&#ff0000`?
fn color(before: &[char]) -> bool {
    match before {
        [.., '§' | '&', _] => true,
        [.., '#', a, b, c, d, e, f] => [a, b, c, d, e, f].iter().all(|c| c.is_ascii_hexdigit()),
        _ => false,
    }
}

fn fits(text: &[char], at: usize, name: &[char]) -> bool {
    let end = at + name.len();
    let Some(part) = text.get(at..end) else {
        return false;
    };
    let same = |(a, b): (&char, &char)| a == b || a.to_lowercase().eq(b.to_lowercase());
    if !part.iter().zip(name).all(same) {
        return false;
    }
    let free = |index: usize| text.get(index).is_none_or(|c| !word(*c));
    let starts = at == 0 || free(at - 1) || color(&text[..at]) || !word(name[0]);
    let genitive = matches!(text.get(end), Some('s' | 'S')) && free(end + 1);
    starts && (free(end) || genitive || !word(name[name.len() - 1]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(known: &[(&str, &str)]) -> Names {
        let mut names: Vec<_> = known
            .iter()
            .map(|(name, label)| (name.chars().collect::<Vec<_>>(), (*label).to_owned()))
            .collect();
        names.sort_by_key(|(name, _)| std::cmp::Reverse(name.len()));
        Names {
            people: vec![],
            names,
        }
    }

    #[test]
    fn names_are_replaced_as_whole_words_in_any_letter_case() {
        let names = names(&[
            ("Steve", "Player A"),
            ("Steve_2", "Player B"),
            (".Öko Max", "Player C"),
        ]);
        for (text, masked) in [
            ("STEVE cheats", "Player A cheats"),
            ("steve_2 and sTeVe!", "Player B and Player A!"),
            (
                "Steve's base, Steves Haus",
                "Player A's base, Player As Haus",
            ),
            ("§cSteve &lsteve @steve", "§cPlayer A &lPlayer A @Player A"),
            ("ask .öko max now", "ask Player C now"),
            (
                "_Steve_ __STEVE__ _&cSteve_ Steve_x",
                "_Player A_ __Player A__ _&cPlayer A_ Player A_x",
            ),
            (
                "&#ff0000Steve §#00FF7fSteve #abcdefsteve",
                "&#ff0000Player A §#00FF7fPlayer A #abcdefPlayer A",
            ),
            (
                "§x§f§f§0§0§0§0Steve <red>Steve</red>",
                "§x§f§f§0§0§0§0Player A <red>Player A</red>",
            ),
            // Joined to letters or digits it is another word.
            (
                "Steven xSteve Steve123 #ff00Steve stay",
                "Steven xSteve Steve123 #ff00Steve stay",
            ),
            ("", ""),
        ] {
            assert_eq!(names.mask(text), masked, "{text}");
        }
    }

    #[test]
    fn placeholders_never_run_out() {
        let shown: Vec<_> = [0, 25, 26, 27, 701, 702].map(letters).into();
        assert_eq!(shown, ["A", "Z", "AA", "AB", "ZZ", "AAA"]);
    }
}
