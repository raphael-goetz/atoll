use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{self, Read},
    path::Path,
};

use rustix::fs::{Dir, Mode, OFlags, open, openat};
use semver::Version;
use serde::{Deserialize, Serialize};

use crate::{
    Manifest, Problem, Resolution,
    documents::validate,
    manifest::{self, FORMAT},
    path,
    resolve::for_parts,
};

/// Content lock of one folder. The installation keeps one per exact part,
/// alongside the resolved order and Git pins. The lock cannot hash itself.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Lock {
    /// Parts format.
    pub format: u32,
    /// Permanent part identity.
    pub id: String,
    /// Resolved part version.
    pub version: Version,
    /// Relative path to lowercase BLAKE3 of the original bytes.
    pub files: BTreeMap<String, String>,
    /// Direct pins. Each digest covers the dependency's own pins in turn.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dependencies: BTreeMap<String, Pin>,
}

/// One resolved requirement, including a Git commit when specified.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Pin {
    /// Actual provider, including when it stands in for another contract.
    pub provider: String,
    /// Exact version selected from the supplied set.
    pub version: Version,
    /// Public repository and full commit, or a local folder.
    pub git: Option<crate::Git>,
    /// BLAKE3 of the dependency lock encoded as compact JSON in field order.
    pub digest: String,
}

/// An offline check, with no grant or activation implied.
#[derive(Debug)]
pub struct Checked {
    /// Validated declarations.
    pub manifest: Manifest,
    /// Exact bytes the caller must pin or recheck before use.
    pub lock: Lock,
    /// Startup order and provider selection.
    pub resolution: Resolution,
    /// Validated descriptions for callers compiling a proposed set. Keep
    /// only the activation index resident after compilation.
    pub documents: crate::Documents,
}

/// Check a standalone folder. A supplied part.lock must match the complete
/// file set. No code runs and no lock is written.
pub fn check(folder: &Path) -> Result<Checked, Vec<Problem>> {
    inspect(folder, &[], None)
}

/// Check host operation names, risks and rights against a local registry as
/// well as the folder. Pass previously checked parts in dependency order.
/// Only direct dependencies contribute names to the folder being checked.
pub fn check_with(
    folder: &Path,
    dependencies: &[Checked],
    lookup: impl Fn(&str) -> Option<(crate::Risk, String)>,
) -> Result<Checked, Vec<Problem>> {
    inspect(folder, dependencies, Some(&lookup))
}

fn inspect(
    folder: &Path,
    dependencies: &[Checked],
    lookup: Option<&validate::Lookup<'_>>,
) -> Result<Checked, Vec<Problem>> {
    // Apply the installation bound before traversing dependency documents.
    if dependencies.len() >= 256 {
        return Err(vec![Problem::manifest(
            1,
            "Use at most 256 parts in one installation",
        )]);
    }
    let mut scan = Scan::default();
    let dir = open(folder, FLAGS | OFlags::DIRECTORY, Mode::empty()).map_err(|_| {
        vec![Problem::new(
            ".",
            1,
            "Open a readable part folder, without a link",
        )]
    })?;
    if scan.walk(&dir.into(), "").is_err() {
        scan.errors.push(Problem::new(
            ".",
            1,
            "Could not read all files in this folder",
        ));
    }
    let Scan {
        files, mut errors, ..
    } = scan;
    let manifest = match files.get("part.toml") {
        None => {
            errors.push(Problem::manifest(
                1,
                "Add part.toml at the top of the folder",
            ));
            None
        }
        Some(bytes) => match std::str::from_utf8(bytes) {
            Ok(text) => manifest::read(text, &mut errors),
            Err(_) => {
                errors.push(Problem::manifest(1, "Save part.toml as UTF-8"));
                None
            }
        },
    };
    let Some(part) = manifest else {
        return Err(errors);
    };
    let documents = validate::documents(&part, &files, dependencies, lookup, &mut errors);
    let pins = verify_pins(&part, dependencies, &mut errors);
    let lock = Lock {
        format: FORMAT,
        id: part.id.clone(),
        version: part.version.clone(),
        dependencies: pins,
        files: files
            .iter()
            .filter(|(p, _)| *p != "part.lock")
            .map(|(p, b)| (p.clone(), blake3::hash(b).to_hex().to_string()))
            .collect(),
    };
    if let Some(data) = files.get("part.lock")
        && let Some(previous) = validate::json::<Lock>("part.lock", data, &mut errors)
    {
        if previous.format != lock.format
            || previous.id != lock.id
            || previous.version != lock.version
        {
            errors.push(Problem::new(
                "part.lock",
                1,
                "Use the lock for this part and version",
            ));
        }
        if previous.dependencies != lock.dependencies {
            errors.push(Problem::new(
                "part.lock",
                1,
                "A dependency changed. Check its version, source and file digests",
            ));
        }
        for (file, digest) in &lock.files {
            if previous.files.get(file) != Some(digest) {
                errors.push(Problem::new(
                    file,
                    1,
                    "File is new or changed since part.lock. Check its contents",
                ));
            }
        }
        for file in previous
            .files
            .keys()
            .filter(|p| !lock.files.contains_key(*p))
        {
            errors.push(Problem::new(
                "part.lock",
                1,
                format!("Restore the missing file {file}"),
            ));
        }
    }
    let mut manifests: Vec<_> = dependencies.iter().map(|d| &d.manifest).collect();
    manifests.push(&part);
    match for_parts(&manifests) {
        Ok(resolution) if errors.is_empty() => {
            return Ok(Checked {
                manifest: part,
                lock,
                resolution,
                documents,
            });
        }
        Err(problems) => errors.extend(problems),
        _ => {}
    }
    errors.sort();
    Err(errors)
}

// Two independently checked branches may have used different bytes for the
// same release. Recheck every edge against the one set about to be installed.
fn verify_pins(
    part: &Manifest,
    dependencies: &[Checked],
    errors: &mut Vec<Problem>,
) -> BTreeMap<String, Pin> {
    let mut available = BTreeMap::new();
    for dep in dependencies {
        match serde_json::to_vec(&dep.lock) {
            Ok(encoded) => {
                available.insert(
                    dep.lock.id.as_str(),
                    Pin {
                        provider: dep.lock.id.clone(),
                        version: dep.lock.version.clone(),
                        git: None,
                        digest: blake3::hash(&encoded).to_hex().to_string(),
                    },
                );
            }
            Err(_) => errors.push(Problem::new(
                &format!("{}/part.lock", dep.lock.id),
                1,
                "Could not encode the dependency lock",
            )),
        }
    }
    let pins = |manifest: &Manifest| {
        manifest
            .require
            .iter()
            .filter_map(|(_, requirement)| {
                let provider = dependencies
                    .iter()
                    .find(|d| {
                        d.manifest
                            .stands_in
                            .as_ref()
                            .is_some_and(|alias| alias.id == requirement.id)
                    })
                    .map_or(requirement.id.as_str(), |d| d.manifest.id.as_str());
                let mut pin = available.get(provider)?.clone();
                pin.git.clone_from(&requirement.git);
                Some((requirement.id.clone(), pin))
            })
            .collect()
    };
    for dep in dependencies {
        if dep.lock.dependencies != pins(&dep.manifest) {
            errors.push(Problem::new(
                &format!("{}/part.lock", dep.lock.id),
                1,
                "This part was checked with different dependencies. Check it again with this set",
            ));
        }
    }
    pins(part)
}

// Directory-relative opens also protect the read if a link replaces an entry
// between enumeration and open. A FIFO cannot make the checker wait.
const FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK);
// Limit disk reads, retained bytes and directory fan-out for one check.
// 32 MiB fits the asset upload ceiling. The lock allows 1 KiB per entry.
const MAX_BYTES: u64 = 32 * 1024 * 1024;
const MAX_ENTRIES: usize = 1024;

#[derive(Default)]
struct Scan {
    files: BTreeMap<String, Vec<u8>>,
    errors: Vec<Problem>,
    names: BTreeSet<String>,
    entries: usize,
    bytes: u64,
}

impl Scan {
    fn walk(&mut self, dir: &File, prefix: &str) -> io::Result<()> {
        for entry in Dir::read_from(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b"..")
                || (prefix.is_empty() && name.to_bytes() == b".git")
            {
                continue;
            }
            self.entries += 1;
            if self.entries > MAX_ENTRIES {
                if self.entries == MAX_ENTRIES + 1 {
                    self.errors.push(Problem::new(
                        ".",
                        1,
                        "Use at most 1024 files and directories",
                    ));
                }
                break;
            }
            let Ok(name) = name.to_str() else {
                self.errors
                    .push(Problem::new(prefix, 1, "Use portable UTF-8 file names"));
                continue;
            };
            let file = format!("{prefix}{name}");
            if !path(&file) || !self.names.insert(file.to_ascii_lowercase()) {
                self.errors.push(Problem::new(
                    &file.escape_default().to_string(),
                    1,
                    "Choose a unique portable name within 12 levels and 240 bytes",
                ));
                continue;
            }
            let Ok(opened) = openat(dir, name, FLAGS, Mode::empty()) else {
                self.errors.push(Problem::new(
                    &file,
                    1,
                    "Use a readable file or folder without a link",
                ));
                continue;
            };
            let opened = File::from(opened);
            let meta = opened.metadata()?;
            if meta.is_dir() {
                self.walk(&opened, &format!("{file}/"))?;
            } else if !meta.is_file() {
                self.errors
                    .push(Problem::new(&file, 1, "Use a regular file"));
            } else {
                let limit = match file.as_str() {
                    "part.toml" => manifest::MAX_MANIFEST as u64,
                    "part.lock" => 1024 * 1024,
                    _ => MAX_BYTES,
                }
                .min(MAX_BYTES - self.bytes);
                let mut bytes = vec![];
                opened.take(limit + 1).read_to_end(&mut bytes)?;
                self.bytes = (self.bytes + bytes.len() as u64).min(MAX_BYTES);
                if bytes.len() as u64 > limit {
                    self.errors.push(Problem::new(
                        &file, 1,
                        "Keep the folder within 32 MiB, part.toml within 64 KiB and part.lock within 1 MiB",
                    ));
                    continue;
                }
                self.files.insert(file, bytes);
            }
        }
        Ok(())
    }
}
