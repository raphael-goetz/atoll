//! Syntax-level checks for `packaging/`, GitHub workflows and issue forms.
//! Nothing here builds images, installs units or runs CI.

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
        if state == "atoll/control" {
            ensure!(
                states.split_whitespace().any(|s| s == "atoll/backups"),
                "{name}: create the backup repository outside the control directory"
            );
        }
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
        let mut copies_patch_log = false;
        let mut installs_docs = false;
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
                "RUN" if froms == 1 => {
                    copies_patch_log |= rest.split("&&").any(|step| {
                        let step = step.trim();
                        step.starts_with("cp ")
                            && step.ends_with("/out/doc/")
                            && step
                                .split_whitespace()
                                .any(|arg| arg == "/tmp/atoll-*/PATCHES.md")
                    });
                }
                "ADD" => bail!("{path}: use COPY; ADD can fetch URLs"),
                "COPY" => {
                    installs_docs |=
                        froms == 2 && rest == "--from=unpack /out/doc /usr/share/doc/atoll";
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
        ensure!(
            copies_patch_log && installs_docs,
            "{path}: missing Pumpkin modification notice"
        );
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
fn fresh_node_volume_has_a_private_writable_agent_directory() -> Result<()> {
    let image = instructions(&read("packaging/container/node.Dockerfile")?)?;
    let position = |keyword: &str, value: &str| {
        image
            .iter()
            .position(|(key, rest)| {
                key == keyword && rest.split("&&").any(|step| step.trim() == value)
            })
            .with_context(|| format!("node image needs {keyword} {value}"))
    };
    let create = position("RUN", "install -d -m 0700 /out/data/node")?;
    let copy = position(
        "COPY",
        "--from=unpack --chown=65532:65532 /out/data /var/lib/atoll",
    )?;
    let volume = position("VOLUME", r#"["/var/lib/atoll"]"#)?;
    assert!(create < copy && copy < volume);
    position("USER", "65532:65532")?;
    let (_, args) = image
        .iter()
        .find(|(key, _)| key == "CMD")
        .context("node command")?;
    assert!(exec_form(args)?.ends_with(&["--data-dir".into(), "/var/lib/atoll/node".into()]));
    Ok(())
}

#[test]
fn remote_play_and_packs_require_the_friends_override() -> Result<()> {
    let image = instructions(&read("packaging/container/up.Dockerfile")?)?;
    let (_, command) = image
        .iter()
        .rev()
        .find(|(keyword, _)| keyword == "CMD")
        .context("missing image command")?;
    let local = exec_form(command)?;
    assert_eq!(local, ["up", "--data-dir", "/var/lib/atoll/control"]);
    let compose = yaml("packaging/container/compose.yaml")?;
    let services = &compose["services"];
    assert!(services["atoll"]["command"].is_badvalue());
    assert_eq!(
        services["proxy"]["ports"][0].as_str(),
        Some("127.0.0.1:25565:25565")
    );
    let friends = yaml("packaging/container/friends.yaml")?;
    let command = friends["services"]["atoll"]["command"]
        .as_vec()
        .context("missing friends command")?;
    let mut remote = local;
    remote.push("--friends".into());
    assert!(command.iter().filter_map(Yaml::as_str).eq(remote));
    Ok(())
}

#[test]
fn split_settings_stay_outside_the_build_context_and_read_only() -> Result<()> {
    let compose = yaml("packaging/container/compose.yaml")?;
    for role in ["node", "proxy"] {
        let mount = &compose["services"][role]["volumes"][1];
        assert_eq!(mount["type"].as_str(), Some("bind"));
        assert_eq!(
            mount["source"].as_str(),
            Some(format!("/etc/atoll/container/{role}.toml").as_str())
        );
        assert_eq!(mount["read_only"].as_bool(), Some(true));
        assert_eq!(mount["bind"]["create_host_path"].as_bool(), Some(false));
    }
    for (secret, file) in [("tls-cert", "fullchain.pem"), ("tls-key", "privkey.pem")] {
        assert_eq!(
            compose["secrets"][secret]["file"].as_str(),
            Some(format!("/etc/atoll/container/tls/{file}").as_str())
        );
    }
    Ok(())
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
fn release_workflow_publishes_only_for_version_tags() -> Result<()> {
    let release = yaml(".github/workflows/release.yml")?;
    let on = &release["on"];
    ensure!(
        keys(on) == BTreeSet::from(["push".to_owned(), "workflow_dispatch".to_owned()]),
        "only tag pushes and manual runs"
    );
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

    // A manual run is a dry run of x86_64 Linux unless asked otherwise.
    let inputs = &on["workflow_dispatch"]["inputs"];
    let targets = [
        "aarch64-apple-darwin",
        "aarch64-unknown-linux-gnu",
        "x86_64-apple-darwin",
        "x86_64-unknown-linux-gnu",
    ];
    ensure!(
        keys(inputs)
            == targets
                .iter()
                .map(|t| (*t).to_owned())
                .chain(["dry-run".to_owned()])
                .collect(),
        "dispatch inputs"
    );
    ensure!(
        inputs["dry-run"]["default"].as_bool() == Some(true),
        "dry run by default"
    );
    for target in targets {
        ensure!(
            inputs[target]["default"].as_bool() == Some(target == "x86_64-unknown-linux-gnu"),
            "{target} default"
        );
    }
    let plan = run_steps(&release["jobs"]["plan"]);
    for target in targets {
        ensure!(
            plan.contains(&format!("\"target\": \"{target}\"")),
            "{target} in the plan"
        );
    }
    ensure!(
        plan.contains("refs/tags/v*") && plan.contains("every target"),
        "publishing needs a tag and every target"
    );

    let dist = &release["jobs"]["dist"];
    let commands = run_steps(dist);
    for required in [
        "cargo xtask dist --release",
        ".distribution == \"release\"",
        "shasum -a 256 -c",
        "--version",
        "systemd-analyze verify",
        "docker build",
        "docker compose",
    ] {
        ensure!(commands.contains(required), "dist job lacks {required}");
    }
    for forbidden in ["docker push", "--push", "docker login", "secrets."] {
        ensure!(
            !commands.contains(forbidden),
            "dist job must not use {forbidden}"
        );
    }
    let publish = &release["jobs"]["publish"];
    ensure!(
        publish["needs"]
            .as_vec()
            .is_some_and(|needs| needs.iter().any(|n| n.as_str() == Some("dist"))),
        "publish waits for dist"
    );
    ensure!(
        publish["if"].as_str() == Some("needs.plan.outputs.publish == 'true'"),
        "dry runs never publish"
    );
    ensure!(
        publish["permissions"]["contents"].as_str() == Some("write"),
        "only publish may write"
    );
    for (name, job) in release["jobs"].as_hash().context("jobs")? {
        if name.as_str() == Some("plan") {
            ensure!(
                job["permissions"].as_hash().is_some_and(|p| p.is_empty()),
                "selecting targets needs no token permissions"
            );
        } else if name.as_str() != Some("publish") {
            ensure!(
                job["permissions"].is_badvalue(),
                "{name:?} must keep the read-only token"
            );
        }
    }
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
    Ok(())
}

#[test]
fn workflows_pin_actions_and_keep_pull_requests_read_only() -> Result<()> {
    for file in ["ci", "docs", "bench", "release", "site"] {
        let path = format!(".github/workflows/{file}.yml");
        let workflow = yaml(&path)?;
        let mut uses = Vec::new();
        pinned_actions(&workflow, &mut uses);
        ensure!(!uses.is_empty(), "no actions found");
        for reference in uses {
            let (_, sha) = reference.split_once('@').context("unversioned action")?;
            ensure!(
                sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit()),
                "{reference} is not pinned to a commit"
            );
        }
        let triggers = keys(&workflow["on"]);
        ensure!(
            !triggers.contains("pull_request_target"),
            "{file}: do not run pull request code in a privileged context"
        );
        let pull_requests = matches!(file, "ci" | "docs");
        ensure!(
            triggers.contains("pull_request") == pull_requests,
            "{file}: only CI and Docs should run on pull requests"
        );
        if !pull_requests {
            continue;
        }
        let permissions = &workflow["permissions"];
        ensure!(
            keys(permissions) == BTreeSet::from(["contents".to_owned()])
                && permissions["contents"].as_str() == Some("read"),
            "{file}: pull requests need only read access to contents"
        );
        let text = read(&path)?.to_ascii_lowercase();
        for forbidden in ["secrets.", "secrets[", "github.token"] {
            ensure!(!text.contains(forbidden), "{file}: remove {forbidden}");
        }
        for (_, job) in workflow["jobs"].as_hash().context("missing jobs")? {
            ensure!(
                job["permissions"].is_badvalue()
                    && job["runs-on"].as_str() == Some("ubuntu-latest")
                    && job["environment"].is_badvalue(),
                "{file}: use hosted runners without environments or permission overrides"
            );
            for step in job["steps"].as_vec().context("missing steps")? {
                if step["uses"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("actions/checkout@"))
                {
                    ensure!(
                        step["with"]["persist-credentials"].as_bool() == Some(false),
                        "{file}: checkout must not leave credentials behind"
                    );
                }
            }
        }
    }
    Ok(())
}

#[test]
fn issue_forms_accept_input_and_offer_a_private_reporting_route() -> Result<()> {
    let config = yaml(".github/ISSUE_TEMPLATE/config.yml")?;
    let links = config["contact_links"].as_vec().context("contact links")?;
    ensure!(
        links.iter().any(|link| link["url"]
            .as_str()
            .is_some_and(|url| url.starts_with("https://") && link["about"].as_str().is_some())),
        "missing reporting instructions"
    );
    let mut names = BTreeSet::new();
    for file in ["bug", "idea", "question"] {
        let form = yaml(&format!(".github/ISSUE_TEMPLATE/{file}.yml"))?;
        let name = form["name"].as_str().context("form name")?;
        ensure!(names.insert(name.to_owned()), "duplicate form name {name}");
        ensure!(
            form["description"].as_str().is_some(),
            "{name}: description"
        );
        let fields = form["body"].as_vec().context("form body")?;
        let mut ids = BTreeSet::new();
        for field in fields {
            if field["type"].as_str() == Some("markdown") {
                continue;
            }
            let id = field["id"].as_str().context("field ID")?;
            ensure!(ids.insert(id), "{name}: duplicate field {id}");
            ensure!(
                field["attributes"]["label"].as_str().is_some(),
                "{name}: label for {id}"
            );
        }
        ensure!(!ids.is_empty(), "{name}: no input fields");
    }
    Ok(())
}

/// The Engine job is the only place that runs its slow tests, so a crate that
/// one of its packages builds must never be left out of its path filter.
#[test]
fn the_engine_filter_leaves_out_only_crates_that_the_job_does_not_build() -> Result<()> {
    let ci = yaml(".github/workflows/ci.yml")?;
    let steps = ci["jobs"]["changes"]["steps"].as_vec().context("steps")?;
    let filters = steps
        .iter()
        .find_map(|step| step["with"]["filters"].as_str())
        .context("path filters")?;
    let filters = YamlLoader::load_from_str(filters)?;
    let engine: Vec<_> = filters[0]["engine"]
        .as_vec()
        .context("engine filter")?
        .iter()
        .filter_map(Yaml::as_str)
        .collect();
    ensure!(engine.contains(&"crates/**"), "a new crate must be covered");

    let commands = run_steps(&ci["jobs"]["engine"]);
    let mut words = commands.split_whitespace();
    let mut packages = BTreeSet::new();
    while let Some(word) = words.next() {
        if word == "-p" {
            packages.extend(words.next());
        }
    }
    ensure!(packages.contains("atoll"), "no packages in the Engine job");
    let output = Command::new(env!("CARGO"))
        .args(["tree", "--locked", "--all-features", "--target", "all"])
        .args(["--edges", "normal,build,dev", "--prefix", "none"])
        .args(packages.into_iter().flat_map(|package| ["-p", package]))
        .current_dir(root())
        .output()?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let tree = String::from_utf8(output.stdout)?;
    let mut built: BTreeSet<_> = tree.lines().filter_map(|l| l.split(' ').next()).collect();
    // The game host's tests build its example guests in a cargo of their own.
    built.insert("atoll-game-sdk");
    for name in engine
        .iter()
        .filter_map(|path| path.strip_prefix("!crates/")?.strip_suffix("/**"))
    {
        ensure!(
            !built.contains(name),
            "the Engine job builds {name}: remove '!crates/{name}/**' from the engine filter in .github/workflows/ci.yml"
        );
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
