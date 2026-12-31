//! A right belongs to the part that introduces it. Staff hold it by name.
#![cfg(test)]
#![cfg(unix)]

use std::{collections::BTreeSet, fs};

use atoll_part::{Checked, check, check_with};
use tempfile::TempDir;

/// One event is enough to introduce a right.
fn folder(id: &str, event: &str, right: &str) -> TempDir {
    let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let manifest = format!(
        r#"
format=1
id="{id}"
version="1.0.0"
host="^1"
rights=["{right}"]
provide=[{{kind="event",id="{event}",file="event.json",right="{right}"}}]
"#
    );
    fs::write(dir.path().join("part.toml"), manifest).unwrap();
    fs::write(
        dir.path().join("event.json"),
        r#"{"version":1,"json_schema":{"type":"object","properties":{},"additionalProperties":false}}"#,
    )
    .unwrap();
    dir
}

fn refused(dir: &TempDir, set: &[Checked], message: &str) {
    let errors = check_with(dir.path(), set).unwrap_err();
    assert!(
        errors.iter().any(|e| e.message.contains(message)),
        "{errors:#?}"
    );
}

#[test]
fn a_right_has_one_owner_and_stays_out_of_atolls_own_names() {
    let trail = folder("trail.quests", "trail.finished", "trail.finished.read");
    let quests = check(trail.path()).unwrap();
    assert_eq!(
        quests.documents.rights,
        BTreeSet::from(["trail.finished.read".to_owned()])
    );
    // Asking for a right of Atoll defines nothing.
    let news = |right| folder("team.news", "news.posted", right);
    let plain = check(news("content.read").path()).unwrap();
    assert!(plain.documents.rights.is_empty());
    for right in ["atoll.news", "players.news", "auth.news", "ops.production"] {
        refused(&news(right), &[], "Atoll keeps names");
    }

    let set = [quests];
    for right in [
        "trail.finished.read",
        "trail.finished.write",
        "trail.quests.write",
    ] {
        refused(&news(right), &set, "belongs to trail.quests");
    }
    check_with(news("news.read").path(), &set).unwrap();
    // Whoever came first cannot hold a name of the part that comes later.
    let early = [check(news("trail.finished.write").path()).unwrap()];
    refused(&trail, &early, "team.news defines the right");
}
