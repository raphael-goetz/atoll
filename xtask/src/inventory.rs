//! The release asset inventory in `packaging/assets.toml` (PL-038).

use std::{collections::BTreeMap, path::Path};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Inventory {
    #[serde(default)]
    asset: Vec<Asset>,
    #[serde(default)]
    pub(crate) notice: Vec<Notice>,
}

/// A rule for one publication input or output.
#[derive(Debug, Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct Asset {
    pub(crate) id: String,
    pub(crate) scope: Scope,
    #[serde(default)]
    pub(crate) patterns: Vec<String>,
    /// Exact Git blobs or whole trees, including all of their descendants.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    objects: BTreeMap<String, String>,
    pub(crate) provenance: String,
    pub(crate) license: String,
    pub(crate) redistribution: String,
    pub(crate) approved: bool,
}

/// Material compiled into the binaries that needs its notice shipped.
#[derive(Debug, Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct Notice {
    pub(crate) id: String,
    pub(crate) source: String,
    pub(crate) provenance: String,
    pub(crate) license: String,
    pub(crate) redistribution: String,
    pub(crate) approved: bool,
}

#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Scope {
    Archive,
    Studio,
    Game,
    Source,
}

impl Inventory {
    pub(crate) fn load(root: &Path) -> Result<Self> {
        let path = root.join("packaging/assets.toml");
        let text = std::fs::read_to_string(&path).context("reading packaging/assets.toml")?;
        Self::parse(&text)
    }

    pub(crate) fn parse(text: &str) -> Result<Self> {
        toml::from_str(text).context("parsing packaging/assets.toml")
    }

    fn open_reviews(&self) -> String {
        self.notice
            .iter()
            .filter(|notice| !notice.approved)
            .map(|notice| notice.id.as_str())
            .chain(
                self.asset
                    .iter()
                    .filter(|asset| !asset.approved)
                    .map(|asset| asset.id.as_str()),
            )
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Matching a source snapshot says nothing about permission to share it.
    pub(crate) fn source_warning(&self) -> Option<String> {
        let open = self.open_reviews();
        (!open.is_empty()).then(|| {
            format!(
                "The file check does not establish redistribution rights. Open reviews: {open}."
            )
        })
    }

    /// Keep all notices in both packages. Only publication needs clearance.
    pub(crate) fn distribution_warning(&self, release: bool) -> Result<Option<String>> {
        let open = self.open_reviews();
        if release {
            ensure!(
                open.is_empty(),
                "Cannot publish while rights reviews are open: {open}"
            );
            return Ok(None);
        }
        let mut line = String::from(
            "This archive contains Minecraft data outside Atoll's license. Use it only on your own computer. Do not pass it on.",
        );
        if !open.is_empty() {
            line.push_str(&format!(" Open reviews: {open}."));
        }
        Ok(Some(line))
    }

    /// Every publication rule, recorded in the manifest.
    pub(crate) fn assets(&self) -> &[Asset] {
        &self.asset
    }

    /// Check the exact tree passed to git archive. NUL-delimited records
    /// preserve unusual paths. Check pinned files and trees before applying
    /// patterns so a broader rule cannot admit a replacement for a pin.
    pub(crate) fn check_source(&self, listing: &str) -> Result<usize> {
        let mut objects = BTreeMap::new();
        let mut files = Vec::new();
        for record in listing.split_terminator('\0') {
            let (header, path) = record
                .split_once('\t')
                .context("invalid git ls-tree record")?;
            let (mode, object) = header.rsplit_once(' ').context("missing Git object ID")?;
            match mode {
                "100644 blob" | "100755 blob" => files.push(path),
                "040000 tree" => {}
                _ => bail!("unsupported source entry {path}"),
            }
            objects.insert(path, object);
        }
        ensure!(!files.is_empty(), "empty source tree");
        let count = files.len();
        for asset in self.asset.iter().filter(|a| a.scope == Scope::Source) {
            for (path, expected) in &asset.objects {
                ensure!(asset.approved, "source entry {} is not approved", asset.id);
                let actual = objects
                    .get(path.as_str())
                    .with_context(|| format!("missing source entry {path}"))?;
                ensure!(
                    *actual == expected,
                    "source entry {path} changed. Review {actual} before updating {}",
                    asset.id
                );
                files.retain(|file| !Path::new(file).starts_with(path));
            }
        }
        self.admit(Scope::Source, files)?;
        Ok(count)
    }

    pub(crate) fn entry(&self, scope: Scope, file: &str) -> Option<&Asset> {
        self.asset
            .iter()
            .filter(|asset| asset.scope == scope)
            .find(|asset| asset.patterns.iter().any(|p| matches(p, file)))
    }

    /// Return the approved entry for each file, or a blocking diagnostic that
    /// names every unlisted or unapproved file.
    pub(crate) fn admit<'a>(
        &'a self,
        scope: Scope,
        files: impl IntoIterator<Item = &'a str>,
    ) -> Result<Vec<(&'a str, &'a Asset)>> {
        let mut admitted = Vec::new();
        let mut blocked = Vec::new();
        for file in files {
            let rule = self.entry(scope, file);
            match rule {
                Some(asset) if asset.approved => admitted.push((file, asset)),
                Some(asset) => blocked.push(format!("{file} (entry {} is not approved)", asset.id)),
                None => blocked.push(format!("{file} (no entry in packaging/assets.toml)")),
            }
        }
        if !blocked.is_empty() {
            bail!(
                "refusing to package unapproved material:\n  {}",
                blocked.join("\n  ")
            );
        }
        Ok(admitted)
    }
}

/// Match `/`-separated paths. `*` stays within one segment; a final `/**`
/// matches the directory and everything below it. `dir/**/*.rs` matches
/// Rust files at any depth inside dir.
fn matches(pattern: &str, path: &str) -> bool {
    if let Some(dir) = pattern.strip_suffix("/**") {
        return path == dir || path.starts_with(&format!("{dir}/"));
    }
    if let Some((dir, name)) = pattern.split_once("/**/") {
        return path.strip_prefix(dir).is_some_and(|rest| {
            rest.starts_with('/')
                && rest
                    .rsplit('/')
                    .next()
                    .is_some_and(|file| segment(name, file))
        });
    }
    let (pattern, path): (Vec<_>, Vec<_>) =
        (pattern.split('/').collect(), path.split('/').collect());
    pattern.len() == path.len() && pattern.iter().zip(&path).all(|(p, s)| segment(p, s))
}

fn segment(pattern: &str, text: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == text,
        Some((head, tail)) => {
            text.len() >= head.len() + tail.len()
                && text.starts_with(head)
                && text.ends_with(tail)
                && !tail.contains('*')
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_game_data_reviews_block_only_publication() -> Result<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let inventory = Inventory::load(&root)?;
        let source = inventory
            .source_warning()
            .context("missing source warning")?;
        assert_eq!(source.lines().count(), 1);
        assert!(source.contains("redistribution rights"));
        let warning = inventory
            .distribution_warning(false)?
            .context("missing warning")?;
        assert_eq!(warning.lines().count(), 1);
        let error = inventory
            .distribution_warning(true)
            .unwrap_err()
            .to_string();
        for id in ["pumpkin-game-data", "bedrock-data", "geyser-mappings"] {
            assert!(source.contains(id), "{source}");
            assert!(warning.contains(id), "{warning}");
            assert!(error.contains(id), "{error}");
        }
        Ok(())
    }

    #[test]
    fn the_repository_inventory_covers_the_layout_and_lists_open_reviews() -> Result<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let inventory = Inventory::load(&root)?;
        let open: std::collections::BTreeSet<_> = inventory
            .notice
            .iter()
            .filter(|notice| !notice.approved)
            .map(|notice| notice.id.as_str())
            .collect();
        assert_eq!(
            open,
            ["pumpkin-game-data", "bedrock-data", "geyser-mappings"].into()
        );
        let files = [
            "atoll",
            "atoll-proxy",
            "COPYING",
            "PATCHES.md",
            "systemd/atoll.service",
            "licenses/crates/serde-1.0.0/LICENSE-MIT",
        ];
        assert_eq!(inventory.admit(Scope::Archive, files)?.len(), files.len());
        let studio = [
            "index.html",
            "studio-ab.wasm",
            "studio-cd.woff2",
            "index.html.gz",
            "studio-ab.wasm.gz",
            "studio-cd.woff2.gz",
        ];
        assert_eq!(inventory.admit(Scope::Studio, studio)?.len(), studio.len());
        let games = crate::games::TEMPLATES.map(|name| format!("{name}.wasm"));
        inventory.admit(Scope::Game, games.iter().map(String::as_str))?;
        assert!(inventory.admit(Scope::Game, ["extra.wasm"]).is_err());
        for path in [
            "atoll",
            "node.toml",
            "packaging/container/.env",
            "private.wav",
        ] {
            assert!(inventory.admit(Scope::Source, [path]).is_err());
        }
        for notice in &inventory.notice {
            assert!(root.join(&notice.source).exists(), "{}", notice.source);
        }
        Ok(())
    }

    #[test]
    fn permissive_sources_take_priority_over_platform_rules() -> Result<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let inventory = Inventory::load(&root)?;
        for dir in [
            "crates/atoll-types",
            "crates/atoll-client",
            "crates/atoll-game-sdk",
            "vendor/pumpkin/crates/pumpkin-plugin-api",
            "vendor/pumpkin/crates/pumpkin-plugin-utils",
            "vendor/pumpkin/crates/pumpkin-worldgen-api",
            "vendor/pumpkin/crates/pumpkin-worldgen-math",
        ] {
            let manifest = format!("{dir}/Cargo.toml");
            let declared: toml::Table = std::fs::read_to_string(root.join(&manifest))?.parse()?;
            let library = format!("{dir}/src/lib.rs");
            for (file, rule) in inventory.admit(Scope::Source, [manifest.as_str(), &library])? {
                assert_eq!(
                    declared["package"]["license"].as_str(),
                    Some(rule.license.as_str()),
                    "{file}"
                );
            }
        }
        for (file, rule) in inventory.admit(
            Scope::Source,
            [
                "crates/atoll-game-sdk/README.md",
                "vendor/pumpkin/crates/pumpkin-worldgen-api/include/pumpkin_worldgen.h",
                "vendor/pumpkin/crates/pumpkin-plugin-wit/v0.2/context.wit",
            ],
        )? {
            assert_eq!(rule.license, "MIT OR Apache-2.0", "{file}");
        }
        for (file, rule) in inventory.admit(
            Scope::Source,
            [
                "crates/atoll/Cargo.toml",
                "vendor/pumpkin/crates/pumpkin-core/Cargo.toml",
            ],
        )? {
            // The platform rule also explains the terms of included texts.
            assert_eq!(
                rule.license.split_whitespace().next(),
                Some("GPL-3.0-only"),
                "{file}"
            );
        }
        Ok(())
    }

    #[test]
    fn site_art_can_change_without_repinning_external_inputs() -> Result<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let inventory = Inventory::load(&root)?;
        let pins: std::collections::BTreeSet<_> = inventory
            .assets()
            .iter()
            .filter(|asset| asset.scope == Scope::Source)
            .flat_map(|asset| asset.objects.keys().map(String::as_str))
            .collect();
        let drawings = [
            "crates/atoll-voyage/art/title/new.png",
            "crates/atoll-site/pictures/preview.png",
            "crates/atoll-site/pictures/icon.svg",
            "crates/atoll-site/pictures/studio-map.webp",
            "crates/atoll-tide/palette.txt",
            "design/banner.gif",
            "design/banner.png",
            "design/banner-slogan.png",
            "design/social.png",
            "design/network.svg",
        ];
        for (path, rule) in inventory.admit(Scope::Source, drawings)? {
            assert_eq!(rule.id, "public-illustrations", "{path}");
        }
        for path in drawings.into_iter().chain(["crates/atoll-site/src/art.rs"]) {
            assert!(
                !pins.iter().any(|pin| Path::new(path).starts_with(pin)),
                "{path}"
            );
        }
        for path in [
            "design/fonts",
            "vendor/pumpkin/assets",
            "vendor/pumpkin/crates/pumpkin-data/src/generated",
            "crates/atoll-content/data/ascii_columns.json",
            "crates/atoll-content/data/unicode_columns.bin",
            "crates/atoll-content/src/items/materials.json",
        ] {
            assert!(pins.contains(path), "{path}");
        }
        for path in [
            "crates/atoll-voyage/art-old/sprite.png",
            "crates/atoll-site/pictures-old/icon.svg",
            "design/fonts/new.woff2",
            "design/private.txt",
        ] {
            assert!(inventory.admit(Scope::Source, [path]).is_err(), "{path}");
        }
        Ok(())
    }

    #[test]
    fn unlisted_or_unapproved_fixtures_block_the_release() -> Result<()> {
        let inventory = Inventory::parse(
            r#"
            [[asset]]
            id = "binaries"
            scope = "archive"
            patterns = ["atoll"]
            provenance = "built"
            license = "GPL-3.0-only"
            redistribution = "yes"
            approved = true

            [[asset]]
            id = "fixture"
            scope = "archive"
            patterns = ["assets/*.png"]
            provenance = "unknown"
            license = "unknown"
            redistribution = "not reviewed"
            approved = false
            "#,
        )?;
        assert!(inventory.admit(Scope::Archive, ["atoll"]).is_ok());
        let error = inventory
            .admit(Scope::Archive, ["atoll", "assets/vanilla.png", "model.bin"])
            .err()
            .context("unapproved fixture was admitted")?
            .to_string();
        assert!(error.contains("assets/vanilla.png (entry fixture is not approved)"));
        assert!(error.contains("model.bin (no entry"));
        // Scopes do not leak: an archive rule never admits an embedded file.
        assert!(inventory.admit(Scope::Studio, ["atoll"]).is_err());
        let unapproved_notice = r#"
            [[notice]]
            id = "weights"
            source = "model"
            provenance = "unknown"
            license = "unknown"
            redistribution = "unknown"
            approved = false
        "#;
        let inventory = Inventory::parse(unapproved_notice)?;
        let warning = inventory
            .distribution_warning(false)?
            .context("missing warning")?;
        assert_eq!(warning.lines().count(), 1);
        for required in ["Minecraft", "own computer", "Do not pass it on", "weights"] {
            assert!(warning.contains(required));
        }
        assert!(inventory.distribution_warning(true).is_err());
        let cleared = Inventory::parse(&unapproved_notice.replace("false", "true"))?;
        assert!(cleared.source_warning().is_none());
        assert!(cleared.distribution_warning(true)?.is_none());
        assert!(cleared.distribution_warning(false)?.is_some());
        Ok(())
    }

    #[test]
    fn source_review_is_independent_of_archive_approval() -> Result<()> {
        let rules = r#"
            [[asset]]
            id = "source"
            scope = "source"
            patterns = ["crates/**/*.rs"]
            objects = { "pictures" = "abc", "data.json" = "def" }
            provenance = "fixture"
            license = "MIT"
            redistribution = "with attribution"
            approved = true
        "#;
        let inventory = Inventory::parse(rules)?;
        let listed = "040000 tree abc\tpictures\0\
            100644 blob a\tpictures/test.png\0\
            100644 blob def\tdata.json\0\
            100644 blob b\tcrates/demo/src/lib.rs\0";
        assert_eq!(inventory.check_source(listed)?, 3);
        for change in [
            listed.replace("tree abc", "tree other"),
            listed.replace("blob def", "blob other"),
            listed.replace("data.json", "other.json"),
            format!("{listed}100644 blob c\tpictures-old/test.png\0"),
            format!("{listed}100644 blob d\tcrates/demo/private.bin\0"),
            format!("{listed}120000 blob e\tcrates/demo/link.rs\0"),
        ] {
            assert!(inventory.check_source(&change).is_err());
        }
        let blocked = Inventory::parse(&rules.replace("approved = true", "approved = false"))?;
        assert!(blocked.check_source(listed).is_err());
        Ok(())
    }

    #[test]
    fn patterns_stay_within_segments() {
        assert!(matches("studio-*.js", "studio-abc.js"));
        assert!(!matches("studio-*.js", "studio-abc.json"));
        assert!(!matches("studio-*.js", "nested/studio-abc.js"));
        assert!(matches("licenses/**", "licenses/a/b"));
        assert!(!matches("licenses/**", "licensesx/a"));
        assert!(matches("systemd/*", "systemd/atoll.service"));
    }
}
