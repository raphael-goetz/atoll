//! Replace the names a case knows by stable placeholders.
//!
//! Reasons and chat lines are free text, and people write names into them.
//! Before an excerpt leaves for a model, every current and earlier name of
//! the reported player, of the reporters and of the authors of preserved
//! chat becomes a placeholder such as `Player A`, in any letter case. The
//! reported player is always `Player A`. Nothing is mapped back: an answer
//! keeps the placeholders.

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
    /// Look up the names of everyone in the case. Fails when the host has no
    /// directory of names: text is never sent with names that were not
    /// looked for.
    pub(super) fn of(ctx: &Context, network: NetworkId, case: &Case) -> Result<Self, ApiError> {
        let players = ctx.service::<Arc<dyn PlayerReferences>>()?;
        Self::collect(case, |person| match person {
            Reporter::Player(player) => players.names(network, player),
            Reporter::Staff(account) => ctx.service::<Arc<dyn StaffAccounts>>()?.names(account),
        })
    }

    fn collect(
        case: &Case,
        lookup: impl Fn(Reporter) -> Result<Vec<String>, ApiError>,
    ) -> Result<Self, ApiError> {
        let reporters = case.timeline.iter().filter_map(|event| match event.kind {
            EventKind::Reported { reporter, .. } => Some(reporter),
            _ => None,
        });
        let authors = case
            .evidence
            .iter()
            .map(|snapshot| Reporter::Player(snapshot.evidence.dispatch.record.sender));
        let (mut people, mut names) = (Vec::new(), Vec::new());
        let (mut players, mut staff) = (0, 0);
        for person in std::iter::once(Reporter::Player(case.subject))
            .chain(reporters)
            .chain(authors)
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
            for name in lookup(person)? {
                let name: Vec<char> = name.trim().chars().collect();
                if !name.is_empty() {
                    names.push((name, label.clone()));
                }
            }
            people.push((person, label));
        }
        names.sort_by_key(|(name, _)| std::cmp::Reverse(name.len()));
        Ok(Self { people, names })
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
    /// an attached `s` or behind a color code.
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

fn word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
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
    let color = at >= 2 && matches!(text[at - 2], '§' | '&');
    let starts = at == 0 || free(at - 1) || color || !word(name[0]);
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
            ("Steven and xSteve stay", "Steven and xSteve stay"),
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
