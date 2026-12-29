//! `cargo xtask dist`: release archives for the host with checksums, a
//! license bundle from the resolved dependency tree and a manifest.
//! See docs/guide/installation.md and packaging/README.md.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

#[path = "../../crates/atoll-game-sdk/tests/support/spdx.rs"]
mod spdx;

use crate::{
    games,
    inventory::{Inventory, Scope},
    studio, tarball, tokens,
};

/// Binaries shipped in every archive, with the Cargo features they need.
/// `atoll` is the single user-facing executable and also runs the game
/// servers it supervises. `atoll-proxy` is the optional standalone proxy for
/// split deployments.
const BINARIES: [(&str, &[&str]); 2] = [
    ("atoll", &["atoll/embed-studio", "atoll/embed-games"]),
    ("atoll-proxy", &[]),
];

/// Archive members copied verbatim from the repository.
const COPIED: [(&str, &str, bool); 9] = [
    ("COPYING", "LICENSE", false),
    ("README.md", "packaging/archive-readme.md", false),
    ("PATCHES.md", "vendor/PATCHES.md", false),
    (
        "systemd/atoll.service",
        "packaging/systemd/atoll.service",
        false,
    ),
    (
        "systemd/atoll-control.service",
        "packaging/systemd/atoll-control.service",
        false,
    ),
    (
        "systemd/atoll-node.service",
        "packaging/systemd/atoll-node.service",
        false,
    ),
    (
        "systemd/atoll-proxy.service",
        "packaging/systemd/atoll-proxy.service",
        false,
    ),
    (
        "systemd/atoll.sysusers",
        "packaging/systemd/atoll.sysusers",
        false,
    ),
    (
        "examples/proxy.toml",
        "crates/atoll-proxy/atoll.example.toml",
        false,
    ),
];

/// Environment templates copied to /etc/atoll during a systemd install
/// (docs/guide/installation.md).
const ENV_TEMPLATES: [&str; 3] = ["atoll.env", "control.env", "node.env"];

/// Licenses with a canonical text for crates that ship no license file.
/// GPL-3.0-only resolves to the archive's COPYING.
const CANONICAL: [&str; 2] = ["Apache-2.0", "MIT"];

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Options {
    release: bool,
    dry_run: bool,
    target: Option<String>,
    out: Option<PathBuf>,
    max_glibc: Option<(u32, u32)>,
}

pub(crate) fn parse(args: &[&str]) -> Result<Options> {
    let mut options = Options::default();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut value = || args.next().copied().context(format!("{arg} needs a value"));
        match *arg {
            "--release" => options.release = true,
            "--dry-run" => options.dry_run = true,
            "--target" => options.target = Some(value()?.to_owned()),
            "--out" => options.out = Some(PathBuf::from(value()?)),
            "--max-glibc" => options.max_glibc = Some(version_pair(value()?)?),
            other => bail!("unknown dist option {other}"),
        }
    }
    Ok(options)
}

fn version_pair(text: &str) -> Result<(u32, u32)> {
    let (major, minor) = text.split_once('.').context("use MAJOR.MINOR")?;
    Ok((major.parse()?, minor.parse()?))
}

/// The checkout used to build the binaries. A personal build can also
/// start from an unpacked source tree with no Git metadata.
struct Source {
    revision: String,
    date: String,
    timestamp: u64,
    dirty: bool,
}

impl Source {
    fn detect(root: &Path, release: bool) -> Result<Self> {
        if !release && !root.join(".git").exists() {
            return Ok(Self {
                revision: "unknown".into(),
                date: "unknown".into(),
                timestamp: 0,
                dirty: false,
            });
        }
        // An extracted archive inside another repository must never package
        // its parent's history or files as Atoll's corresponding source.
        ensure!(
            git(root, &["rev-parse", "--show-prefix"])
                .context(
                    "dist --release needs a clean Git checkout of Atoll at the release revision"
                )?
                .is_empty(),
            "dist must run from an Atoll checkout, not a subdirectory of another repository"
        );
        let revision = git(root, &["rev-parse", "HEAD"])?;
        let dirty = check_checkout(root, &revision, release)?;
        let date = git(root, &["log", "-1", "--format=%cs", &revision])?;
        let timestamp = git(root, &["log", "-1", "--format=%ct", &revision])?.parse()?;
        ensure!(
            revision.len() == 40 && revision.bytes().all(|b| b.is_ascii_hexdigit()),
            "unexpected revision {revision}"
        );
        Ok(Self {
            revision,
            date,
            timestamp,
            dirty,
        })
    }
}

fn check_checkout(root: &Path, revision: &str, release: bool) -> Result<bool> {
    let status = git(
        root,
        &[
            "status",
            "--porcelain=v1",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ],
    )?;
    checkout_state(
        revision,
        &git(root, &["rev-parse", "HEAD"])?,
        &status,
        release,
    )
}

fn checkout_state(revision: &str, head: &str, status: &str, release: bool) -> Result<bool> {
    let dirty = !status.is_empty() || revision != head;
    ensure!(
        !release || !dirty,
        "dist --release requires a clean, unchanged Git checkout. Review git status or use cargo xtask dist for your own machine"
    );
    Ok(dirty)
}

fn git(root: &Path, args: &[&str]) -> Result<String> {
    output(Command::new("git").arg("-C").arg(root).args(args))
}

/// Review exactly the committed source and rules, independently of a build.
pub(crate) fn source_inventory(root: &Path, revision: &str) -> Result<Inventory> {
    ensure!(
        revision == "HEAD"
            || (revision.len() == 40 && revision.bytes().all(|b| b.is_ascii_hexdigit())),
        "supply a full Git commit ID"
    );
    let commit = git(
        root,
        &["rev-parse", "--verify", &format!("{revision}^{{commit}}")],
    )?;
    let inventory = Inventory::parse(&git(
        root,
        &["show", &format!("{commit}:packaging/assets.toml")],
    )?)?;
    let listing = git(root, &["ls-tree", "-r", "-t", "-z", "--full-tree", &commit])?;
    let count = inventory.check_source(&listing)?;
    println!("Checked {count} source files at {commit}");
    Ok(inventory)
}

fn output(command: &mut Command) -> Result<String> {
    let result = command
        .stderr(Stdio::inherit())
        .output()
        .with_context(|| format!("running {command:?}"))?;
    ensure!(
        result.status.success(),
        "{command:?} exited with {}",
        result.status
    );
    Ok(String::from_utf8(result.stdout)?.trim().to_owned())
}

fn host_platform(root: &Path) -> Result<String> {
    output(Command::new(env!("CARGO")).arg("-vV").current_dir(root))?
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .map(str::to_owned)
        .context("Cargo did not report its host")
}

pub(crate) fn run(root: &Path, options: Options) -> Result<()> {
    // Cargo reports canonical manifest paths. Compare against the same form.
    let root = &fs::canonicalize(root)?;
    let mut source = Source::detect(root, options.release)?;
    let inventory = if options.release {
        source_inventory(root, &source.revision)?
    } else {
        Inventory::load(root)?
    };
    let warning = inventory.distribution_warning(options.release)?;
    if let Some(line) = &warning {
        eprintln!("{line}");
    }
    if options.dry_run {
        return Ok(());
    }
    let host = host_platform(root)?;
    let target = options.target.clone().unwrap_or_else(|| host.clone());
    let cross = target != host;
    let rustc = output(Command::new("rustc").arg("-V").current_dir(root))?;
    let version = workspace_version(root)?;
    tokens::run(&root.join("design"), true)?;
    studio::build(root)?;
    let bundle = root.join("target/studio");
    let studio_files = names(&bundle)?;
    if options.release {
        inventory.admit(Scope::Studio, studio_files.iter().map(String::as_str))?;
    }
    let studio_assets: Vec<Value> = studio_files
        .iter()
        .map(|file| {
            let entry = inventory.entry(Scope::Studio, file).map(|asset| &asset.id);
            json!({"file": file, "asset": entry})
        })
        .collect();

    let games = crate::games::build(root)?;
    if options.release {
        let components = games
            .iter()
            .map(|game| game["file"].as_str().context("missing game file"))
            .collect::<Result<Vec<_>>>()?;
        inventory.admit(Scope::Game, components)?;
    }
    let (command, built) = build(root, cross.then_some(target.as_str()), &source)?;
    let name = format!("atoll-{version}-{target}");
    let mut files = Files::default();
    for (binary, path) in &built {
        files.add(binary, fs::read(path)?, true)?;
    }
    for (path, from, executable) in COPIED {
        files.add(path, fs::read(root.join(from))?, executable)?;
    }
    for template in ENV_TEMPLATES {
        let from = root.join("packaging/systemd").join(template);
        files.add(&format!("systemd/{template}"), fs::read(from)?, false)?;
    }
    let copying = String::from_utf8(files.get("COPYING")?.to_vec())?;
    ensure!(
        copying.contains("GNU GENERAL PUBLIC LICENSE")
            && copying.contains("Version 3, 29 June 2007"),
        "COPYING must hold the GPL-3.0 text"
    );

    let dependencies = licenses(root, &host, &target, &inventory, &mut files)?;
    let lockfile = fs::read(root.join("Cargo.lock"))?;
    // Recheck after the slow builds, before recording the state in SOURCE.md.
    if source.revision != "unknown" {
        source.dirty |= check_checkout(root, &source.revision, options.release)?;
    }
    let sources = SourceDoc {
        version: &version,
        target: &target,
        source: &source,
        rustc: &rustc,
        command: &command,
        lockfile: &hex(&Sha256::digest(&lockfile)),
        warning: warning.as_deref(),
    };
    files.add("SOURCE.md", sources.render().into_bytes(), false)?;
    if options.release {
        inventory.admit(
            Scope::Archive,
            files.0.keys().map(String::as_str).chain(["manifest.json"]),
        )?;
    }

    let mut binaries = Vec::new();
    let mut glibc = None;
    for (binary, _) in &built {
        let data = files.get(binary)?;
        if target.contains("linux-gnu") {
            let floor = glibc_floor(data);
            if let (Some(found), Some(limit)) = (floor, options.max_glibc) {
                ensure!(
                    found <= limit,
                    "{binary} needs glibc {}.{}, above the documented {}.{}",
                    found.0,
                    found.1,
                    limit.0,
                    limit.1
                );
            }
            glibc = glibc.max(floor);
        }
        binaries.push(json!({
            "path": binary,
            "package": binary,
            "license": "GPL-3.0-only",
            "license_file": "COPYING",
            "size": data.len(),
            "sha256": hex(&Sha256::digest(data)),
        }));
    }
    let listed: Vec<Value> = files
        .0
        .iter()
        .map(|(path, (data, _))| {
            json!({"path": path, "size": data.len(), "sha256": hex(&Sha256::digest(data))})
        })
        .collect();
    let notices: Vec<Value> = inventory
        .notice
        .iter()
        .map(|n| serde_json::to_value(n).unwrap_or(Value::Null))
        .collect();
    let manifest = json!({
        "schema": 1,
        "name": name,
        "version": version,
        "target": target,
        "source": {
            "revision": source.revision,
            "dirty": source.dirty,
            "commit_date": source.date,
            "lockfile_sha256": sources.lockfile,
            "archive": options.release.then(|| format!("atoll-{version}-source.tar.gz")),
        },
        "build": {
            "command": command,
            "profile": "release",
            "rustc": rustc,
        },
        "requirements": {
            "glibc": glibc.map(|(major, minor)| format!("{major}.{minor}")),
        },
        "binaries": binaries,
        "files": listed,
        "embedded": {"studio": studio_assets, "games": games, "notices": notices},
        "inventory": inventory.assets(),
        "dependencies": dependencies,
        "distribution": if options.release { "release" } else { "personal" },
        "licensing": if options.release { "final" } else { "personal" },
    });
    files.add(
        "manifest.json",
        serde_json::to_vec_pretty(&manifest)?,
        false,
    )?;

    let out = options.out.unwrap_or_else(|| root.join("target/dist"));
    fs::create_dir_all(&out)?;
    let stage = tempfile::tempdir_in(&out)?;
    let staged = stage.path().join(&name);
    files.write(&staged)?;
    if !cross {
        smoke(&staged, &version, &source)?;
    }
    let archive = stage.path().join(format!("{name}.tar.gz"));
    let entries = files.entries(&name);
    tarball::write(fs::File::create(&archive)?, &entries, source.timestamp)?;
    let bytes = fs::read(&archive)?;
    verify(&bytes, &entries)?;
    checksum(&archive, &bytes)?;

    let mut archives = Vec::new();
    if options.release {
        // Never pair locally edited binaries with the unmodified commit.
        let source_archive = stage.path().join(format!("atoll-{version}-source.tar.gz"));
        let prefix = format!("--prefix=atoll-{version}-source/");
        git(
            root,
            &[
                "archive",
                "--format=tar.gz",
                &prefix,
                "-o",
                &source_archive.to_string_lossy(),
                &source.revision,
            ],
        )?;
        checksum(&source_archive, &fs::read(&source_archive)?)?;
        archives.push(source_archive);
    }
    archives.push(archive);
    // Finish all archives and their checksums before publishing any file.
    publish(&out, archives)
}

fn publish(out: &Path, archives: Vec<PathBuf>) -> Result<()> {
    let owner = fs::File::open(out)?;
    owner
        .try_lock()
        .context("Cannot lock the distribution directory for publication")?;
    for path in archives {
        let dest = out.join(path.file_name().context("missing archive name")?);
        fs::rename(&path, &dest)?;
        fs::rename(
            path.with_added_extension("sha256"),
            dest.with_added_extension("sha256"),
        )?;
        println!("Built {}", dest.display());
    }
    Ok(())
}

fn workspace_version(root: &Path) -> Result<String> {
    let manifest: toml::Table = fs::read_to_string(root.join("Cargo.toml"))?.parse()?;
    manifest
        .get("workspace")
        .and_then(|w| w.get("package"))
        .and_then(|p| p.get("version"))
        .and_then(toml::Value::as_str)
        .map(str::to_owned)
        .context("missing workspace.package.version")
}

fn names(dir: &Path) -> Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let entry = entry?;
        ensure!(
            entry.file_type()?.is_file(),
            "unexpected directory in the Studio bundle"
        );
        names.push(
            entry
                .file_name()
                .into_string()
                .map_err(|_| anyhow::anyhow!("non-UTF-8 name"))?,
        );
    }
    names.sort();
    Ok(names)
}

/// Build the release binaries with the source revision compiled in.
fn build(
    root: &Path,
    target: Option<&str>,
    source: &Source,
) -> Result<(String, Vec<(String, PathBuf)>)> {
    let mut args = vec!["build", "--locked", "--release"];
    for (binary, _) in BINARIES {
        args.extend(["-p", binary]);
    }
    let features: Vec<&str> = BINARIES
        .iter()
        .flat_map(|(_, f)| f.iter().copied())
        .collect();
    let features = features.join(",");
    if !features.is_empty() {
        args.extend(["--features", features.as_str()]);
    }
    if let Some(target) = target {
        args.extend(["--target", target]);
    }
    let command = format!("cargo {}", args.join(" "));
    let result = Command::new(env!("CARGO"))
        .args(&args)
        .arg("--message-format=json-render-diagnostics")
        .env("ATOLL_BUILD_REVISION", &source.revision)
        .env("ATOLL_BUILD_DATE", &source.date)
        .current_dir(root)
        .stderr(Stdio::inherit())
        .output()
        .context("building the release binaries")?;
    ensure!(
        result.status.success(),
        "release build exited with {}",
        result.status
    );
    let mut built = BTreeMap::new();
    for line in result
        .stdout
        .split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
    {
        let message: Value = serde_json::from_slice(line)?;
        if message["reason"] == "compiler-artifact"
            && let Some(name) = message["target"]["name"].as_str()
            && BINARIES.iter().any(|(binary, _)| *binary == name)
            && let Some(path) = message["executable"].as_str()
        {
            built.insert(name.to_owned(), PathBuf::from(path));
        }
    }
    ensure!(
        built.len() == BINARIES.len(),
        "Cargo did not report every release binary"
    );
    Ok((command, built.into_iter().collect()))
}

/// Archive members keyed by path, with their executable bit.
#[derive(Default)]
struct Files(BTreeMap<String, (Vec<u8>, bool)>);

impl Files {
    fn add(&mut self, path: &str, data: Vec<u8>, executable: bool) -> Result<()> {
        ensure!(
            self.0.insert(path.to_owned(), (data, executable)).is_none(),
            "duplicate archive member {path}"
        );
        Ok(())
    }

    fn get(&self, path: &str) -> Result<&[u8]> {
        Ok(&self.0.get(path).context(format!("missing {path}"))?.0)
    }

    fn write(&self, dir: &Path) -> Result<()> {
        for (path, (data, executable)) in &self.0 {
            let file = dir.join(path);
            fs::create_dir_all(file.parent().context("archive member without parent")?)?;
            fs::write(&file, data)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = if *executable { 0o755 } else { 0o644 };
                fs::set_permissions(&file, fs::Permissions::from_mode(mode))?;
            }
        }
        Ok(())
    }

    /// Directories first in path order, then each file after its parent.
    fn entries(&self, top: &str) -> Vec<tarball::Entry<'_>> {
        let mut dirs = BTreeSet::from([top.to_owned()]);
        for path in self.0.keys() {
            let mut parent = Path::new(path).parent();
            while let Some(dir) = parent.filter(|d| !d.as_os_str().is_empty()) {
                dirs.insert(format!("{top}/{}", dir.to_string_lossy()));
                parent = dir.parent();
            }
        }
        let mut entries: Vec<_> = dirs
            .into_iter()
            .map(|path| tarball::Entry {
                path,
                data: None,
                executable: false,
            })
            .collect();
        entries.extend(
            self.0
                .iter()
                .map(|(path, (data, executable))| tarball::Entry {
                    path: format!("{top}/{path}"),
                    data: Some(data.as_slice()),
                    executable: *executable,
                }),
        );
        entries
    }
}

/// Run each staged binary once to prove the archive works on this host.
fn smoke(dir: &Path, version: &str, source: &Source) -> Result<()> {
    for (binary, _) in BINARIES {
        let text = output(
            Command::new(dir.join(binary))
                .arg("--version")
                .env_remove("ATOLL_RUNTIME_LINK"),
        )?;
        ensure!(
            text.starts_with(&format!("{binary} {version}")),
            "unexpected {binary} --version output: {text}"
        );
        if binary == "atoll" {
            ensure!(
                text.contains(&source.revision) && text.contains("studio    embedded"),
                "atoll --version lacks the build metadata: {text}"
            );
        }
        println!("{}", text.lines().next().unwrap_or_default());
    }
    Ok(())
}

fn verify(archive: &[u8], entries: &[tarball::Entry<'_>]) -> Result<()> {
    let mut tar = Vec::new();
    flate2::read::GzDecoder::new(archive).read_to_end(&mut tar)?;
    let listed = tarball::list(&tar)?;
    ensure!(listed.len() == entries.len(), "archive lost members");
    for (member, expected) in listed.iter().zip(entries) {
        ensure!(
            member == expected,
            "archive member {} does not match the staged file",
            expected.path
        );
    }
    Ok(())
}

/// Write `<file>.sha256` in the format `sha256sum -c` and `shasum -a 256 -c` read.
fn checksum(file: &Path, bytes: &[u8]) -> Result<()> {
    let digest = hex(&Sha256::digest(bytes));
    let name = file.file_name().context("archive name")?.to_string_lossy();
    let mut path = file.as_os_str().to_owned();
    path.push(".sha256");
    fs::write(path, format!("{digest}  {name}\n"))?;
    Ok(())
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The highest `GLIBC_x.y` symbol version a Linux binary references, which is
/// the oldest glibc it can run on.
fn glibc_floor(binary: &[u8]) -> Option<(u32, u32)> {
    let needle = b"GLIBC_";
    let mut best = None;
    let mut rest = binary;
    while let Some(index) = rest.windows(needle.len()).position(|w| w == needle) {
        let tail = &rest[index + needle.len()..];
        let text: String = tail
            .iter()
            .take(12)
            .take_while(|b| b.is_ascii_digit() || **b == b'.')
            .map(|b| char::from(*b))
            .collect();
        let mut parts = text.split('.').map(str::parse::<u32>);
        if let (Some(Ok(major)), Some(Ok(minor))) = (parts.next(), parts.next()) {
            best = best.max(Some((major, minor)));
        }
        rest = tail;
    }
    best
}

/// One resolved package from `cargo metadata`.
struct Package {
    license: Option<String>,
    license_file: Option<PathBuf>,
    directory: PathBuf,
    source: Option<String>,
}

/// Build the license bundle and return the dependency list for the manifest.
fn licenses(
    root: &Path,
    host: &str,
    target: &str,
    inventory: &Inventory,
    files: &mut Files,
) -> Result<Vec<Value>> {
    let mut used: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
    // Cargo cannot see through the include_bytes! boundary. Query each build
    // for its own platform. Examples can also use the SDK's dev dependencies.
    let native = BINARIES.map(|(package, features)| (package, features, target));
    for (package, features, platform) in native.into_iter().chain([
        ("atoll-studio", &[][..], studio::TARGET),
        ("atoll-game-sdk", &[][..], games::TARGET),
    ]) {
        let (edges, consumers) = if package == "atoll-game-sdk" {
            (
                "normal,build,dev",
                games::TEMPLATES.map(|name| format!("{name}.wasm")).to_vec(),
            )
        } else {
            ("normal,build", vec![package.to_owned()])
        };
        let mut command = Command::new(env!("CARGO"));
        command
            .args([
                "tree", "--locked", "-p", package, "-e", edges, "--target", platform,
            ])
            .args(["--prefix", "none", "--format", "{p}"])
            .current_dir(root);
        if !features.is_empty() {
            let joined = features.join(",");
            command.args(["--features", joined.as_str()]);
        }
        for (name, version) in tree(&output(&mut command)?)? {
            used.entry((name, version))
                .or_default()
                .extend(consumers.iter().cloned());
        }
    }
    // Build scripts and procedural macros use host libraries even when the
    // release target is different.
    let metadata: Value = serde_json::from_str(&output(
        Command::new(env!("CARGO"))
            .args([
                "metadata",
                "--locked",
                "--format-version",
                "1",
                "--filter-platform",
                host,
                "--filter-platform",
                target,
                "--filter-platform",
                studio::TARGET,
                "--filter-platform",
                games::TARGET,
            ])
            .current_dir(root),
    )?)?;
    let mut packages = BTreeMap::new();
    for package in metadata["packages"]
        .as_array()
        .context("metadata packages")?
    {
        let field = |name: &str| package[name].as_str().map(str::to_owned);
        let manifest = PathBuf::from(field("manifest_path").context("manifest path")?);
        let directory = manifest.parent().context("manifest directory")?.to_owned();
        let key = (
            field("name").context("package name")?,
            field("version").context("package version")?,
        );
        packages.insert(
            key,
            Package {
                license: field("license"),
                license_file: field("license_file").map(|f| directory.join(f)),
                directory,
                source: field("source"),
            },
        );
    }
    let checksums = lock_checksums(&fs::read_to_string(root.join("Cargo.lock"))?)?;

    for id in CANONICAL {
        let text = fs::read(root.join(format!("packaging/licenses/{id}.txt")))?;
        ensure!(!text.is_empty(), "empty canonical license for {id}");
        files.add(&format!("licenses/canonical/{id}.txt"), text, false)?;
    }
    // Several Cranelift and Wasmtime subcrates omit the shared license.
    // Point them to the complete text from the same locked build.
    let llvm = used
        .keys()
        .find(|(name, _)| name == "wasmtime")
        .and_then(|key| packages.get(key).map(|package| (key, package)))
        .map(|((name, version), package)| -> Result<String> {
            let text = fs::read(package.directory.join("LICENSE"))?;
            ensure!(
                hex(&Sha256::digest(text))
                    == "268872b9816f90fd8e85db5a28d33f8150ebb8dd016653fb39ef1f94f2686bc5",
                "review the changed Wasmtime license and LLVM exception"
            );
            Ok(format!("crates/{name}-{version}/LICENSE"))
        })
        .transpose()?;
    for notice in &inventory.notice {
        let source = root.join(&notice.source);
        for (relative, data) in notice_files(&source)? {
            files.add(
                &format!("licenses/notices/{}/{relative}", notice.id),
                data,
                false,
            )?;
        }
    }

    let mut index = String::from(
        "# Crate licenses and notices\n\n\
         Resolved dependencies for the native binaries, embedded Studio and game components. \
         Game components share the SDK example dependency tree. \
         Paths are relative to this directory. `COPYING` is the GPL-3.0 text at the \
         archive root. Notices for embedded data and fonts are under `notices/`.\n\n",
    );
    index.push_str("| Crate | Version | License | Texts | Used by |\n|---|---|---|---|---|\n");
    let mut dependencies = Vec::new();
    let mut uncovered = Vec::new();
    for ((name, version), users) in &used {
        let package = packages
            .get(&(name.clone(), version.clone()))
            .with_context(|| format!("{name} {version} is missing from cargo metadata"))?;
        let expression = package.license.clone().unwrap_or_default();
        let mut texts = Vec::new();
        let shipped = shipped_licenses(package)?;
        let complete = if expression.is_empty() {
            package
                .license_file
                .as_ref()
                .is_some_and(|path| path.is_file())
        } else {
            license_coverage(&expression, &shipped, llvm.as_deref(), &mut texts)
        };
        for (file, data) in shipped {
            ensure!(!data.is_empty(), "empty {file} for {name} {version}");
            let path = format!("crates/{name}-{version}/{file}");
            files.add(&format!("licenses/{path}"), data, false)?;
            texts.push(path);
        }
        texts.sort();
        texts.dedup();
        if !complete || texts.is_empty() {
            uncovered.push(format!("{name} {version} ({expression})"));
        }
        let users: Vec<&str> = users.iter().map(String::as_str).collect();
        index.push_str(&format!(
            "| {name} | {version} | {} | {} | {} |\n",
            if expression.is_empty() {
                "see texts"
            } else {
                expression.as_str()
            },
            texts.join(", "),
            users.join(", ")
        ));
        let origin = match &package.source {
            Some(source) => source.clone(),
            None => format!(
                "path+{}",
                package
                    .directory
                    .strip_prefix(root)
                    .unwrap_or(Path::new(name))
                    .display()
            ),
        };
        dependencies.push(json!({
            "name": name,
            "version": version,
            "source": origin,
            "checksum": checksums.get(&(name.clone(), version.clone())),
            "license": package.license,
            "license_texts": texts.iter().map(|t| format!("licenses/{t}")).collect::<Vec<_>>(),
            "used_by": users,
        }));
    }
    ensure!(
        uncovered.is_empty(),
        "no complete license alternative for:\n  {}\nReview the required texts and attribution before packaging",
        uncovered.join("\n  ")
    );
    files.add("licenses/README.md", index.into_bytes(), false)?;
    Ok(dependencies)
}

/// Parse `cargo tree --prefix none --format {p}` lines into name and version.
fn tree(text: &str) -> Result<BTreeSet<(String, String)>> {
    let mut packages = BTreeSet::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let mut parts = line.split_whitespace();
        let (Some(name), Some(version)) = (parts.next(), parts.next()) else {
            bail!("unexpected cargo tree line: {line}");
        };
        let version = version.strip_prefix('v').context("cargo tree version")?;
        packages.insert((name.to_owned(), version.to_owned()));
    }
    ensure!(!packages.is_empty(), "cargo tree listed no packages");
    Ok(packages)
}

fn lock_checksums(lock: &str) -> Result<BTreeMap<(String, String), String>> {
    let table: toml::Table = lock.parse()?;
    let mut sums = BTreeMap::new();
    for package in table
        .get("package")
        .and_then(toml::Value::as_array)
        .context("Cargo.lock packages")?
    {
        let field = |name| package.get(name).and_then(toml::Value::as_str);
        if let (Some(name), Some(version), Some(sum)) =
            (field("name"), field("version"), field("checksum"))
        {
            sums.insert((name.to_owned(), version.to_owned()), sum.to_owned());
        }
    }
    Ok(sums)
}

fn is_license_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "license",
        "licence",
        "copying",
        "notice",
        "unlicense",
        "copyright",
    ]
    .iter()
    .any(|prefix| lower.starts_with(prefix))
}

/// License and notice files a package ships next to its manifest.
fn shipped_licenses(package: &Package) -> Result<Vec<(String, Vec<u8>)>> {
    let mut found = BTreeMap::new();
    for entry in fs::read_dir(&package.directory)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type()?.is_file() && is_license_name(&name) {
            found.insert(name, fs::read(entry.path())?);
        }
    }
    if let Some(file) = &package.license_file
        && file.is_file()
    {
        let name = file
            .file_name()
            .context("license file name")?
            .to_string_lossy()
            .into_owned();
        found.entry(name).or_insert(fs::read(file)?);
    }
    Ok(found.into_iter().collect())
}

/// A notice file, or the license and readme files directly inside a directory
/// and its immediate subdirectories.
fn notice_files(source: &Path) -> Result<Vec<(String, Vec<u8>)>> {
    if source.is_file() {
        let name = source.file_name().context("notice name")?.to_string_lossy();
        return Ok(vec![(name.into_owned(), fs::read(source)?)]);
    }
    let mut found = Vec::new();
    let mut dirs = vec![(String::new(), source.to_owned())];
    while let Some((prefix, dir)) = dirs.pop() {
        for entry in fs::read_dir(&dir).with_context(|| format!("reading {}", dir.display()))? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let relative = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            if entry.file_type()?.is_dir() && prefix.is_empty() {
                dirs.push((relative, entry.path()));
            } else if entry.file_type()?.is_file()
                && (is_license_name(&name) || name.starts_with("OFL") || name == "README.md")
            {
                found.push((relative, fs::read(entry.path())?));
            }
        }
    }
    ensure!(!found.is_empty(), "no notice files in {}", source.display());
    found.sort();
    Ok(found)
}

/// A package's own license file covers a single declared license. For a
/// compound expression, require evidence for every term in one alternative.
/// A NOTICE or COPYRIGHT alone cannot stand in for a license.
fn license_coverage(
    expression: &str,
    shipped: &[(String, Vec<u8>)],
    llvm: Option<&str>,
    supplements: &mut Vec<String>,
) -> bool {
    let mut supplied = BTreeSet::new();
    for (name, data) in shipped {
        let name = name.to_ascii_lowercase();
        if data.is_empty() || name.starts_with("notice") || name.starts_with("copyright") {
            continue;
        }
        if !expression.contains(char::is_whitespace) && !expression.contains('/') {
            supplied.insert(expression);
        } else {
            supplied.extend(reviewed_terms(data).iter().copied());
        }
    }
    spdx::covered(expression, |term| {
        if supplied.contains(term) {
            return true;
        }
        match term {
            "GPL-3.0-only" => supplements.push("../COPYING".to_owned()),
            "Apache-2.0 WITH LLVM-exception" => {
                let Some(path) = llvm else { return false };
                supplements.push(path.to_owned());
            }
            id if CANONICAL.contains(&id) => supplements.push(format!("canonical/{id}.txt")),
            _ => return false,
        }
        true
    })
}

/// Reviewed non-canonical terms in composite licenses from Cargo.lock.
/// Some packages combine several grants and attributions in a single file.
/// A changed text must be inspected again, even if the filename is unchanged.
fn reviewed_terms(data: &[u8]) -> &'static [&'static str] {
    match hex(&Sha256::digest(data)).as_str() {
        // unicode-ident and unicode-normalization, LICENSE-UNICODE
        "f7db81051789b729fea528a63ec4c938fdcb93d9d61d97dc8cc2e9df6d47f2a1" => &["Unicode-3.0"],
        // encoding_rs LICENSE-WHATWG and matchit LICENSE.httprouter
        "838118388fe5c2e7f1dbbaeed13e1c7f3ebf88be91319c7c1d77c18e987d1a50"
        | "162ce11ad71338d0a0c6ebaf5c48af72c6ae237b468859d3656fe2d9ed3f3a85" => &["BSD-3-Clause"],
        // ring LICENSE-other-bits and aws-lc-rs LICENSE
        "f025ccfb7dfb6bdfedc75ca0f67acc69e6fb4998143d834f7c2f38a29989680f"
        | "b50b376e7d24a0598488b730c3034ffcd0b58dd36c0913a24b9903a3cfd04bf7" => &["ISC"],
        // aws-lc-sys LICENSE
        "728536b4160e051f86d7c9c388f704866b3d512cd7df97ac3516c65279523c4e" => {
            &["ISC", "Apache-2.0", "MIT", "BSD-3-Clause"]
        }
        _ => &[],
    }
}

/// The `SOURCE.md` shipped with each archive.
struct SourceDoc<'a> {
    version: &'a str,
    target: &'a str,
    source: &'a Source,
    rustc: &'a str,
    command: &'a str,
    lockfile: &'a str,
    warning: Option<&'a str>,
}

impl SourceDoc<'_> {
    fn render(&self) -> String {
        let revision = &self.source.revision;
        let state = if self.source.dirty {
            "local changes included. Keep this working copy to rebuild them"
        } else if revision == "unknown" {
            "no Git metadata"
        } else {
            "clean checkout"
        };
        let (heading, archive, first_step, packaging) = if let Some(warning) = self.warning {
            (
                format!("Personal build\n\n{warning}"),
                "No source archive was generated".to_owned(),
                "Use the same local source files, including any edits.",
                "Run `cargo xtask dist` for another personal archive.".to_owned(),
            )
        } else {
            (
                "Corresponding source".to_owned(),
                format!(
                    "`atoll-{}-source.tar.gz`, published with this archive",
                    self.version
                ),
                "Extract the source archive or check out the revision above.",
                format!(
                    "To recreate the archives too, run `cargo xtask dist --release` in a clean Git checkout of exactly `{revision}`. The extracted source archive has no Git history."
                ),
            )
        };
        format!(
            "# {heading}\n\n\
             The binaries in this archive are licensed under GPL-3.0-only. `COPYING` holds \
             the license text. The source libraries `atoll-types`, `atoll-client` and \
             `atoll-game-sdk` are available under MIT OR Apache-2.0. See `licenses/README.md` \
             for the dependency licenses and third-party notices.\n\n\
             | Field | Value |\n|---|---|\n\
             | Version | {version} |\n\
             | Target | {target} |\n\
             | Revision | `{revision}` ({state}) |\n\
             | Commit date | {date} |\n\
             | Source archive | {archive} |\n\
             | Cargo.lock SHA-256 | `{lockfile}` |\n\
             | Toolchain | {rustc} |\n\n\
             ## Rebuild\n\n\
             1. {first_step}\n\
             2. Install Rust with rustup. `rust-toolchain.toml` selects the toolchain.\n\
             3. Build the binaries from the source root on the target platform.\n\n\
             ```sh\n\
             cargo xtask studio\n\
             cargo xtask games\n\
             ATOLL_BUILD_REVISION={revision} ATOLL_BUILD_DATE={date} {command}\n\
             ```\n\n\
             These steps work without Git. {packaging}\n\n\
             `Cargo.lock` pins every dependency. `manifest.json` lists each crate with its \
             version, registry checksum and license. `cargo vendor` fetches their sources. \
             The source includes converted Minecraft structures, Java and Bedrock text, \
             mappings and generated game tables. The server JAR is separate. To extract \
             the missing Java data pack, Pumpkin downloads the JAR from Mojang or reads \
             a local copy set with `PUMPKIN_MINECRAFT_SERVER_JAR`. Minecraft material is \
             outside the GPL grant. See `licenses/notices/pumpkin-game-data` and \
             `licenses/notices/bedrock-data`.\n\n\
             ## Patch history\n\n\
             `PATCHES.md` lists every change made to the vendored Pumpkin tree, with the \
             files, upstream status and reason.\n",
            version = self.version,
            target = self.target,
            date = self.source.date,
            lockfile = self.lockfile,
            rustc = self.rustc,
            command = self.command,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_checks_content_and_mode_independently() -> Result<()> {
        let member = |data: &'static [u8], executable| tarball::Entry {
            path: "top/atoll".into(),
            data: Some(data),
            executable,
        };
        let expected = [member(b"bin", true)];
        let mut bytes = Vec::new();
        tarball::write(&mut bytes, &expected, 0)?;
        verify(&bytes, &expected)?;
        for wrong in [member(b"bad", true), member(b"bin", false)] {
            bytes.clear();
            tarball::write(&mut bytes, &[wrong], 0)?;
            assert!(verify(&bytes, &expected).is_err());
        }
        Ok(())
    }

    #[test]
    fn options_parse_and_reject_unknown_flags() -> Result<()> {
        assert_eq!(parse(&[])?, Options::default());
        let options = parse(&[
            "--target",
            "x86_64-unknown-linux-gnu",
            "--max-glibc",
            "2.35",
        ])?;
        assert_eq!(options.target.as_deref(), Some("x86_64-unknown-linux-gnu"));
        assert_eq!(options.max_glibc, Some((2, 35)));
        assert!(!parse(&[])?.release);
        assert!(parse(&["--release", "--max-glibc", "2.35"])?.release);
        assert!(parse(&["--dry-run"])?.dry_run);
        assert!(parse(&["--publish"]).is_err());
        assert!(parse(&["--out"]).is_err());
        assert!(parse(&["--max-glibc", "2"]).is_err());
        Ok(())
    }

    #[test]
    fn personal_dry_run_works_without_git_or_clearance() -> Result<()> {
        let root = tempfile::tempdir()?;
        fs::create_dir(root.path().join("packaging"))?;
        fs::write(
            root.path().join("packaging/assets.toml"),
            r#"
            [[notice]]
            id = "unresolved"
            source = "notice.md"
            provenance = "fixture"
            license = "unknown"
            redistribution = "pending"
            approved = false
        "#,
        )?;
        run(root.path(), parse(&["--dry-run"])?)?;
        assert!(!root.path().join("target").exists());
        Ok(())
    }

    #[test]
    fn only_a_release_requires_a_clean_unchanged_checkout() -> Result<()> {
        assert!(!checkout_state("a", "a", "", true)?);
        for status in [" M Cargo.toml", "M  Cargo.toml", "?? new.rs", "D  file"] {
            assert!(checkout_state("a", "a", status, true).is_err());
            assert!(checkout_state("a", "a", status, false)?);
        }
        assert!(checkout_state("a", "b", "", true).is_err());
        assert!(checkout_state("a", "b", "", false)?);
        Ok(())
    }

    #[test]
    fn pre_release_source_doc_names_the_licenses_and_rebuilds_without_git() {
        let source = Source {
            revision: "0".repeat(40),
            date: "2026-01-01".to_owned(),
            timestamp: 0,
            dirty: false,
        };
        let doc = SourceDoc {
            version: "0.0.0",
            target: "x86_64-unknown-linux-gnu",
            source: &source,
            rustc: "rustc",
            command: "cargo build",
            lockfile: "00",
            warning: None,
        }
        .render();
        assert!(doc.contains("GPL-3.0-only"));
        assert!(doc.contains("MIT OR Apache-2.0"));
        assert!(doc.contains("converted Minecraft structures, Java and Bedrock text"));
        assert!(doc.contains("licenses/notices/pumpkin-game-data"));
        assert!(doc.contains("cargo xtask studio\ncargo xtask games\nATOLL_BUILD_REVISION="));
        assert!(doc.contains("ATOLL_BUILD_DATE=2026-01-01 cargo build"));
        assert!(doc.contains(&format!(
            "clean Git checkout of exactly `{}`",
            source.revision
        )));
        assert!(!doc.to_lowercase().contains("provisional"));
        assert!(doc.contains("cargo xtask dist --release"));
    }

    #[test]
    fn a_personal_archive_names_edits_without_claiming_corresponding_source() {
        let source = Source {
            revision: "0".repeat(40),
            date: "2026-01-01".to_owned(),
            timestamp: 0,
            dirty: true,
        };
        let doc = SourceDoc {
            version: "0.0.0",
            target: "x86_64-unknown-linux-gnu",
            source: &source,
            rustc: "rustc",
            command: "cargo build",
            lockfile: "00",
            warning: Some("For your own computer only."),
        }
        .render();
        assert!(doc.contains("For your own computer only."));
        assert!(doc.contains("local changes"));
        assert!(!doc.contains("-source.tar.gz"));
        assert!(!doc.contains("clean checkout"));
    }

    #[test]
    fn release_notices_cover_embedded_browser_and_guest_dependencies() -> Result<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .canonicalize()?;
        let mut files = Files::default();
        let dependencies = licenses(
            &root,
            &host_platform(&root)?,
            "x86_64-unknown-linux-gnu",
            &Inventory::load(&root)?,
            &mut files,
        )?;
        let index = std::str::from_utf8(files.get("licenses/README.md")?)?;
        let unicode = dependencies
            .iter()
            .find(|row| row["name"] == "unicode-ident")
            .context("missing unicode-ident")?;
        let text = unicode["license_texts"]
            .as_array()
            .context("missing Unicode texts")?
            .iter()
            .filter_map(Value::as_str)
            .find(|path| path.ends_with("/LICENSE-UNICODE"))
            .context("missing mandatory Unicode notice")?;
        let notice = files.get(text)?;
        assert!(license_coverage(
            "(MIT OR Apache-2.0) AND Unicode-3.0",
            &[("LICENSE-UNICODE".into(), notice.to_vec())],
            None,
            &mut Vec::new()
        ));
        let artwork =
            std::str::from_utf8(files.get("licenses/notices/pumpkin-artwork/README.md")?)?;
        for image in ["default_icon.png", "icon.ico", "pumpkin-chunk-loading.webp"] {
            assert!(artwork.contains(image), "missing attribution for {image}");
        }
        for (name, users) in [
            ("wgpu", vec!["atoll-studio".to_owned()]),
            (
                "wit-bindgen",
                games::TEMPLATES.map(|name| format!("{name}.wasm")).to_vec(),
            ),
        ] {
            let dependency = dependencies
                .iter()
                .find(|row| row["name"] == name)
                .with_context(|| format!("missing {name}"))?;
            assert!(index.contains(&format!("| {name} |")));
            let consumers = dependency["used_by"]
                .as_array()
                .context("missing consumers")?;
            for user in users {
                assert!(consumers.contains(&json!(user)), "{name} missing {user}");
            }
            let paths = dependency["license_texts"]
                .as_array()
                .context("missing texts")?;
            assert!(!paths.is_empty());
            for path in paths {
                assert!(
                    !files
                        .get(path.as_str().context("license path")?)?
                        .is_empty()
                );
            }
        }
        Ok(())
    }

    #[test]
    fn license_bundle_includes_both_choices_for_each_public_library() -> Result<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        assert_eq!(
            fs::read(root.join("LICENSE"))?,
            fs::read(root.join("vendor/pumpkin/LICENSE"))?
        );
        let mit = fs::read(root.join("packaging/licenses/MIT.txt"))?;
        let apache = fs::read(root.join("packaging/licenses/Apache-2.0.txt"))?;
        for name in ["atoll-types", "atoll-client", "atoll-game-sdk"] {
            let directory = root.join("crates").join(name);
            let manifest: toml::Table =
                fs::read_to_string(directory.join("Cargo.toml"))?.parse()?;
            let package = Package {
                directory,
                license: manifest["package"]["license"].as_str().map(str::to_owned),
                license_file: None,
                source: None,
            };
            assert_eq!(
                package.license.as_deref(),
                Some("MIT OR Apache-2.0"),
                "{name}"
            );
            let texts: BTreeMap<_, _> = shipped_licenses(&package)?.into_iter().collect();
            assert_eq!(texts["LICENSE-APACHE"], apache, "{name}");
            assert!(texts["LICENSE-MIT"].ends_with(&mit), "{name}");
        }
        Ok(())
    }

    #[test]
    fn glibc_floor_takes_the_highest_symbol_version() {
        let binary = b"\0GLIBC_2.17\0GLIBC_2.34\0GLIBC_PRIVATE\0GLIBC_2.3.4\0";
        assert_eq!(glibc_floor(binary), Some((2, 34)));
        assert_eq!(glibc_floor(b"no versions"), None);
    }

    #[test]
    fn one_whole_license_alternative_must_be_present() {
        let covered = |expression| license_coverage(expression, &[], None, &mut Vec::new());
        assert!(covered("MIT/Apache-2.0"));
        assert!(covered("Apache-2.0 WITH LLVM-exception OR MIT"));
        assert!(covered("MIT AND (GPL-3.0-only OR Unicode-3.0)"));
        assert!(covered("(MIT AND Unicode-3.0) OR Apache-2.0"));
        assert!(!covered("Apache-2.0 WITH LLVM-exception"));
        assert!(!covered("(MIT OR Apache-2.0) AND Unicode-3.0"));
        assert!(!covered("MIT OR (Apache-2.0 AND Unicode-3.0"));
        assert!(!covered("MIT OR"));
        let partial = [("LICENSE-MIT".into(), b"MIT".to_vec())];
        assert!(!license_coverage(
            "(MIT OR Apache-2.0) AND Unicode-3.0",
            &partial,
            None,
            &mut Vec::new()
        ));
        let mut texts = Vec::new();
        assert!(license_coverage(
            "Apache-2.0 WITH LLVM-exception",
            &[],
            Some("wasmtime/LICENSE"),
            &mut texts
        ));
        assert_eq!(texts, ["wasmtime/LICENSE"]);
    }

    #[test]
    fn tree_lines_yield_names_and_versions() -> Result<()> {
        let parsed = tree(
            "atoll v0.0.0 (/repo/crates/atoll)\nserde v1.0.230\nserde_derive v1.0.230 (proc-macro)\nserde v1.0.230\n",
        )?;
        assert_eq!(parsed.len(), 3);
        assert!(parsed.contains(&("serde_derive".to_owned(), "1.0.230".to_owned())));
        assert!(tree("").is_err());
        Ok(())
    }

    #[test]
    fn archive_members_and_canonical_texts_exist() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        for (_, from, _) in COPIED {
            assert!(root.join(from).is_file(), "{from}");
        }
        for template in ENV_TEMPLATES {
            assert!(root.join("packaging/systemd").join(template).is_file());
        }
        for id in CANONICAL {
            assert!(root.join(format!("packaging/licenses/{id}.txt")).is_file());
        }
    }

    #[test]
    fn notices_collect_font_licenses() -> Result<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let fonts = notice_files(&root.join("design/fonts"))?;
        assert_eq!(
            fonts
                .iter()
                .filter(|(path, _)| path.ends_with("/OFL.txt"))
                .count(),
            4
        );
        assert!(fonts.iter().all(|(path, _)| !path.ends_with(".woff2")));
        Ok(())
    }

    #[test]
    fn concurrent_publisher_cannot_replace_half_a_pair() -> Result<()> {
        let out = tempfile::tempdir()?;
        let stage = tempfile::tempdir_in(out.path())?;
        let file = stage.path().join("build.tar.gz");
        let dest = out.path().join("build.tar.gz");
        fs::write(&file, b"new")?;
        fs::write(file.with_added_extension("sha256"), b"new sum")?;
        fs::write(&dest, b"old")?;
        let sum = dest.with_added_extension("sha256");
        fs::write(&sum, b"old sum")?;
        let other = fs::File::open(out.path())?;
        other.try_lock()?;
        assert!(publish(out.path(), vec![file.clone()]).is_err());
        assert_eq!(fs::read(&dest)?, b"old");
        assert_eq!(fs::read(&sum)?, b"old sum");
        drop(other);
        publish(out.path(), vec![file])?;
        assert_eq!(fs::read(dest)?, b"new");
        assert_eq!(fs::read(sum)?, b"new sum");
        Ok(())
    }

    #[test]
    fn entries_list_parents_before_files() -> Result<()> {
        let mut files = Files::default();
        files.add("licenses/crates/a-1/LICENSE", b"text".to_vec(), false)?;
        files.add("atoll", b"bin".to_vec(), true)?;
        assert!(files.add("atoll", Vec::new(), true).is_err());
        let paths: Vec<_> = files.entries("top").into_iter().map(|e| e.path).collect();
        assert_eq!(
            paths,
            [
                "top",
                "top/licenses",
                "top/licenses/crates",
                "top/licenses/crates/a-1",
                "top/atoll",
                "top/licenses/crates/a-1/LICENSE"
            ]
        );
        Ok(())
    }
}
