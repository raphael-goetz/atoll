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

/// The data directory as a path that works from every folder.
pub(super) fn absolute(args: &ArgMatches) -> Result<PathBuf, ApiError> {
    std::path::absolute(directory(args)?)
        .map_err(|_| invalid("Specify the control directory with --data-dir"))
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

/// Sign-in name of the account that the first start creates.
const FIRST: &str = "owner";
/// How often a person may choose a password before the start gives up.
const TRIES: usize = 3;

/// Let the person at the terminal choose the owner's password on the first
/// start. Without a terminal nothing is asked and the installation has no owner.
pub(super) fn first_owner(auth: &Authenticator, json: bool) -> Result<(), ApiError> {
    if json || !io::stdin().is_terminal() || !io::stderr().is_terminal() || auth.owner_exists()? {
        return Ok(());
    }
    choose_password(auth, secret, |line| eprintln!("{line}"))
}

fn choose_password(
    auth: &Authenticator,
    mut ask: impl FnMut(&str) -> Result<String, ApiError>,
    mut say: impl FnMut(&str),
) -> Result<(), ApiError> {
    for _ in 0..TRIES {
        let password = zeroize::Zeroizing::new(ask(
            "Choose a password for Studio (you sign in as owner): ",
        )?);
        let repeated = zeroize::Zeroizing::new(ask("Once more: ")?);
        if password != repeated {
            say("The two passwords are different. Try again.");
            continue;
        }
        match auth.bootstrap(FIRST, FIRST, &password) {
            Ok(_) => return Ok(()),
            Err(error) if error.code == ErrorCode::InvalidInput => {
                say(&format!("{}. Try again.", error.message));
            }
            Err(error) => return Err(error),
        }
    }
    Err(invalid(
        "No password was set. Start Atoll again to choose one",
    ))
}

/// The name the first owner signs in with, for the person at this machine.
pub(super) fn owner_name(auth: &Authenticator) -> Result<Option<String>, ApiError> {
    use atoll_ops::moderation_staff::StaffAccounts;
    let Some(owner) = auth.bootstrap_owner()? else {
        return Ok(None);
    };
    Ok(auth
        .names(owner)?
        .and_then(|names| names.into_iter().next()))
}

/// One word of a shell command that a person can copy, including spaces and
/// apostrophes.
pub(super) fn quoted(word: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-:=+,@%".contains(c);
    if !word.is_empty() && word.chars().all(plain) {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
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

    fn choose(
        answers: &[&str],
    ) -> (
        Result<(), ApiError>,
        Vec<String>,
        Authenticator,
        tempfile::TempDir,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let auth = Authenticator::new(Store::open(dir.path()).unwrap());
        let mut answers = answers.iter();
        let mut said = Vec::new();
        let result = choose_password(
            &auth,
            |_| Ok((*answers.next().expect("asked too often")).to_owned()),
            |line| said.push(line.to_owned()),
        );
        assert!(answers.next().is_none(), "asked too rarely");
        (result, said, auth, dir)
    }

    #[test]
    fn a_first_start_asks_again_until_the_password_fits_and_creates_the_owner() {
        let good = "a long enough password";
        let (result, said, auth, _dir) =
            choose(&["short", "short", good, "another one", good, good]);
        result.unwrap();
        assert_eq!(said.len(), 2, "{said:?}");
        assert!(said[0].contains("at least 12 characters"), "{said:?}");
        assert!(said[1].contains("different"), "{said:?}");
        assert!(!said.concat().contains(good));
        assert_eq!(owner_name(&auth).unwrap().as_deref(), Some("owner"));
        auth.login("owner", good, "test").unwrap();
    }

    #[test]
    fn three_refusals_end_the_start_without_an_owner() {
        let (result, said, auth, _dir) = choose(&["short", "short", "a", "b", "", ""]);
        assert_eq!(result.unwrap_err().code, ErrorCode::InvalidInput);
        assert_eq!(said.len(), 3);
        assert_eq!(owner_name(&auth).unwrap(), None);
    }

    #[test]
    fn copied_commands_survive_spaces_and_apostrophes() {
        assert_eq!(quoted("/srv/atoll-1"), "/srv/atoll-1");
        assert_eq!(quoted("/my games/it's"), r"'/my games/it'\''s'");
        assert_eq!(quoted("$HOME;ls"), "'$HOME;ls'");
        assert_eq!(quoted(""), "''");
    }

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
