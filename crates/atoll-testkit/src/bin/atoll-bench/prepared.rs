//! Fresh copies of the server directories that the user prepared for a
//! comparison. This program downloads nothing and accepts no licence.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};

/// Copy a prepared directory for one session, without anything an earlier
/// session left behind: worlds, which hold the player data, logs, the cache of
/// player names and the operator, allow and ban lists. The server generates its
/// world again, as Atoll does. Prepare the directory without plugins or personal
/// data, because everything else is copied.
pub(crate) fn copy(source: &Path, target: &Path) -> Result<PathBuf> {
    ensure!(
        source.is_dir(),
        "a prepared server directory does not exist"
    );
    ensure!(!target.exists(), "the copy of a server directory exists");
    copy_all(source, target, true)?;
    Ok(target.to_owned())
}

/// Set values in the copy's configuration, so that a comparison does not depend
/// on what the prepared file says. Every line has the form `key = value`.
pub(crate) fn set(path: &Path, values: &[(&str, &str)]) -> Result<()> {
    let text = std::fs::read_to_string(path).context("reading a prepared configuration")?;
    std::fs::write(path, replace(&text, values)?).context("writing a server configuration")?;
    Ok(())
}

/// What identifies a program file: two builds of one version differ here.
pub(crate) fn digest(path: &Path) -> Result<String> {
    let bytes = std::fs::read(path).context("reading a program to identify it")?;
    Ok(format!("{:x}", md5::compute(bytes)))
}

/// The version a server printed after one of `markers` when it started.
pub(crate) fn version(log: &str, markers: &[&str]) -> Option<String> {
    let line = log
        .lines()
        .find_map(|line| markers.iter().find_map(|marker| line.split_once(marker)))?
        .1;
    // Paper adds its branch and commit after a slash.
    let version = line.split('/').next()?.trim().trim_end_matches('.');
    (!version.is_empty()).then(|| version.to_owned())
}

/// The runtime line of `java -version`, for example
/// `OpenJDK Runtime Environment Temurin-25.0.5.1+2 (build 25.0.5.1+2-LTS)`.
pub(crate) fn java_version(java: &Path) -> Result<Option<String>> {
    let output = std::process::Command::new(java)
        .arg("-version")
        .output()
        .context("asking Java for its version")?;
    let text = String::from_utf8_lossy(&output.stderr).into_owned();
    Ok(text
        .lines()
        .find(|line| line.contains("Runtime Environment"))
        .map(|line| line.trim().to_owned()))
}

/// The commit of the working directory, marked if tracked files differ from it.
pub(crate) fn revision() -> Option<String> {
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git").args(args).output().ok()?;
        let text = String::from_utf8(output.stdout).ok()?;
        output.status.success().then(|| text.trim().to_owned())
    };
    let commit = git(&["rev-parse", "--short=12", "HEAD"])?;
    let changed = git(&["status", "--porcelain", "--untracked-files=no"])?;
    let mark = if changed.is_empty() { "" } else { "+changes" };
    Some(format!("{commit}{mark}"))
}

fn replace(text: &str, values: &[(&str, &str)]) -> Result<String> {
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    for (key, value) in values {
        let line = lines
            .iter_mut()
            .find(|line| {
                line.split_once('=')
                    .is_some_and(|(name, _)| name.trim() == *key)
            })
            .with_context(|| format!("the prepared configuration has no {key}"))?;
        *line = format!("{key}={value}");
    }
    lines.push(String::new());
    Ok(lines.join("\n"))
}

fn copy_all(source: &Path, target: &Path, top: bool) -> Result<()> {
    std::fs::create_dir_all(target)?;
    for entry in std::fs::read_dir(source).context("reading a prepared server directory")? {
        let entry = entry?;
        let from = entry.path();
        let name = entry.file_name();
        if top && leftover(&name.to_string_lossy(), &from) {
            continue;
        }
        let to = target.join(&name);
        if from.is_dir() {
            copy_all(&from, &to, false)?;
        } else {
            std::fs::copy(&from, &to).context("copying a prepared server directory")?;
        }
    }
    Ok(())
}

fn leftover(name: &str, path: &Path) -> bool {
    matches!(
        name,
        "world"
            | "world_nether"
            | "world_the_end"
            | "logs"
            | "crash-reports"
            | "usercache.json"
            | "ops.json"
            | "whitelist.json"
            | "banned-players.json"
            | "banned-ips.json"
    ) || name.ends_with(".log")
        || path.join("level.dat").exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_name_their_version_when_they_start() {
        let paper = "[12:00:00 INFO]: Starting\n[12:00:01 INFO]: This server is running Paper version 26.4.1-80-ver/26.4.1@abc (2026-12-01) (Implementing API version x)\n";
        assert_eq!(
            version(paper, &["running Paper version "]).as_deref(),
            Some("26.4.1-80-ver")
        );
        let velocity = "[12:00:00 INFO]: Booting up Velocity 4.4.1 (git-abc-b1)...\n";
        assert_eq!(
            version(velocity, &["Booting up Velocity "]).as_deref(),
            Some("4.4.1 (git-abc-b1)")
        );
        assert_eq!(version("", &["Booting up Velocity "]), None);
    }

    #[test]
    fn a_comparison_sets_its_own_values() -> Result<()> {
        let text = "view-distance=10\n#x=1\nnetwork-compression-threshold=256\n";
        let set = replace(text, &[("network-compression-threshold", "-1")])?;
        assert_eq!(
            set,
            "view-distance=10\n#x=1\nnetwork-compression-threshold=-1\n"
        );
        let toml = "[advanced]\ncompression-level = -1\n";
        assert_eq!(
            replace(toml, &[("compression-level", "1")])?,
            "[advanced]\ncompression-level=1\n"
        );
        assert!(replace(text, &[("difficulty", "peaceful")]).is_err());
        Ok(())
    }

    #[test]
    fn a_copy_leaves_worlds_players_and_logs_behind() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let source = directory.path().join("prepared");
        for file in [
            "paper.jar",
            "server.properties",
            "plugins/bStats/config.yml",
            "libraries/a/world/keep.jar",
            "world/level.dat",
            "world/playerdata/a.dat",
            "arena/level.dat",
            "logs/latest.log",
            "paper.log",
            "usercache.json",
            "ops.json",
            "whitelist.json",
            "banned-players.json",
            "banned-ips.json",
        ] {
            let path = source.join(file);
            std::fs::create_dir_all(path.parent().context("parent")?)?;
            std::fs::write(path, file)?;
        }
        let target = copy(&source, &directory.path().join("session"))?;
        let has = |file: &str| target.join(file).exists();
        assert!(has("paper.jar") && has("server.properties"));
        assert!(has("plugins/bStats/config.yml") && has("libraries/a/world/keep.jar"));
        for left in [
            "world",
            "arena",
            "logs",
            "paper.log",
            "usercache.json",
            "ops.json",
            "whitelist.json",
            "banned-players.json",
            "banned-ips.json",
        ] {
            assert!(!has(left), "{left}");
        }
        // A second session never starts in the first one's copy.
        assert!(copy(&source, &target).is_err());
        assert!(
            copy(
                &directory.path().join("missing"),
                &directory.path().join("x")
            )
            .is_err()
        );
        Ok(())
    }
}
