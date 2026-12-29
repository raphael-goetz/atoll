//! Offline backup commands: recovery key creation and restore. Neither needs a
//! running Atoll, and the recovery key never passes through the API.

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use atoll_store::backup::{BackupError, RecoveryKey, Repository};
use atoll_types::{ApiError, ErrorCode};
use clap::{ArgMatches, Command, arg, value_parser};
use serde_json::{Value, json};

use crate::{bootstrap, invalid};

pub(super) fn command() -> Command {
    Command::new("backup")
        .about("Offline backup tools")
        .subcommand_required(true)
        .subcommand(
            Command::new("keygen")
                .about("Create the recovery key once and print its public recipient")
                .after_help(
                    "Keep the key file offline and away from the data directory and the backup \
                     repository. Without it no backup can be restored, and Atoll cannot recreate it.",
                )
                .arg(
                    arg!(--out <PATH> "New file for the recovery key, outside the data directory")
                        .value_parser(value_parser!(PathBuf))
                        .required(true),
                )
                .arg(bootstrap::data_dir()),
        )
}

pub(super) fn restore_command() -> Command {
    Command::new("restore")
        .about("Restore a backup generation into an empty directory, with Atoll stopped")
        .after_help(
            "Use --list to find a generation offline and --verify-only to check it with the key. \
             After recovery start Atoll with --data-dir pointing at the target.",
        )
        .arg(
            arg!(--repository <PATH> "Backup repository directory")
                .value_parser(value_parser!(PathBuf))
                .required(true),
        )
        .arg(
            arg!(--list "List generation IDs and unreadable manifests without a recovery key")
                .conflicts_with_all(["target", "generation", "verify-only", "recovery-key"]),
        )
        .arg(
            arg!(--"recovery-key" <PATH> "Recovery key file from atoll backup keygen")
                .value_parser(value_parser!(PathBuf))
                .required_unless_present("list"),
        )
        .arg(
            arg!(--target <PATH> "Empty or new data directory to restore into")
                .value_parser(value_parser!(PathBuf))
                .required_unless_present_any(["verify-only", "list"]),
        )
        .arg(arg!(--generation <ID> "Generation to restore (defaults to the newest)"))
        .arg(arg!(--"allow-missing-erasures" "Accept the risk of restoring erased data if the erasure list cannot be verified"))
        .arg(arg!(--"verify-only" "Decrypt and check the generation without writing anything"))
}

fn failed(error: BackupError) -> ApiError {
    let code = match error {
        BackupError::TargetNotEmpty
        | BackupError::TargetInRepository
        | BackupError::InvalidRecoveryKey
        | BackupError::WrongRecoveryKey
        | BackupError::NotARepository => ErrorCode::InvalidInput,
        BackupError::UnknownGeneration(_) | BackupError::Empty => ErrorCode::NotFound,
        _ => ErrorCode::Unavailable,
    };
    ApiError::new(code, error.to_string())
}

fn inside(path: &Path, dir: &Path) -> bool {
    let resolve = |p: &Path| {
        p.canonicalize().ok().or_else(|| {
            let parent = p.parent()?.canonicalize().ok()?;
            Some(parent.join(p.file_name()?))
        })
    };
    match (resolve(path), dir.canonicalize().ok()) {
        (Some(path), Some(dir)) => path.starts_with(dir),
        _ => false,
    }
}

pub(super) fn keygen(args: &ArgMatches) -> Result<Value, ApiError> {
    let out = args
        .get_one::<PathBuf>("out")
        .ok_or_else(|| invalid("Specify --out"))?;
    let data = bootstrap::directory(args)?;
    if inside(out, &data) {
        return Err(invalid(
            "Write the recovery key outside the data directory, ideally to removable or offline storage",
        ));
    }
    let key = RecoveryKey::generate().map_err(failed)?;
    save_key(out, |file| file.write_all(key.encode().as_bytes()))?;
    Ok(json!({
        "recipient": key.recipient().to_string(),
        "next": "Pass the recipient to backup.configure. Keep the key file offline: losing it makes every backup unrecoverable.",
    }))
}

fn save_key(
    out: &Path,
    write: impl FnOnce(&mut fs::File) -> std::io::Result<()>,
) -> Result<(), ApiError> {
    let dir = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let failed = |_| invalid("Cannot write the recovery key file");
    #[cfg(unix)]
    let parent = fs::File::open(dir).map_err(failed)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(failed)?;
    write(tmp.as_file_mut()).map_err(failed)?;
    tmp.as_file().sync_all().map_err(failed)?;
    tmp.persist_noclobber(out).map_err(|e| {
        if e.error.kind() == std::io::ErrorKind::AlreadyExists {
            invalid("The recovery key file already exists. Keys are never overwritten")
        } else {
            failed(e.error)
        }
    })?;
    #[cfg(unix)]
    parent.sync_all().map_err(|_| {
        ApiError::new(
            ErrorCode::Unavailable,
            "The key was created, but the directory could not be synced. Keep the file",
        )
    })?;
    Ok(())
}

pub(super) fn restore(args: &ArgMatches) -> Result<Value, ApiError> {
    let path = |name| {
        args.get_one::<PathBuf>(name)
            .ok_or_else(|| invalid("Missing a required path"))
    };
    let repository = Repository::open(path("repository")?).map_err(failed)?;
    if args.get_flag("list") {
        let inventory = repository.catalogue().map_err(failed)?;
        return Ok(json!({
            "generations": inventory.summaries().collect::<Vec<_>>(),
            "unreadable": inventory.unreadable(),
        }));
    }
    let key_file = path("recovery-key")?;
    let text = match fs::read_to_string(key_file) {
        Ok(text) => zeroize::Zeroizing::new(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(invalid(
                "The recovery key file does not exist. Without the recovery key a backup cannot be restored",
            ));
        }
        Err(_) => return Err(invalid("Cannot read the recovery key file")),
    };
    let key = RecoveryKey::parse(&text).map_err(failed)?;
    let generation = args.get_one::<String>("generation").map(String::as_str);
    let allow_missing = args.get_flag("allow-missing-erasures");
    if args.get_flag("verify-only") {
        let report = match generation {
            Some(id) => repository.verify(id, Some(&key)),
            None => repository.verify_latest(Some(&key)),
        }
        .map_err(failed)?;
        if !report.problems.is_empty() {
            return Err(failed(BackupError::Damaged(report.problems)));
        }
        let mut result =
            serde_json::to_value(&report).map_err(|_| invalid("Cannot encode the report"))?;
        match repository.verify_erasures(&report.generation, &key) {
            Ok(count) => result["erasures_to_replay"] = json!(count),
            Err(BackupError::ErasureList) if allow_missing => {
                result["erasure_warning"] = json!(
                    "Erasure list unavailable. Restoring this generation could bring erased data back."
                );
            }
            Err(error) => return Err(failed(error)),
        }
        return Ok(result);
    }
    let target = path("target")?;
    let report = repository
        .restore_with_options(generation, &key, target, allow_missing)
        .map_err(failed)?;
    serde_json::to_value(report).map_err(|_| invalid("Cannot encode the report"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_write_leaves_the_key_name_free() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("key");
        assert!(
            save_key(&out, |f| {
                f.write_all(b"x")?;
                Err(std::io::Error::other("short write"))
            })
            .is_err()
        );
        assert!(!out.exists());
        save_key(&out, |f| f.write_all(b"complete")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&out).unwrap().permissions().mode() & 0o077, 0);
        }
        assert!(save_key(&out, |f| f.write_all(b"other")).is_err());
        assert_eq!(fs::read(out).unwrap(), b"complete");
    }
}
