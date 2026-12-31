//! A sentence for one player in every language that it exists in. Only the
//! session knows what its client is set to.

use std::collections::BTreeMap;

/// How well a text in one language suits a player. The own language comes
/// first, then English, then whatever there is.
pub fn suits(tag: &str, locale: &str) -> u8 {
    let plain = |tag: &str| tag.to_lowercase().replace('_', "-");
    let (tag, wanted) = (plain(tag), plain(locale));
    let language = |tag: &str| tag.split('-').next().unwrap_or_default().to_owned();
    if tag == wanted {
        3
    } else if language(&tag) == language(&wanted) {
        2
    } else {
        u8::from(language(&tag) == "en")
    }
}

/// Texts by their language, such as `de` or `pt-br`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Words(BTreeMap<String, String>);

impl Words {
    /// The text for a client with this language.
    pub fn read(&self, locale: &str) -> &str {
        let best = self.0.iter().max_by_key(|(tag, _)| suits(tag, locale));
        best.map_or("", |(_, text)| text.as_str())
    }
}

impl From<String> for Words {
    fn from(text: String) -> Self {
        Self(BTreeMap::from([(String::new(), text)]))
    }
}

impl From<BTreeMap<String, String>> for Words {
    fn from(texts: BTreeMap<String, String>) -> Self {
        Self(texts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_player_reads_their_language_then_english_then_any() {
        let texts = |tags: &[&str]| -> Words {
            let texts = tags.iter().map(|tag| ((*tag).into(), format!("in {tag}")));
            texts.collect::<BTreeMap<_, _>>().into()
        };
        let all = texts(&["de", "en", "pt-br"]);
        assert_eq!(all.read("de_at"), "in de");
        assert_eq!(all.read("pt_BR"), "in pt-br");
        assert_eq!(all.read("fr_fr"), "in en");
        assert_eq!(texts(&["nl"]).read("fr_fr"), "in nl");
        assert_eq!(Words::from("Hello".to_owned()).read("de_de"), "Hello");
    }
}
