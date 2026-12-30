//! Build the word list once on first focus. Check each distinct spelling at
//! most once per query term, then prepare excerpts for only the top hits.

use std::ops::Range;

const LIMIT: usize = 12;
const EXCERPT: usize = 150;

pub(super) struct Section {
    pub url: String,
    pub title: String,
    pub heading: String,
    pub text: String,
}

impl Section {
    fn page(&self) -> &str {
        self.url.split('#').next().unwrap_or_default()
    }

    fn local(&self) -> bool {
        self.page().strip_suffix(".html").is_some_and(|stem| {
            !stem.is_empty() && stem.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
    }
}

struct Word {
    spelling: Vec<char>,
    // Section number and best field (0 = title, 1 = heading, 2 = body).
    locations: Vec<(usize, u8)>,
}

pub(super) struct Index {
    sections: Vec<Section>,
    words: Vec<Word>,
}

pub(super) struct Hit<'a> {
    pub section: &'a Section,
    pub first_on_page: bool,
    pub excerpt: &'a str,
    pub before: bool,
    pub after: bool,
}

fn words(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut start = 0;
    text.char_indices()
        .chain(std::iter::once((text.len(), ' ')))
        .filter_map(move |(end, c)| {
            if c.is_alphanumeric() {
                return None;
            }
            let word = (start < end).then(|| (start, &text[start..end]));
            start = end + c.len_utf8();
            word
        })
}

// Decode each spelling once so a typo is always one letter, not one byte.
fn lowercase(word: &str) -> Vec<char> {
    if word.is_ascii() {
        return word
            .bytes()
            .map(|b| char::from(b.to_ascii_lowercase()))
            .collect();
    }
    // The browser already has Unicode case tables. Don't ship a second set.
    #[cfg(target_arch = "wasm32")]
    let lower: String = js_sys::JsString::from(word).to_lower_case().into();
    #[cfg(not(target_arch = "wasm32"))]
    let lower = word.to_lowercase();
    lower.chars().collect()
}

pub(super) struct Query(Vec<Vec<char>>);

impl Query {
    pub(super) fn new(input: &str) -> Self {
        // Reject an oversized paste as a whole. Dropping terms would give
        // misleading results and unbounded fuzzy comparisons can stall input.
        if input.len() > 512 {
            return Self(Vec::new());
        }
        let mut terms = Vec::new();
        for (_, word) in words(input) {
            let term = lowercase(word);
            if !terms.contains(&term) {
                if terms.len() == 16 {
                    return Self(Vec::new());
                }
                terms.push(term);
            }
        }
        Self(terms)
    }

    /// Byte ranges always refer to the unmodified source, even when case
    /// conversion changes the number of bytes in a word.
    pub(super) fn marks<'a>(&'a self, text: &'a str) -> impl Iterator<Item = Range<usize>> + 'a {
        words(text).filter_map(move |(start, word)| {
            let lower = lowercase(word);
            self.0
                .iter()
                .any(|term| lower.starts_with(term) || (term.len() >= 5 && typo(&lower, term)))
                .then_some(start..start + word.len())
        })
    }
}

// At the first mismatch, the rest must match exactly after one insertion,
// deletion, substitution or adjacent transposition. A suffix is always free.
fn typo(word: &[char], term: &[char]) -> bool {
    let mut same = 0;
    while same < term.len().min(word.len()) && term[same] == word[same] {
        same += 1;
    }
    let (word, term) = (&word[same..], &term[same..]);
    let Some((a, tail)) = term.split_first() else {
        return true;
    };
    let Some((b, rest)) = word.split_first() else {
        return tail.is_empty();
    };
    word.starts_with(tail)
        || rest.starts_with(term)
        || rest.starts_with(tail)
        || (tail.first() == Some(b) && rest.first() == Some(a) && rest[1..].starts_with(&tail[1..]))
}

impl Index {
    pub(super) fn new(mut sections: Vec<Section>) -> Self {
        sections.retain(Section::local);
        let mut entries = Vec::new();
        for (i, section) in sections.iter().enumerate() {
            for (field, text) in [&section.title, &section.heading, &section.text]
                .into_iter()
                .enumerate()
            {
                entries.extend(words(text).map(|(_, w)| (lowercase(w), i, field as u8)));
            }
        }
        entries.sort_unstable();
        let mut words: Vec<Word> = Vec::new();
        for (spelling, i, field) in entries {
            if let Some(word) = words.last_mut().filter(|w| w.spelling == spelling) {
                if word.locations.last().is_none_or(|&(n, _)| n != i) {
                    word.locations.push((i, field));
                }
            } else {
                words.push(Word {
                    spelling,
                    locations: vec![(i, field)],
                });
            }
        }
        Self { sections, words }
    }

    pub(super) fn find(&self, query: &Query) -> Vec<Hit<'_>> {
        if query.0.is_empty() {
            return Vec::new();
        }
        let mut scores = vec![0_u16; self.sections.len()];
        let mut best = vec![u16::MAX; scores.len()];
        for term in &query.0 {
            best.fill(u16::MAX);
            let fuzzy = term.len() >= 5;
            let start = if fuzzy {
                0
            } else {
                self.words.partition_point(|w| w.spelling < *term)
            };
            for word in &self.words[start..] {
                let penalty = if word.spelling.starts_with(term) {
                    0
                } else if !fuzzy {
                    break;
                } else if typo(&word.spelling, term) {
                    // One typo costs more than every possible field penalty.
                    2 * query.0.len() as u16 + 1
                } else {
                    continue;
                };
                for &(i, field) in &word.locations {
                    best[i] = best[i].min(penalty + u16::from(field));
                }
            }
            for (score, &cost) in scores.iter_mut().zip(&best) {
                *score = score.saturating_add(cost);
            }
        }
        // Keep the twelve best sections in order. A sort of all of them would
        // be another large routine in the program.
        let mut ranked: Vec<(u16, usize)> = Vec::new();
        for (i, score) in scores.into_iter().enumerate() {
            if score != u16::MAX {
                let place = ranked.partition_point(|&better| better < (score, i));
                ranked.insert(place, (score, i));
                ranked.truncate(LIMIT);
            }
        }
        // Order groups by their strongest member and break ties in the
        // guide's own reading order.
        let mut hits = Vec::new();
        while let Some(&(_, first)) = ranked.first() {
            let mut first_on_page = true;
            ranked.retain(|&(_, i)| {
                let section = &self.sections[i];
                if section.page() != self.sections[first].page() {
                    return true;
                }
                let text = &section.text;
                let at = query.marks(text).next().map_or(0, |r| r.start);
                let start = text.ceil_char_boundary(at.saturating_sub(40));
                let end = text.floor_char_boundary((start + EXCERPT).min(text.len()));
                hits.push(Hit {
                    section,
                    first_on_page,
                    excerpt: &text[start..end],
                    before: start != 0,
                    after: end < text.len(),
                });
                first_on_page = false;
                false
            });
        }
        hits
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(url: &str, title: &str, heading: &str, text: &str) -> Section {
        Section {
            url: url.into(),
            title: title.into(),
            heading: heading.into(),
            text: text.into(),
        }
    }

    fn urls<'a>(index: &'a Index, query: &str) -> Vec<&'a str> {
        index
            .find(&Query::new(query))
            .iter()
            .map(|hit| hit.section.url.as_str())
            .collect()
    }

    #[test]
    fn exact_prefixes_rank_above_typos_then_titles_headings_and_body_in_reading_order() {
        let index = Index::new(vec![
            row("a.html", "Servar", "", ""),
            row("b.html", "Hosts", "Memory", "Server limits"),
            row("c.html", "Home", "Servers", "Limits"),
            row("d.html", "Server list", "Icon", "Choose a picture"),
            row("e.html", "Server", "Limits", "Disk space"),
        ]);
        assert_eq!(
            urls(&index, "server"),
            ["d.html", "e.html", "c.html", "b.html", "a.html"]
        );
        assert_eq!(urls(&index, "SeRv lim"), ["e.html", "c.html", "b.html"]);
        assert_eq!(urls(&index, "serv icon pic"), ["d.html"]);
        assert!(urls(&index, "serv icon space").is_empty());
        assert!(urls(&index, "rver list").is_empty());
    }

    #[test]
    fn a_single_mistake_including_transposition_works_from_five_letters() {
        let index = Index::new(vec![row("a.html", "Backups", "Wälder", "Häuser bauen")]);
        for query in [
            "bacukp", "backp", "backxup", "bocku", "xbacku", "WÄLD", "HÄUSE", "Häüser", "wäldxr",
        ] {
            assert_eq!(urls(&index, query), ["a.html"], "{query}");
        }
        for query in ["baxk", "boxku", "älde", "häux", "wäxxer"] {
            assert!(urls(&index, query).is_empty(), "{query}");
        }
    }

    #[test]
    fn empty_invalid_and_oversized_queries_do_not_return_every_page() {
        let index = Index::new(vec![row("a.html", "Home", "Welcome", "Try it")]);
        for query in [
            "",
            "  ",
            " /.- ",
            &"home ".repeat(100_000),
            &"ä".repeat(10_000),
        ] {
            assert!(urls(&index, query).is_empty());
        }
        assert_eq!(urls(&index, "home-home"), ["a.html"]);
    }

    #[test]
    fn rank_then_group_the_best_twelve_links_by_page() {
        let index = Index::new(
            (0..20)
                .map(|i| row(&format!("{}.html#{i}", i % 2), "Worlds", "Map", "A guide"))
                .collect(),
        );
        let hits = index.find(&Query::new("world"));
        assert_eq!(hits.len(), 12);
        assert!(hits[0].first_on_page && hits[6].first_on_page);
        assert_eq!(hits.iter().filter(|h| h.first_on_page).count(), 2);
        assert_eq!(hits[5].section.url, "0.html#10");
        assert_eq!(hits[6].section.url, "1.html#1");
        assert_eq!(hits[11].section.url, "1.html#11");
    }

    #[test]
    fn untrusted_markup_is_preserved_as_text_with_original_utf8_ranges() {
        let markup = "<b>HÄUSER</b> & <script>Build()</script>";
        let text = format!("{} {markup} {}", "🏠".repeat(100), "雪".repeat(100));
        let index = Index::new(vec![
            row("local-page.html#häuser", "", "Houses", &text),
            row("javascript:alert(1)", "", "", markup),
            row("//other.html", "", "", markup),
            row("../other.html", "", "", markup),
        ]);
        let query = Query::new("häuse buidl");
        let hits = index.find(&query);
        assert_eq!(hits.len(), 1);
        let hit = &hits[0];
        assert!(hit.before && hit.after);
        assert!(hit.excerpt.contains(markup));
        assert!(hit.excerpt.len() <= EXCERPT);
        let marks: Vec<_> = query.marks(hit.excerpt).map(|r| &hit.excerpt[r]).collect();
        assert_eq!(marks, ["HÄUSER", "Build"]);
    }
}
