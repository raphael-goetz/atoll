//! Fresh copies of the server directories that the user prepared for a
//! comparison. This program downloads nothing and accepts no licence.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};

/// Copy a prepared directory for one session, without anything an earlier
/// session left behind: worlds, which hold the player data, logs and the cache
/// of player names. The server generates its world again, as Atoll does.
pub(crate) fn copy(source: &Path, target: &Path) -> Result<PathBuf> {
    ensure!(
        source.is_dir(),
        "a prepared server directory does not exist"
    );
    ensure!(!target.exists(), "the copy of a server directory exists");
    copy_all(source, target, true)?;
    Ok(target.to_owned())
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
        "world" | "world_nether" | "world_the_end" | "logs" | "crash-reports" | "usercache.json"
    ) || name.ends_with(".log")
        || path.join("level.dat").exists()
}

#[cfg(test)]
mod tests {
    use super::*;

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
        ] {
            let path = source.join(file);
            std::fs::create_dir_all(path.parent().context("parent")?)?;
            std::fs::write(path, file)?;
        }
        let target = copy(&source, &directory.path().join("session"))?;
        let has = |file: &str| target.join(file).exists();
        assert!(has("paper.jar") && has("server.properties"));
        assert!(has("plugins/bStats/config.yml") && has("libraries/a/world/keep.jar"));
        for left in ["world", "arena", "logs", "paper.log", "usercache.json"] {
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
