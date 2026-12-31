use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{self, Read},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

use rustix::fs::{Dir, Mode, OFlags, open, openat};
use semver::Version;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    Kind, Manifest, Problem, Resolution,
    bundle::{MAX_BYTES, MAX_ENTRIES},
    documents::validate,
    manifest::{self, FORMAT},
    path,
    recipe::Recipe,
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

/// Checked descriptions without an executable or a lock. A draft can
/// never satisfy a dependency in an installation.
#[derive(Debug)]
pub struct Draft {
    /// Declared contributions and inputs.
    pub manifest: Manifest,
    /// Descriptions with checked bindings.
    pub documents: crate::Documents,
}

/// An offline check, with no grant or activation implied.
#[derive(Debug)]
pub struct Checked {
    /// Validated declarations and descriptions.
    pub draft: Draft,
    /// Exact bytes the caller must pin or recheck before use.
    pub lock: Lock,
    /// Startup order and provider selection.
    pub resolution: Resolution,
}

impl std::ops::Deref for Checked {
    type Target = Draft;
    fn deref(&self) -> &Draft {
        &self.draft
    }
}

/// Check a standalone folder. A supplied part.lock must match the complete
/// file set. No code runs and no lock is written.
pub fn check(folder: &Path) -> Result<Checked, Vec<Problem>> {
    check_with(folder, &[])
}

/// Check a folder against a proposed set of previously checked parts.
/// Only direct dependencies supply names. No network lookup is performed.
pub fn check_with(folder: &Path, dependencies: &[Checked]) -> Result<Checked, Vec<Problem>> {
    let drafts: Vec<_> = dependencies.iter().map(|d| &d.draft).collect();
    inspect(folder, &drafts, Some(dependencies))
}

/// Validate descriptions before building a component. Only absent service
/// and game binaries may be omitted. This result is unsuitable for installation.
pub fn check_draft(folder: &Path, dependencies: &[Draft]) -> Result<Draft, Vec<Problem>> {
    let drafts: Vec<_> = dependencies.iter().collect();
    inspect(folder, &drafts, None).map(|p| p.draft)
}

/// Check local prerequisites in dependency order. A caller can supply
/// folders in any order. The root is always checked against the entire set.
pub fn check_set(root: &Path, other: &[PathBuf]) -> Result<Checked, Vec<Problem>> {
    if other.is_empty() {
        return check(root);
    }
    if other.len() >= 256 {
        return Err(vec![Problem::manifest(
            1,
            "Use at most 256 parts in one installation",
        )]);
    }
    let mut manifests = Vec::new();
    let mut paths = BTreeMap::new();
    let mut errors = crate::Problems::default();
    for dir in other {
        match read_header(dir) {
            Ok(manifest) => {
                paths.insert(manifest.id.clone(), dir);
                manifests.push(manifest);
            }
            Err(problems) => errors.extend(problems),
        }
    }
    if !errors.is_empty() {
        return Err(errors.finish());
    }
    let mut checked = Vec::new();
    for id in crate::resolve(&manifests)?.order {
        let path = paths
            .get(&id)
            .ok_or_else(|| vec![Problem::manifest(1, format!("Supply the folder for {id}"))])?;
        let dep = check_with(path, &checked)?;
        if dep.manifest.id != id {
            return Err(vec![Problem::manifest(
                1,
                format!("The folder for {id} changed during the check"),
            )]);
        }
        checked.push(dep);
    }
    check_with(root, &checked)
}

pub(super) fn read_header(dir: &Path) -> Result<Manifest, Vec<Problem>> {
    let read = || -> io::Result<String> {
        let folder = open_folder(dir)?;
        let file = File::from(openat(&folder, "part.toml", FLAGS, Mode::empty())?);
        let meta = file.metadata()?;
        if !meta.is_file() || std::os::unix::fs::MetadataExt::nlink(&meta) != 1 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut text = String::new();
        file.take(manifest::MAX_MANIFEST as u64 + 1)
            .read_to_string(&mut text)?;
        Ok(text)
    };
    let text = read().map_err(|_| {
        vec![Problem::manifest(
            1,
            "Use a readable part.toml in each dependency folder",
        )]
    })?;
    crate::parse(&text)
}

fn inspect(
    folder: &Path,
    dependencies: &[&Draft],
    verified: Option<&[Checked]>,
) -> Result<Checked, Vec<Problem>> {
    let recipes = BTreeMap::new();
    inspect_scan(scan(folder)?, dependencies, verified, None, &[], &recipes)
}

/// Capture a terminal upload with the same no-follow and size checks as a
/// local inspection. Validation against the network happens on the host.
pub fn read_folder(folder: &Path) -> Result<BTreeMap<String, Vec<u8>>, Vec<Problem>> {
    let (mut scan, complete) = scan(folder)?;
    if !complete {
        scan.errors.push(Problem::new(
            ".",
            1,
            "Could not read all files in this folder",
        ));
    }
    if !scan.errors.is_empty() {
        return Err(scan.errors.finish());
    }
    Ok(scan.files)
}

/// Check bytes from an upload or the blob store. Operator choices are
/// validated as extra bindings, independently of the signed-off file pins.
/// `recipes` holds the operator's own version of a recipe by its ID. It takes
/// the place of the supplied document, while the lock still names the latter.
pub fn check_files(
    files: BTreeMap<String, Vec<u8>>,
    checked: &[Checked],
    choices: &[crate::Replacement],
    recipes: &BTreeMap<String, Value>,
) -> Result<Checked, Vec<Problem>> {
    crate::bundle::validate(&files).map_err(|e| vec![e])?;
    let drafts = checked.iter().map(|p| &p.draft).collect::<Vec<_>>();
    let scan = Scan {
        files,
        ..Scan::default()
    };
    let scan = (scan, true);
    inspect_scan(scan, &drafts, Some(checked), None, choices, recipes)
}

pub(super) fn capture(
    folder: &Path,
    checked: &[Checked],
    blobs: &mut BTreeMap<String, Vec<u8>>,
) -> Result<Checked, Vec<Problem>> {
    let drafts = checked.iter().map(|p| &p.draft).collect::<Vec<_>>();
    let recipes = BTreeMap::new();
    let scan = scan(folder)?;
    inspect_scan(scan, &drafts, Some(checked), Some(blobs), &[], &recipes)
}

/// Check what runs. The supplied bytes only serve the lock from here on.
fn edit(
    part: &Manifest,
    files: &mut BTreeMap<String, Vec<u8>>,
    recipes: &BTreeMap<String, Value>,
    errors: &mut crate::Problems,
) {
    for (id, document) in recipes {
        let supplied = part
            .provide
            .iter()
            .find(|(_, item)| item.id == *id && matches!(item.kind, Kind::Recipe {}))
            .and_then(|(_, item)| Some((&item.file, files.get(&item.file)?)));
        let Some((file, bytes)) = supplied else {
            errors.push(Problem::manifest(
                1,
                format!("Recipe {id} is missing. Use its original before updating"),
            ));
            continue;
        };
        // An unreadable file is reported with its line below.
        let Ok(supplied) = serde_json::from_slice::<Recipe>(bytes) else {
            continue;
        };
        let own = Recipe::deserialize(document).ok();
        if let Ok(bytes) = serde_json::to_vec(document)
            && own.is_some_and(|own| supplied.same_contract(&own))
        {
            files.insert(file.clone(), bytes);
        } else {
            errors.push(Problem::new(
                file,
                1,
                format!(
                    "Change only the steps and connections of {id}. Its start, inputs and outputs belong to the part"
                ),
            ));
        }
    }
}

fn scan(folder: &Path) -> Result<(Scan, bool), Vec<Problem>> {
    let mut scan = Scan::default();
    let dir = open_folder(folder).map_err(|_| {
        vec![Problem::new(
            ".",
            1,
            "Open a readable part folder, without a link",
        )]
    })?;
    let complete = scan.walk(&dir, "").is_ok();
    Ok((scan, complete))
}

fn inspect_scan(
    (mut scan, complete): (Scan, bool),
    dependencies: &[&Draft],
    verified: Option<&[Checked]>,
    capture: Option<&mut BTreeMap<String, Vec<u8>>>,
    choices: &[crate::Replacement],
    recipes: &BTreeMap<String, Value>,
) -> Result<Checked, Vec<Problem>> {
    // Apply the installation bound before traversing dependency documents.
    if dependencies.len() >= 256 {
        return Err(vec![Problem::manifest(
            1,
            "Use at most 256 parts in one installation",
        )]);
    }
    if !complete {
        scan.errors.push(Problem::new(
            ".",
            1,
            "Could not read all files in this folder",
        ));
    }
    let Scan {
        mut files,
        mut errors,
        rejected,
        entries,
        ..
    } = scan;
    let manifest = match files.get("part.toml") {
        None if !complete || entries > MAX_ENTRIES || rejected.contains("part.toml") => None,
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
    let Some(mut part) = manifest else {
        return Err(errors.finish());
    };
    if choices.len() + part.replace.len() > 64 {
        return Err(vec![Problem::manifest(
            1,
            "Use at most 64 replacements per part",
        )]);
    }
    part.replace
        .extend(choices.iter().cloned().map(|choice| (1, choice)));
    let digests = files
        .iter()
        .filter(|(p, _)| *p != "part.lock")
        .map(|(p, b)| (p.clone(), blake3::hash(b).to_hex().to_string()))
        .collect();
    edit(&part, &mut files, recipes, &mut errors);
    let documents = validate::documents(
        &part,
        &files,
        &rejected,
        dependencies,
        verified.is_none(),
        &mut errors,
    );
    let mut lock = Lock {
        format: FORMAT,
        id: part.id.clone(),
        version: part.version.clone(),
        dependencies: BTreeMap::new(),
        files: digests,
    };
    if let Some(set) = verified {
        verify_pins(&part, &mut lock, set, &mut errors);
    }
    if verified.is_some()
        && let Some(data) = files.get("part.lock")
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
            .filter(|p| !lock.files.contains_key(*p) && !rejected.contains(*p))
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
            if let Some(blobs) = capture {
                for (file, bytes) in files {
                    if let Some(digest) = lock.files.get(&file) {
                        blobs.insert(digest.clone(), bytes);
                    }
                }
            }
            return Ok(Checked {
                draft: Draft {
                    manifest: part,
                    documents,
                },
                lock,
                resolution,
            });
        }
        Err(problems) => errors.extend(problems),
        _ => {}
    }
    Err(errors.finish())
}

// Two independently checked branches may have used different bytes for the
// same release. Recheck every edge against the one set about to be installed.
fn verify_pins(
    part: &Manifest,
    lock: &mut Lock,
    dependencies: &[Checked],
    errors: &mut crate::Problems,
) {
    let mut available = BTreeMap::new();
    for dep in dependencies {
        add_provider(&mut available, &dep.manifest, &dep.lock, errors);
    }
    let pins = |manifest: &Manifest, providers: &BTreeMap<String, Pin>| {
        manifest
            .require
            .iter()
            .filter_map(|(_, requirement)| {
                let mut pin = providers.get(&requirement.id)?.clone();
                pin.git.clone_from(&requirement.git);
                Some((requirement.id.clone(), pin))
            })
            .collect()
    };
    lock.dependencies = pins(part, &available);
    // A previous consumer may itself depend on this folder or the
    // contract it fulfils. Its earlier lock must still describe that edge.
    add_provider(&mut available, part, lock, errors);
    for dep in dependencies {
        if dep.lock.dependencies != pins(&dep.manifest, &available) {
            errors.push(Problem::new(
                &format!("{}/part.lock", dep.lock.id),
                1,
                "This part was checked with different dependencies. Check it again with this set",
            ));
        }
    }
}

fn add_provider(
    available: &mut BTreeMap<String, Pin>,
    manifest: &Manifest,
    lock: &Lock,
    errors: &mut crate::Problems,
) {
    let Ok(encoded) = serde_json::to_vec(lock) else {
        errors.push(Problem::new(
            &format!("{}/part.lock", lock.id),
            1,
            "Could not encode the dependency lock",
        ));
        return;
    };
    let pin = Pin {
        provider: lock.id.clone(),
        version: lock.version.clone(),
        git: None,
        digest: blake3::hash(&encoded).to_hex().to_string(),
    };
    if let Some(alias) = &manifest.stands_in {
        available.insert(alias.id.clone(), pin.clone());
    }
    available.insert(lock.id.clone(), pin);
}

// NOFOLLOW protects only the final component of one open. Pin each directory
// before looking up the next, including parents in the caller's input path.
fn open_folder(folder: &Path) -> io::Result<File> {
    use std::path::Component;

    if folder.as_os_str().is_empty() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // On Linux an ancestor only needs search permission.
    #[cfg(target_os = "linux")]
    let parents = OFlags::PATH | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::DIRECTORY;
    #[cfg(not(target_os = "linux"))]
    let parents = FLAGS | OFlags::DIRECTORY;
    let start = if folder.is_absolute() { "/" } else { "." };
    let mut dir = open(start, parents, Mode::empty())?;
    for part in folder.components() {
        if matches!(part, Component::Normal(_) | Component::ParentDir) {
            dir = openat(&dir, part.as_os_str(), parents, Mode::empty())?;
        }
    }
    Ok(openat(&dir, ".", FLAGS | OFlags::DIRECTORY, Mode::empty())?.into())
}

// Directory-relative opens also protect the read if a link replaces an entry
// between enumeration and open. A FIFO cannot make the checker wait.
const FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK);
// Limit disk reads, retained bytes and directory fan-out for one check.
// 32 MiB fits the asset upload ceiling. The lock allows 1 KiB per entry.

#[derive(Default)]
struct Scan {
    files: BTreeMap<String, Vec<u8>>,
    // Keep an unreadable or oversized file distinct from an absent one.
    rejected: BTreeSet<String>,
    errors: crate::Problems,
    names: BTreeSet<String>,
    entries: usize,
    bytes: u64,
}

impl Scan {
    fn reject(&mut self, file: String, message: &str) {
        self.errors
            .push(Problem::new(&file.escape_default().to_string(), 1, message));
        self.rejected.insert(file);
    }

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
                self.reject(
                    file,
                    "Choose a unique portable name within 12 levels and 240 bytes",
                );
                continue;
            }
            let Ok(opened) = openat(dir, name, FLAGS, Mode::empty()) else {
                self.reject(file, "Use a readable file or folder without a link");
                continue;
            };
            let opened = File::from(opened);
            let meta = opened.metadata()?;
            if matches!(file.as_str(), "part.toml" | "part.lock") && !meta.is_file() {
                self.reject(file, "Use a regular file at this reserved path");
            } else if meta.is_dir() {
                self.walk(&opened, &format!("{file}/"))?;
            } else if !meta.is_file() {
                self.reject(file, "Use a regular file");
            } else if meta.nlink() != 1 {
                self.reject(file, "Use a file with no hard links");
            } else {
                let folder_limit = "Keep the folder within 32 MiB";
                let (max_size, reason) = match file.as_str() {
                    "part.toml" => (
                        manifest::MAX_MANIFEST as u64,
                        "Keep part.toml within 64 KiB",
                    ),
                    "part.lock" => (1024 * 1024, "Keep part.lock within 1 MiB"),
                    _ => (MAX_BYTES, folder_limit),
                };
                let limit = max_size.min(MAX_BYTES - self.bytes);
                let mut bytes = vec![];
                opened.take(limit + 1).read_to_end(&mut bytes)?;
                self.bytes = (self.bytes + bytes.len() as u64).min(MAX_BYTES);
                if bytes.len() as u64 > limit {
                    self.reject(
                        file,
                        if limit < max_size {
                            folder_limit
                        } else {
                            reason
                        },
                    );
                    continue;
                }
                self.files.insert(file, bytes);
            }
        }
        Ok(())
    }
}
