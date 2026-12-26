use std::collections::{BTreeMap, BTreeSet};

use atoll_content::rich_text::{
    Kind, Rendered, Template, Value, Values, normalize_locale, valid_placeholder,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{Limits, Problem};

const MAX_LOCALES: usize = 64;
const MAX_PLACEHOLDERS: usize = 64;

/// Network language settings pinned with the entry. Authored tags use a
/// lowercase language and optional qualifier, e.g. `en`, `de-AT` or `zlm-Arab`.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LocalePolicy {
    /// Last exact lookup before the packaged text.
    pub network_default: String,
    /// Each localized field must provide these exact translations.
    #[schemars(extend("maxItems" = MAX_LOCALES, "uniqueItems" = true))]
    pub required: Vec<String>,
    /// Additional fallback links, tried after the requested locale and language.
    #[serde(default)]
    #[schemars(extend("maxProperties" = MAX_LOCALES))]
    pub fallbacks: BTreeMap<String, String>,
}

/// One rich-text field with a self-contained last resort.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Localized {
    /// Authored markup keyed by canonical locale.
    #[schemars(extend("maxProperties" = MAX_LOCALES))]
    pub translations: BTreeMap<String, String>,
    /// Markup available even if no locale matches.
    pub packaged: String,
}

/// A localized message with one signature across all translations.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Message {
    /// Pinned language settings for this revision.
    pub locales: LocalePolicy,
    /// Every declared placeholder must occur in every variant.
    #[schemars(extend("maxProperties" = MAX_PLACEHOLDERS))]
    pub placeholders: BTreeMap<String, Kind>,
    /// Localized markup, including the packaged variant.
    pub text: Localized,
}

fn check_tag(tag: &str, path: &str) -> Result<(), Problem> {
    if normalize_locale(tag).as_deref() != Some(tag) {
        return Err(Problem::new(
            path,
            "use a locale such as en, de-AT or es-419",
        ));
    }
    Ok(())
}

impl LocalePolicy {
    pub(super) fn validate(&self) -> Result<(), Problem> {
        check_tag(&self.network_default, "/locales/network_default")?;
        if self.required.len() > MAX_LOCALES {
            return Err(Problem::new(
                "/locales/required",
                "require at most 64 locales",
            ));
        }
        let mut unique = BTreeSet::new();
        for (index, tag) in self.required.iter().enumerate() {
            let path = format!("/locales/required/{index}");
            check_tag(tag, &path)?;
            if !unique.insert(tag) {
                return Err(Problem::new(path, "remove duplicate required locale"));
            }
        }
        if self.fallbacks.len() > MAX_LOCALES {
            return Err(Problem::new(
                "/locales/fallbacks",
                "use at most 64 fallback links",
            ));
        }
        for (source, target) in &self.fallbacks {
            check_tag(source, "/locales/fallbacks")?;
            check_tag(target, &format!("/locales/fallbacks/{source}"))?;
        }
        // Every cycle contains an explicit link. Search from its target back
        // to its source, including implicit region-to-language edges.
        for (source, target) in &self.fallbacks {
            if self
                .find(target, &mut BTreeSet::new(), |tag| {
                    (tag == source).then_some(())
                })
                .is_some()
            {
                return Err(Problem::new(
                    format!("/locales/fallbacks/{source}"),
                    "remove the fallback cycle",
                ));
            }
        }
        Ok(())
    }

    // At most MAX_LOCALES links. A diamond visits each shared tail just once.
    fn find<'a, T>(
        &'a self,
        tag: &'a str,
        visited: &mut BTreeSet<&'a str>,
        lookup: impl Fn(&str) -> Option<T> + Copy,
    ) -> Option<T> {
        let language = tag.split_once('-').map(|(name, _)| name);
        if let Some(found) = lookup(tag).or_else(|| language.and_then(lookup)) {
            return Some(found);
        }
        if self.fallbacks.is_empty() || !visited.insert(tag) {
            return None;
        }
        std::iter::once(tag)
            .chain(language)
            .filter_map(|source| self.fallbacks.get(source))
            .find_map(|next| self.find(next, visited, lookup))
    }
}

#[derive(Clone, Debug)]
pub(super) struct CompiledText {
    translations: BTreeMap<String, (String, Template)>,
    packaged: (String, Template),
    limits: Limits,
}

impl Localized {
    pub(super) fn compile(
        &self,
        policy: &LocalePolicy,
        types: &BTreeMap<String, Kind>,
        path: &str,
        limits: Limits,
    ) -> Result<CompiledText, Problem> {
        self.compile_variants(policy, types, path, limits, false)
    }

    fn compile_variants(
        &self,
        policy: &LocalePolicy,
        types: &BTreeMap<String, Kind>,
        path: &str,
        limits: Limits,
        message: bool,
    ) -> Result<CompiledText, Problem> {
        let map_path = format!("{path}/translations");
        if self.translations.len() > MAX_LOCALES {
            return Err(Problem::new(map_path, "use at most 64 translations"));
        }
        for tag in self.translations.keys() {
            check_tag(tag, &map_path)?;
        }
        for tag in &policy.required {
            if !self.translations.contains_key(tag) {
                return Err(Problem::new(
                    format!("{map_path}/{tag}"),
                    "add this required translation",
                ));
            }
        }
        // Reject lines that already overflow with the smallest substitutions.
        // Rendering rechecks the budget with the viewer's actual values.
        let sample: Values = types
            .iter()
            .map(|(name, kind)| {
                let value = match kind {
                    Kind::Text => Value::Text(String::new()),
                    Kind::Int => Value::Int(0),
                    Kind::Bool => Value::Bool(true),
                };
                (name.clone(), value)
            })
            .collect();
        let compile = |field: String, markup: &str| {
            let template = Template::parse(markup).map_err(|e| Problem::markup(&field, e))?;
            template
                .validate(types)
                .map_err(|e| Problem::markup(&field, e))?;
            let rendered = template
                .render(&sample)
                .map_err(|e| Problem::markup(&field, e))?;
            if message {
                let used: BTreeSet<_> = template.placeholders().map(|(name, _)| name).collect();
                if used.len() != types.len() {
                    return Err(Problem::new(
                        field,
                        "use every declared message placeholder",
                    ));
                }
                if used.is_empty() && rendered.plain.trim().is_empty() {
                    return Err(Problem::new(field, "provide nonblank message text"));
                }
            }
            limits.check(&rendered, &field)?;
            Ok((field, template))
        };
        let mut translations = BTreeMap::new();
        for (tag, markup) in &self.translations {
            translations.insert(tag.clone(), compile(format!("{map_path}/{tag}"), markup)?);
        }
        Ok(CompiledText {
            translations,
            packaged: compile(format!("{path}/packaged"), &self.packaged)?,
            limits,
        })
    }
}

impl CompiledText {
    /// Placeholder names of every variant, with repetitions.
    pub(super) fn placeholders(&self) -> impl Iterator<Item = &str> {
        self.translations
            .values()
            .chain([&self.packaged])
            .flat_map(|(_, template)| template.placeholders().map(|(name, _)| name))
    }

    /// Estimated pixels of the widest variant, with unknown bindings.
    pub(super) fn pixels(&self, sample: &Values) -> usize {
        self.translations
            .values()
            .chain([&self.packaged])
            .filter_map(|(_, template)| template.render(sample).ok())
            .map(|rendered| rendered.pixels)
            .max()
            .unwrap_or_default()
    }

    /// The variant with the longest encoded component, with unknown bindings.
    pub(super) fn longest(&self, sample: &Values) -> serde_json::Value {
        self.translations
            .values()
            .chain([&self.packaged])
            .filter_map(|(_, template)| template.render(sample).ok())
            .map(|rendered| rendered.component)
            .max_by_key(|component| component.to_string().len())
            .unwrap_or_default()
    }

    pub(super) fn render(
        &self,
        policy: &LocalePolicy,
        locale: &str,
        values: &Values,
    ) -> Result<Rendered, Problem> {
        let (path, template) = normalize_locale(locale)
            .and_then(|tag| {
                policy.find(&tag, &mut BTreeSet::new(), |key| self.translations.get(key))
            })
            .or_else(|| self.translations.get(&policy.network_default))
            .unwrap_or(&self.packaged);
        let rendered = template
            .render(values)
            .map_err(|e| Problem::markup(path, e))?;
        self.limits.check(&rendered, path)?;
        Ok(rendered)
    }
}

/// Validated templates ready for repeated reads from an immutable snapshot.
#[derive(Clone, Debug)]
pub struct CompiledMessage {
    locales: LocalePolicy,
    text: CompiledText,
}

impl Message {
    /// Validate the complete signature and compile every translation once.
    pub fn compile(&self) -> Result<CompiledMessage, Problem> {
        self.locales.validate()?;
        if self.placeholders.len() > MAX_PLACEHOLDERS
            || !self.placeholders.keys().all(|key| valid_placeholder(key))
        {
            return Err(Problem::new(
                "/placeholders",
                "declare at most 64 valid placeholder names",
            ));
        }
        let text = self.text.compile_variants(
            &self.locales,
            &self.placeholders,
            "/text",
            Limits::MESSAGE,
            true,
        )?;
        Ok(CompiledMessage {
            locales: self.locales.clone(),
            text,
        })
    }
}

impl CompiledMessage {
    /// Resolve a viewer's locale, then substitute typed values as literal data.
    /// A client tag such as `de_at` is equivalent to the authored tag `de-AT`.
    pub fn render(&self, locale: &str, values: &Values) -> Result<Rendered, Problem> {
        self.text.render(&self.locales, locale, values)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message() -> Message {
        Message {
            locales: LocalePolicy {
                network_default: "en".into(),
                required: vec!["de".into()],
                fallbacks: BTreeMap::from([
                    ("fr-CA".into(), "es-419".into()),
                    ("fr".into(), "de".into()),
                    ("de-CH".into(), "es-419".into()),
                ]),
            },
            placeholders: BTreeMap::from([("count".into(), Kind::Int)]),
            text: Localized {
                translations: ["de", "de-AT", "es-419", "en"]
                    .into_iter()
                    .map(|tag| (tag.to_owned(), format!("{tag} <count:int>")))
                    .collect(),
                packaged: "packaged <count:int>".into(),
            },
        }
    }

    #[test]
    fn exact_language_configured_default_and_packaged() -> Result<(), Problem> {
        let mut source = message();
        let values = Values::from([("count".into(), Value::Int(7))]);
        let compiled = source.compile()?;
        for (locale, expected) in [
            ("DE_at", "de-AT 7"),
            ("de-CH", "de 7"),
            ("fr_CA", "es-419 7"),
            ("fr-FR", "de 7"),
            ("it", "en 7"),
            ("é", "en 7"),
        ] {
            assert_eq!(compiled.render(locale, &values)?.plain, expected);
        }
        source.text.translations.remove("en");
        assert_eq!(source.compile()?.render("it", &values)?.plain, "packaged 7");
        assert_eq!(compiled.render("it", &values)?.plain, "en 7");
        Ok(())
    }

    #[test]
    fn client_locale_variants_reach_exact_and_language_translations() -> Result<(), Problem> {
        let mut source = message();
        for tag in ["enws", "esan", "sah-SAH", "zlm-Arab", "zlm"] {
            source
                .text
                .translations
                .insert(tag.into(), format!("{tag} <count:int>"));
        }
        let compiled = source.compile()?;
        let values = Values::from([("count".into(), Value::Int(1))]);
        for (locale, expected) in [
            ("enws", "enws 1"),
            ("esan", "esan 1"),
            ("sah_sah", "sah-SAH 1"),
            ("zlm_arab", "zlm-Arab 1"),
            ("zlm_my", "zlm 1"),
        ] {
            assert_eq!(compiled.render(locale, &values)?.plain, expected);
        }
        Ok(())
    }

    #[test]
    fn reject_cycles_even_if_a_translation_would_mask_them() {
        for links in [
            [("de", "fr"), ("fr", "de")],
            [("de", "fr-CA"), ("fr", "de-AT")],
            [("de", "de-AT"), ("fr", "en")],
            [("de", "de"), ("fr", "en")],
        ] {
            let mut source = message();
            source.locales.fallbacks = links.map(|(a, b)| (a.into(), b.into())).into();
            let error = source.compile().unwrap_err();
            assert!(error.path.starts_with("/locales/fallbacks/"));
            assert!(error.message.contains("cycle"));
        }
    }

    #[test]
    fn require_exact_canonical_locales_and_complete_signatures() {
        let mut source = message();
        source.locales.required.push("de".into());
        assert_eq!(source.compile().unwrap_err().path, "/locales/required/1");
        source.locales.required = vec!["de_ch".into()];
        assert_eq!(source.compile().unwrap_err().path, "/locales/required/0");
        source.locales.required = vec!["de-CH".into()];
        assert_eq!(
            source.compile().unwrap_err().path,
            "/text/translations/de-CH"
        );
        source.locales.required.clear();
        for markup in ["<unknown>", "<count>", "missing", "<bold>"] {
            source.text.packaged = markup.into();
            assert_eq!(source.compile().unwrap_err().path, "/text/packaged");
        }
        source.text.packaged = "× <count:int>".into();
        source
            .text
            .translations
            .insert("de".into(), "× <count>".into());
        let error = source.compile().unwrap_err();
        assert_eq!(error.path, "/text/translations/de");
        assert_eq!(error.offset, Some(3));
    }

    #[test]
    fn render_rechecks_arguments() -> Result<(), Problem> {
        let compiled = message().compile()?;
        for values in [
            Values::new(),
            Values::from([("count".into(), Value::Bool(true))]),
        ] {
            let problem = compiled.render("de", &values).unwrap_err();
            assert_eq!(problem.path, "/text/translations/de");
            assert_eq!(problem.offset, Some(3));
        }
        Ok(())
    }
}
