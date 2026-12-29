//! The release asset inventory in `packaging/assets.toml` (PL-038).

use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Inventory {
    #[serde(default)]
    asset: Vec<Asset>,
    #[serde(default)]
    pub(crate) notice: Vec<Notice>,
}

/// A rule that admits matching archive or Studio bundle files.
#[derive(Debug, Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct Asset {
    pub(crate) id: String,
    pub(crate) scope: Scope,
    pub(crate) patterns: Vec<String>,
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
}

impl Inventory {
    pub(crate) fn load(root: &Path) -> Result<Self> {
        let path = root.join("packaging/assets.toml");
        let text = std::fs::read_to_string(&path).context("reading packaging/assets.toml")?;
        Self::parse(&text)
    }

    pub(crate) fn parse(text: &str) -> Result<Self> {
        let inventory: Self = toml::from_str(text).context("parsing packaging/assets.toml")?;
        for notice in &inventory.notice {
            if !notice.approved {
                bail!(
                    "notice {} is not approved; its material cannot be released",
                    notice.id
                );
            }
        }
        Ok(inventory)
    }

    /// Every archive and Studio rule, recorded in the manifest.
    pub(crate) fn assets(&self) -> &[Asset] {
        &self.asset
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
            let rule = self
                .asset
                .iter()
                .filter(|asset| asset.scope == scope)
                .find(|asset| asset.patterns.iter().any(|p| matches(p, file)));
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
/// matches the directory and everything below it.
fn matches(pattern: &str, path: &str) -> bool {
    if let Some(dir) = pattern.strip_suffix("/**") {
        return path == dir || path.starts_with(&format!("{dir}/"));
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
    fn open_game_data_review_blocks_distribution() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let error = Inventory::load(&root).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("notice pumpkin-game-data is not approved"),
            "{error}"
        );
    }

    #[test]
    fn the_repository_inventory_covers_the_layout_and_lists_open_reviews() -> Result<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        // Inspect coverage independently while the release loader refuses these notices.
        let inventory: Inventory = toml::from_str(include_str!("../../packaging/assets.toml"))?;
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
        for notice in &inventory.notice {
            assert!(root.join(&notice.source).exists(), "{}", notice.source);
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
        assert!(Inventory::parse(unapproved_notice).is_err());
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
