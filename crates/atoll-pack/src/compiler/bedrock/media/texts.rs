//! Translate only released pack content. Runtime values never become public
//! files. A HUD translation receives arguments in sorted binding-name order.

use std::collections::{BTreeMap, BTreeSet};

use atoll_content::{
    ContentId, Definition, Entry, Glyph, HudPart, Item, RichText,
    rich_text::{Node, Part, Rendered, Template},
};
use serde_json::json;

use super::{super::pack::safe, Builder, Diagnostic, DiagnosticCode, Renderer};

// Regions selectable in the stock client. A language-only translation
// applies to all of its regions, unless a more specific translation exists.
const LOCALES: &[&str] = &[
    "en_US", "en_GB", "de_DE", "ru_RU", "zh_CN", "zh_TW", "fr_FR", "fr_CA", "it_IT", "pt_BR",
    "pt_PT", "es_MX", "es_ES", "ko_KR", "ja_JP", "nl_NL", "bg_BG", "cs_CZ", "da_DK", "el_GR",
    "fi_FI", "hu_HU", "id_ID", "nb_NO", "pl_PL", "sk_SK", "sv_SE", "tr_TR", "uk_UA",
];

fn languages(out: &mut Builder<'_>, entries: &[&Entry]) -> BTreeSet<String> {
    let mut languages = BTreeSet::from(["en_US".to_owned()]);
    for entry in entries {
        let mut unsupported = false;
        let mut add = |tag: &str| {
            let code = tag.replace('-', "_");
            let mut found = false;
            for &locale in LOCALES {
                if locale == code || locale.split_once('_').is_some_and(|(lang, _)| lang == code) {
                    languages.insert(locale.to_owned());
                    found = true;
                }
            }
            if !found {
                // A custom language tag may also be a reserved device name.
                if safe(&format!("texts/{}.lang", code.to_ascii_lowercase())) {
                    languages.insert(code);
                }
                unsupported = true;
            }
        };
        match &entry.definition {
            Definition::Item(item) => {
                for tag in item.translations.keys() {
                    add(tag);
                }
                let lines = std::iter::once(&item.display_name).chain(&item.lore).chain(
                    item.translations
                        .values()
                        .flat_map(|t| std::iter::once(&t.display_name).chain(&t.lore)),
                );
                let mut spans = lines.flatten();
                if spans.clone().any(|span| span.translate.is_some()) {
                    out.warn(
                        entry.id,
                        "Bedrock shows Java translation keys as text in this tooltip.",
                    );
                }
                if spans.any(|span| span.color.is_some()) {
                    out.warn(
                        entry.id,
                        "Bedrock uses the nearest built-in colors for this tooltip.",
                    );
                }
            }
            Definition::Hud(hud) => {
                for part in hud.elements.iter().flat_map(|e| &e.parts) {
                    if let HudPart::Text { translations, .. } = part {
                        for tag in translations.keys() {
                            add(tag);
                        }
                    }
                }
            }
            _ => {}
        }
        if unsupported {
            out.warn(
                entry.id,
                "Bedrock may use the default text for a language missing from its settings.",
            );
        }
    }
    languages
}

fn localized<'a, T>(translations: &'a BTreeMap<String, T>, tag: &str) -> Option<&'a T> {
    translations.get(tag).or_else(|| {
        let (language, _) = tag.split_once('-')?;
        translations.get(language)
    })
}

fn line(text: &mut String, key: &str, value: &str) {
    text.push_str(key);
    text.push('=');
    // Keep literal pairs of hashes from opening translator comments.
    for ch in value.chars() {
        if ch == '#' && text.ends_with('#') {
            text.push('\u{200b}');
        }
        match ch {
            '\n' => text.push_str("\\n"),
            c if c.is_control() => text.push(' '),
            _ => text.push(ch),
        }
    }
    text.push('\n');
}

type IconMap = BTreeMap<(ContentId, char), Option<char>>;

fn tooltip(text: &RichText, icons: &IconMap) -> String {
    let mut runs = Vec::new();
    for span in text {
        let raw = span
            .text
            .as_deref()
            .or(span.translate.as_deref())
            .unwrap_or_default();
        let value = match span.font {
            Some(font) => raw
                .chars()
                .filter_map(|ch| icons.get(&(font, ch)).copied().unwrap_or(Some(ch)))
                .collect(),
            None => raw.to_owned(),
        };
        runs.push(
            json!({"text": value, "color": span.color, "bold": span.bold, "italic": span.italic}),
        );
    }
    Rendered {
        component: json!({"extra": runs}),
        plain: String::new(),
        pixels: 0,
    }
    .legacy()
}

fn label(item: &Item, tag: &str, icons: &IconMap) -> String {
    let name = localized(&item.translations, tag).map_or(&item.display_name, |t| &t.display_name);
    tooltip(name, icons)
}

fn hud_text(markup: &str) -> Result<String, Diagnostic> {
    fn append(text: &mut String, nodes: &[Node], slots: &BTreeMap<&str, usize>) {
        for node in nodes {
            match &node.part {
                Part::Text(value) | Part::Translate(value) | Part::Keybind(value) => {
                    text.push_str(value)
                }
                Part::Placeholder(name, _) => text.push_str(&format!("%{}", slots[name.as_str()])),
                Part::Span(_, children) => append(text, children, slots),
            }
        }
    }
    let template = Template::parse(markup).map_err(|_| {
        Diagnostic::error(
            DiagnosticCode::InvalidAsset,
            "/entries",
            "Bedrock could not read this HUD text.",
        )
    })?;
    let names = template
        .placeholders()
        .map(|(name, _)| name)
        .collect::<BTreeSet<_>>();
    let slots = names
        .into_iter()
        .enumerate()
        .map(|(i, name)| (name, i + 1))
        .collect();
    let mut text = String::new();
    append(&mut text, template.nodes(), &slots);
    Ok(text)
}

pub(super) fn generate(out: &mut Builder<'_>, source: &Renderer<'_>) -> Result<(), Diagnostic> {
    let mut entries: Vec<_> = source.content.entries.iter().collect();
    entries.sort_by_key(|e| e.id);
    let languages = languages(out, &entries);
    let mut icons = IconMap::new();
    for entry in &entries {
        let Definition::Font(font) = &entry.definition else {
            continue;
        };
        for (name, glyph) in &font.glyphs {
            let java = source.plan.allocations.glyphs[&entry.id][name];
            // A Java cursor movement can otherwise land on a built-in
            // controller icon. Approximate forward movement with a space.
            let ch = match glyph {
                Glyph::Bitmap { .. } => Some(out.index.pictures[&entry.id][name].character),
                Glyph::Space { advance } => (*advance > 0).then_some(' '),
            };
            icons.insert((entry.id, java), ch);
        }
    }
    let items = entries
        .iter()
        .filter_map(|entry| match &entry.definition {
            Definition::Item(item) => Some((entry.id, item)),
            _ => None,
        })
        .collect::<BTreeMap<_, _>>();
    for code in &languages {
        let tag = code.replace('_', "-");
        let mut text = String::from("pack.name=Atoll\npack.description=Atoll\n");
        for entry in &entries {
            let name = &out.index.entries[&entry.id].name;
            match &entry.definition {
                Definition::Item(item) => {
                    let lore = localized(&item.translations, &tag).map_or(&item.lore, |t| &t.lore);
                    line(
                        &mut text,
                        &format!("item.{name}.name"),
                        &label(item, &tag, &icons),
                    );
                    for (n, spans) in lore.iter().enumerate() {
                        line(
                            &mut text,
                            &format!("item.{name}.lore.{n}"),
                            &tooltip(spans, &icons),
                        );
                    }
                }
                Definition::Block(_)
                | Definition::Mob(_)
                | Definition::Furniture(_)
                | Definition::Rig(_) => {
                    let (kind, item) = match &entry.definition {
                        Definition::Block(block) => ("tile", block.item),
                        Definition::Furniture(piece) => ("entity", piece.item),
                        _ => ("entity", None),
                    };
                    let title = item.and_then(|id| items.get(&id)).map_or_else(
                        || entry.key.path().replace(['_', '/'], " "),
                        |item| label(item, &tag, &icons),
                    );
                    line(&mut text, &format!("{kind}.{name}.name"), &title);
                }
                Definition::Hud(hud) => {
                    for (i, element) in hud.elements.iter().enumerate() {
                        for (j, part) in element.parts.iter().enumerate() {
                            if let HudPart::Text {
                                packaged,
                                translations,
                            } = part
                            {
                                let markup = localized(translations, &tag).unwrap_or(packaged);
                                line(
                                    &mut text,
                                    &format!("hud.{name}.{i}.{j}"),
                                    &hud_text(markup)?,
                                );
                            }
                        }
                    }
                }
                _ => {}
            }
            if text.len() as u64 > source.profile.max_bytes {
                return Err(Diagnostic::error(
                    DiagnosticCode::LimitExceeded,
                    "/entries",
                    "The Bedrock translations are too large for one pack.",
                ));
            }
        }
        out.put(
            format!("texts/{}.lang", code.to_ascii_lowercase()),
            text.into_bytes(),
        )?;
    }
    out.json("texts/languages.json".into(), &json!(languages))
}
