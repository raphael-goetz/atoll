//! Syntax-level checks for the files under `packaging/` and the release and
//! docs workflows. Nothing here builds images, installs units or runs CI.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail, ensure};
use yaml_rust2::{Yaml, YamlLoader};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn read(path: &str) -> Result<String> {
    fs::read_to_string(root().join(path)).with_context(|| format!("reading {path}"))
}

/// Commands the units and images may start, as accepted by the CLI.
const COMMANDS: [&[&str]; 4] = [
    &["atoll", "up", "--data-dir"],
    &["atoll", "api", "serve", "--data-dir"],
    &["atoll", "node", "run", "--control"],
    &["atoll-proxy", "--config"],
];

fn known_command(words: &[&str]) -> bool {
    COMMANDS
        .iter()
        .any(|command| words.len() > command.len() && words[..command.len()] == **command)
}

type Unit = BTreeMap<String, Vec<(String, String)>>;

fn parse_unit(text: &str) -> Result<Unit> {
    let mut unit = Unit::new();
    let mut section = None;
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            unit.entry(name.to_owned()).or_default();
            section = Some(name.to_owned());
            continue;
        }
        let (key, value) = line.split_once('=').context(format!("not a key: {line}"))?;
        let section = section.as_ref().context("key before the first section")?;
        unit.entry(section.clone())
            .or_default()
            .push((key.to_owned(), value.to_owned()));
    }
    Ok(unit)
}

fn value<'a>(unit: &'a Unit, section: &str, key: &str) -> Option<&'a str> {
    unit.get(section)?
        .iter()
        .rev()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

const UNIT_KEYS: &[&str] = &[
    "Description",
    "Documentation",
    "After",
    "Wants",
    "Conflicts",
    "WantedBy",
];

const SERVICE_KEYS: &[&str] = &[
    "Type",
    "User",
    "Group",
    "EnvironmentFile",
    "ExecStart",
    "KillMode",
    "TimeoutStopSec",
    "Restart",
    "RestartSec",
    "StateDirectory",
    "StateDirectoryMode",
    "WorkingDirectory",
    "UMask",
    "LimitNOFILE",
    "NoNewPrivileges",
    "CapabilityBoundingSet",
    "AmbientCapabilities",
    "ProtectSystem",
    "ProtectHome",
    "PrivateTmp",
    "PrivateDevices",
    "ProtectProc",
    "ProtectClock",
    "ProtectHostname",
    "ProtectKernelLogs",
    "ProtectKernelModules",
    "ProtectKernelTunables",
    "ProtectControlGroups",
    "RestrictAddressFamilies",
    "RestrictNamespaces",
    "RestrictRealtime",
    "RestrictSUIDSGID",
    "LockPersonality",
    "MemoryDenyWriteExecute",
    "SystemCallArchitectures",
    "SystemCallFilter",
    "SystemCallErrorNumber",
    "Environment",
    "ReadWritePaths",
    "ReadOnlyPaths",
    "PrivateUsers",
    "RemoveIPC",
    "KeyringMode",
    "DevicePolicy",
];

#[test]
fn systemd_units_are_hardened_and_start_real_commands() -> Result<()> {
    let sysusers = read("packaging/systemd/atoll.sysusers")?;
    ensure!(
        sysusers
            .lines()
            .any(|l| l.split_whitespace().take(2).eq(["u", "atoll"])),
        "sysusers must create the atoll account"
    );
    for (name, binary, state) in [
        ("atoll.service", "atoll", "atoll/control"),
        ("atoll-control.service", "atoll", "atoll/control"),
        ("atoll-node.service", "atoll", "atoll/node"),
        ("atoll-proxy.service", "atoll-proxy", "atoll/proxy"),
    ] {
        let unit = parse_unit(&read(&format!("packaging/systemd/{name}"))?)?;
        ensure!(
            unit.keys()
                .map(String::as_str)
                .eq(["Install", "Service", "Unit"]),
            "{name}: sections"
        );
        for (section, keys) in &unit {
            let allowed = if section == "Service" {
                SERVICE_KEYS
            } else {
                UNIT_KEYS
            };
            for (key, _) in keys {
                ensure!(allowed.contains(&key.as_str()), "{name}: unknown key {key}");
            }
        }
        for (key, expected) in [
            ("User", "atoll"),
            ("Group", "atoll"),
            ("NoNewPrivileges", "yes"),
            ("ProtectSystem", "strict"),
            ("ProtectHome", "yes"),
            ("PrivateTmp", "yes"),
            ("PrivateDevices", "yes"),
            ("CapabilityBoundingSet", ""),
            ("AmbientCapabilities", ""),
            ("RestrictSUIDSGID", "yes"),
            ("UMask", "0077"),
            ("StateDirectoryMode", "0700"),
        ] {
            ensure!(
                value(&unit, "Service", key) == Some(expected),
                "{name}: {key} must be {expected:?}"
            );
        }
        let states = value(&unit, "Service", "StateDirectory").context("StateDirectory")?;
        ensure!(
            states.split_whitespace().any(|s| s == state),
            "{name}: state"
        );
        let exec = value(&unit, "Service", "ExecStart").context("ExecStart")?;
        let words: Vec<_> = exec.split_whitespace().collect();
        let program = words[0]
            .strip_prefix("/usr/local/bin/")
            .context("binary path")?;
        ensure!(program == binary, "{name}: starts {program}");
        let mut command = vec![program];
        command.extend(&words[1..]);
        ensure!(known_command(&command), "{name}: unknown command {exec}");
        if let Some(data) = words.iter().position(|w| *w == "--data-dir") {
            ensure!(
                words.get(data + 1) == Some(&format!("/var/lib/{state}").as_str()),
                "{name}: data directory must be the state directory"
            );
        }
        ensure!(
            value(&unit, "Install", "WantedBy") == Some("multi-user.target"),
            "{name}: WantedBy"
        );
    }
    Ok(())
}

#[test]
fn install_script_is_readable_and_offline() -> Result<()> {
    let script = read("packaging/install.sh")?;
    ensure!(script.starts_with("#!/bin/sh\n"), "POSIX shebang");
    ensure!(
        script.contains("set -eu"),
        "fail on errors and unset variables"
    );
    for forbidden in [
        "curl",
        "wget",
        "eval",
        "systemctl enable",
        "systemctl start",
        "rm -",
    ] {
        ensure!(
            !script.contains(forbidden),
            "install.sh must not use {forbidden}"
        );
    }
    let syntax = Command::new("sh")
        .arg("-n")
        .arg(root().join("packaging/install.sh"))
        .status()?;
    ensure!(syntax.success(), "sh -n failed");

    // A dry run from a staged archive layout prints every action and changes
    // nothing, even without root.
    let stage = tempfile::tempdir()?;
    for file in [
        "atoll",
        "atoll-proxy",
        "README.md",
        "COPYING",
        "SOURCE.md",
        "manifest.json",
        "examples/proxy.toml",
    ] {
        let path = stage.path().join(file);
        fs::create_dir_all(path.parent().context("parent")?)?;
        fs::write(path, "")?;
    }
    fs::create_dir_all(stage.path().join("licenses"))?;
    let systemd = stage.path().join("systemd");
    fs::create_dir_all(&systemd)?;
    for entry in fs::read_dir(root().join("packaging/systemd"))? {
        let entry = entry?;
        fs::copy(entry.path(), systemd.join(entry.file_name()))?;
    }
    fs::copy(
        root().join("packaging/install.sh"),
        stage.path().join("install.sh"),
    )?;
    let run = Command::new("sh")
        .arg(stage.path().join("install.sh"))
        .args(["--dry-run", "--prefix"])
        .arg(stage.path().join("prefix"))
        .output()?;
    let stdout = String::from_utf8(run.stdout)?;
    ensure!(
        run.status.success(),
        "dry run failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    for unit in [
        "atoll.service",
        "atoll-control.service",
        "atoll-node.service",
        "atoll-proxy.service",
    ] {
        ensure!(
            stdout.contains(&format!("/etc/systemd/system/{unit}")),
            "{unit} not installed"
        );
    }
    ensure!(
        stdout.contains("+ install -m 0755"),
        "binaries not installed"
    );
    ensure!(
        !stage.path().join("prefix").exists(),
        "dry run changed files"
    );
    Ok(())
}

/// Dockerfile instructions with continuation lines joined and comments removed.
fn instructions(text: &str) -> Result<Vec<(String, String)>> {
    let mut joined = Vec::new();
    let mut current = String::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if current.is_empty() && (trimmed.is_empty() || trimmed.starts_with('#')) {
            continue;
        }
        if let Some(head) = trimmed.strip_suffix('\\') {
            current.push_str(head);
            current.push(' ');
            continue;
        }
        current.push_str(trimmed);
        joined.push(std::mem::take(&mut current));
    }
    ensure!(current.is_empty(), "dangling line continuation");
    joined
        .into_iter()
        .map(|line| {
            let (keyword, rest) = line.split_once(' ').context(format!("bad line {line}"))?;
            Ok((keyword.to_owned(), rest.trim().to_owned()))
        })
        .collect()
}

const DOCKER_KEYWORDS: &[&str] = &[
    "ADD",
    "ARG",
    "CMD",
    "COPY",
    "ENTRYPOINT",
    "ENV",
    "EXPOSE",
    "FROM",
    "HEALTHCHECK",
    "LABEL",
    "ONBUILD",
    "RUN",
    "SHELL",
    "STOPSIGNAL",
    "USER",
    "VOLUME",
    "WORKDIR",
    "MAINTAINER",
];

fn exec_form(value: &str) -> Result<Vec<String>> {
    serde_json::from_str(value).context(format!("not an exec-form JSON array: {value}"))
}

#[test]
fn dockerfiles_build_from_the_archive_as_non_root() -> Result<()> {
    for (role, binary) in [
        ("up", "atoll"),
        ("control", "atoll"),
        ("node", "atoll"),
        ("proxy", "atoll-proxy"),
    ] {
        let path = format!("packaging/container/{role}.Dockerfile");
        let text = read(&path)?;
        ensure!(
            text.starts_with("# syntax=docker/dockerfile:1\n"),
            "{path}: syntax directive"
        );
        let mut stages = BTreeSet::from(["dist".to_owned()]);
        let mut args = BTreeSet::new();
        let mut last = BTreeMap::new();
        let mut froms = 0;
        for (keyword, rest) in instructions(&text)? {
            ensure!(
                DOCKER_KEYWORDS.contains(&keyword.as_str()),
                "{path}: unknown instruction {keyword}"
            );
            match keyword.as_str() {
                "FROM" => {
                    froms += 1;
                    last.clear();
                    let words: Vec<_> = rest.split_whitespace().collect();
                    if let [_, alias, name] = words.as_slice() {
                        ensure!(alias.eq_ignore_ascii_case("AS"), "{path}: FROM syntax");
                        stages.insert((*name).to_owned());
                    }
                }
                "ARG" => {
                    args.insert(rest.split('=').next().unwrap_or_default().to_owned());
                }
                "ADD" => bail!("{path}: use COPY; ADD can fetch URLs"),
                "COPY" => {
                    if let Some(from) = rest
                        .split_whitespace()
                        .find_map(|w| w.strip_prefix("--from="))
                    {
                        ensure!(stages.contains(from), "{path}: unknown stage {from}");
                    }
                }
                _ => {}
            }
            for (index, _) in rest.match_indices("${") {
                let name = rest[index + 2..].split('}').next().unwrap_or_default();
                ensure!(args.contains(name), "{path}: undeclared ARG {name}");
            }
            last.insert(keyword, rest);
        }
        ensure!(froms == 2, "{path}: unpack and runtime stages");
        let user = last.get("USER").context(format!("{path}: no USER"))?;
        ensure!(
            !["root", "0", "0:0"].contains(&user.as_str()) && !user.starts_with("0:"),
            "{path}: runs as root"
        );
        let entrypoint = exec_form(last.get("ENTRYPOINT").context("ENTRYPOINT")?)?;
        ensure!(
            entrypoint == [format!("/usr/local/bin/{binary}")],
            "{path}: entry point"
        );
        let mut command = vec![binary.to_owned()];
        command.extend(exec_form(last.get("CMD").context("CMD")?)?);
        let words: Vec<&str> = command.iter().map(String::as_str).collect();
        ensure!(known_command(&words), "{path}: unknown command {words:?}");
        ensure!(
            last.get("COPY")
                .is_some_and(|c| c.contains("--chown=65532:65532")),
            "{path}: the data volume must belong to the runtime user"
        );
    }
    Ok(())
}

fn yaml(path: &str) -> Result<Yaml> {
    let mut docs = YamlLoader::load_from_str(&read(path)?).context(format!("parsing {path}"))?;
    ensure!(docs.len() == 1, "{path}: one document");
    Ok(docs.remove(0))
}

fn keys(node: &Yaml) -> BTreeSet<String> {
    node.as_hash()
        .map(|h| {
            h.keys()
                .filter_map(|k| k.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn compose_example_is_hardened() -> Result<()> {
    let compose = yaml("packaging/container/compose.yaml")?;
    let services = &compose["services"];
    ensure!(
        keys(services) == BTreeSet::from(["atoll", "control", "node", "proxy"].map(str::to_owned)),
        "compose services"
    );
    let hardening = &compose["x-hardening"];
    ensure!(
        hardening["read_only"].as_bool() == Some(true),
        "read-only root filesystem"
    );
    ensure!(
        hardening["cap_drop"][0].as_str() == Some("ALL"),
        "drop all capabilities"
    );
    for name in keys(services) {
        let dockerfile = services[name.as_str()]["build"]["dockerfile"]
            .as_str()
            .context(format!("{name}: dockerfile"))?;
        ensure!(
            root()
                .join("packaging/container")
                .join(dockerfile)
                .is_file(),
            "{name}: missing {dockerfile}"
        );
    }
    let text = read("packaging/container/compose.yaml")?;
    ensure!(
        text.matches("<<: *hardening").count() == 4 && text.matches("<<: *build").count() == 4,
        "every service uses the shared hardening and archive build"
    );
    Ok(())
}

/// Every `uses:` reference in a workflow, which must be pinned to a commit.
fn pinned_actions(node: &Yaml, found: &mut Vec<String>) {
    match node {
        Yaml::Hash(hash) => {
            for (key, value) in hash {
                if key.as_str() == Some("uses")
                    && let Some(uses) = value.as_str()
                {
                    found.push(uses.to_owned());
                }
                pinned_actions(value, found);
            }
        }
        Yaml::Array(items) => items.iter().for_each(|item| pinned_actions(item, found)),
        _ => {}
    }
}

fn run_steps(job: &Yaml) -> String {
    job["steps"]
        .as_vec()
        .map(|steps| {
            steps
                .iter()
                .filter_map(|s| s["run"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

#[test]
fn release_workflow_runs_only_for_version_tags() -> Result<()> {
    let release = yaml(".github/workflows/release.yml")?;
    let on = &release["on"];
    ensure!(keys(on) == BTreeSet::from(["push".to_owned()]), "only push");
    ensure!(
        keys(&on["push"]) == BTreeSet::from(["tags".to_owned()]),
        "only tags"
    );
    for tag in on["push"]["tags"].as_vec().context("tag filters")? {
        ensure!(
            tag.as_str().is_some_and(|t| t.starts_with("v[0-9]+")),
            "version tags"
        );
    }
    ensure!(
        release["permissions"]["contents"].as_str() == Some("read"),
        "read-only default token"
    );
    let dist = &release["jobs"]["dist"];
    let targets: BTreeSet<_> = dist["strategy"]["matrix"]["include"]
        .as_vec()
        .context("matrix")?
        .iter()
        .filter_map(|entry| entry["target"].as_str())
        .collect();
    ensure!(
        targets
            == BTreeSet::from([
                "aarch64-apple-darwin",
                "aarch64-unknown-linux-gnu",
                "x86_64-apple-darwin",
                "x86_64-unknown-linux-gnu",
            ]),
        "release targets"
    );
    ensure!(
        run_steps(dist).contains("cargo xtask dist"),
        "dist builds archives"
    );
    let publish = &release["jobs"]["publish"];
    ensure!(
        publish["needs"].as_str() == Some("dist"),
        "publish waits for dist"
    );
    ensure!(
        publish["permissions"]["contents"].as_str() == Some("write"),
        "only publish may write"
    );
    let commands = run_steps(publish);
    ensure!(
        commands.contains("gh release create") && commands.contains("--draft"),
        "draft release"
    );

    let docs = yaml(".github/workflows/docs.yml")?;
    ensure!(
        run_steps(&docs["jobs"]["book"]).contains("cargo xtask docs"),
        "docs job"
    );
    for workflow in [&release, &docs] {
        let mut uses = Vec::new();
        pinned_actions(workflow, &mut uses);
        ensure!(!uses.is_empty(), "no actions found");
        for reference in uses {
            let (_, sha) = reference.split_once('@').context("unversioned action")?;
            ensure!(
                sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit()),
                "{reference} is not pinned to a commit"
            );
        }
    }
    Ok(())
}

#[test]
fn unit_parser_and_command_table_reject_mistakes() -> Result<()> {
    assert!(parse_unit("User=atoll").is_err());
    assert!(parse_unit("[Service]\nnot a key").is_err());
    assert!(known_command(&["atoll", "up", "--data-dir", "/x"]));
    assert!(!known_command(&["atoll", "serve", "--data-dir", "/x"]));
    assert!(instructions("RUN a \\").is_err());
    Ok(())
}
