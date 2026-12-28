//! Offline first-owner setup. The owner credential never appears in argv.

use std::{
    io::{self, BufRead, IsTerminal, Read},
    path::PathBuf,
};

use atoll_auth::Authenticator;
use atoll_control::{Boundary, ListNetworks, Query};
use atoll_store::{Storage, Store};
use atoll_types::{ApiError, ErrorCode};
use clap::{ArgMatches, Command, arg, value_parser};
use serde_json::{Value, json};

use crate::invalid;

pub(super) fn data_dir() -> clap::Arg {
    arg!(--"data-dir" <PATH> "Control data directory (defaults to ~/.atoll/control)")
        .value_parser(value_parser!(PathBuf))
}

pub(super) fn directory(args: &ArgMatches) -> Result<PathBuf, ApiError> {
    args.get_one::<PathBuf>("data-dir")
        .cloned()
        .or_else(|| std::env::home_dir().map(|home| home.join(".atoll/control")))
        .ok_or_else(|| invalid("Specify the control directory with --data-dir"))
}

pub(super) fn open_store(args: &ArgMatches) -> Result<Store, ApiError> {
    let data = directory(args)?;
    // Restrict newly created directories without changing existing permissions.
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&data)
            .map_err(|_| ApiError::new(ErrorCode::Unavailable, "Cannot create data directory"))?;
    }
    prepare(Store::open(data)?)
}

/// Bring an opened store up to date. Every command that opens one does this
/// first, and refuses migrations incompatible with this version.
pub(super) fn prepare(store: Store) -> Result<Store, ApiError> {
    store.check_restore()?;
    // Resume or run store migrations before anything reads the data.
    store.run_migrations(atoll_auth::STORE_MIGRATIONS)?;
    let applied = atoll_auth::privacy::Registry::default().replay(&store)?;
    if applied != 0 {
        tracing::info!(applied, "Replayed privacy erasures from backup");
    }
    if let Some(until) = store.read(atoll_auth::privacy::restore_review_until)?
        && until > atoll_types::Timestamp::now()
    {
        eprintln!(
            "Restored backup. Retention is paused for 24 hours after first start, until {until}. Review and renew any extended holds before then."
        );
    }
    atoll_ops::assistant::charge_lost_requests(&store)?;
    // Only the network directory is needed. Old events are never replayed.
    let now = atoll_types::Timestamp::now();
    store.write(|tx| {
        for network in (ListNetworks {}).query(tx, Boundary::Installation)? {
            atoll_store::insights::start(tx, network.id, now)?;
        }
        Ok(())
    })?;
    Ok(store)
}

pub(super) fn command() -> Command {
    Command::new("bootstrap")
        .about("Create the first owner once, while the control process is stopped")
        .after_help("Enter the password at the hidden prompt or pipe one line on stdin.")
        .arg(arg!(--handle <HANDLE> "Owner login handle").default_value("owner"))
        .arg(arg!(--"display-name" <NAME> "Owner display name (defaults to the handle)"))
        .arg(data_dir())
}

pub(super) fn run(args: &ArgMatches) -> Result<Value, ApiError> {
    let handle = args
        .get_one::<String>("handle")
        .ok_or_else(|| invalid("Missing owner handle"))?;
    let display = args.get_one::<String>("display-name").unwrap_or(handle);
    let password = read_password("Owner password: ")?;
    let auth = Authenticator::new(open_store(args)?);
    let id = auth.bootstrap(handle, display, &password)?;
    Ok(json!({ "account_id": id }))
}

/// Somebody who may open the data directory needs no other proof. It is the
/// way back in when nobody is left who could hand out a new password.
pub(super) fn reset_command() -> Command {
    Command::new("reset-password")
        .about("Choose a new password on this machine, while the control process is stopped")
        .after_help("Stop Atoll first. Enter the password twice at the hidden prompt, or pipe one line on stdin. Every open sign-in of this person ends. Tokens for programs keep working.")
        .arg(arg!(<NAME> "Sign-in name, such as owner"))
        .arg(data_dir())
}

pub(super) fn reset(args: &ArgMatches) -> Result<Value, ApiError> {
    let name = args
        .get_one::<String>("NAME")
        .ok_or_else(|| invalid("Name the person who signs in"))?;
    // A mistyped directory must not become a new, empty installation.
    if !directory(args)?.join(atoll_store::DATABASE).is_file() {
        return Err(invalid(
            "There is no Atoll installation in this directory. Name it with --data-dir",
        ));
    }
    let auth = Authenticator::new(open_store(args)?);
    auth.check_reset(name)?;
    let id = auth.reset_password(name, &read_password("New password: ")?)?;
    Ok(json!({ "account_id": id, "next": "Start Atoll again and sign in with the new password." }))
}

fn read_password(label: &str) -> Result<String, ApiError> {
    let password = secret(label)?;
    if io::stdin().is_terminal() && password != secret("Confirm password: ")? {
        return Err(invalid("Password confirmation did not match"));
    }
    Ok(password)
}

/// Read one secret at a hidden prompt, or as the next line of piped input.
pub(super) fn secret(label: &str) -> Result<String, ApiError> {
    if io::stdin().is_terminal() {
        return crate::session::prompt(label);
    }
    // Leave room for CRLF plus an extra byte so oversized input fails validation.
    let mut line = String::new();
    io::stdin()
        .lock()
        .take(1024 + 3)
        .read_line(&mut line)
        .map_err(|_| invalid("Cannot read the password from stdin"))?;
    if line.ends_with('\n') {
        line.pop();
        if line.ends_with('\r') {
            line.pop();
        }
    }
    Ok(line)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use atoll_store::{ReadTransaction, Table, WriteTransaction};

    use super::*;

    #[test]
    fn opening_the_store_charges_requests_of_a_stopped_process() {
        const LEDGER: Table<str, Value> = Table::new("assistant.ledger", 1);
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().canonicalize().unwrap();
        let left = json!({"tokens_used": 5, "cost_used_micros": 0, "tokens_reserved": 700,
            "cost_reserved_micros": 0, "uncertain_micros": 0, "requests": 2});
        Store::open(&data)
            .unwrap()
            .write(|tx| tx.put(LEDGER, "network", &left, None))
            .unwrap();
        let args = command()
            .try_get_matches_from([
                OsStr::new("bootstrap"),
                OsStr::new("--data-dir"),
                data.as_os_str(),
            ])
            .unwrap();
        let store = open_store(&args).unwrap();
        let row = store.read(|tx| tx.get(LEDGER, "network")).unwrap().unwrap();
        assert_eq!(row.value["tokens_used"], 705);
        assert_eq!(row.value["tokens_reserved"], 0);
    }
}
