//! Offline first-owner setup. The owner credential never appears in argv.

use std::{
    io::{self, BufRead, IsTerminal, Read},
    path::PathBuf,
};

use atoll_auth::Authenticator;
use atoll_store::Store;
use atoll_types::{ApiError, ErrorCode};
use clap::{ArgMatches, Command, arg, value_parser};
use console::Term;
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
    let store = Store::open(data)?;
    // Resume or run store migrations before anything reads the data.
    store.run_migrations(atoll_ops::STORE_MIGRATIONS)?;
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
    let password = read_password()?;
    let auth = Authenticator::new(open_store(args)?);
    let id = auth.bootstrap(handle, display, &password)?;
    Ok(json!({ "account_id": id }))
}

fn read_password() -> Result<String, ApiError> {
    let failed = |_| invalid("Cannot read the owner password");
    if io::stdin().is_terminal() {
        let terminal = Term::stderr();
        if !terminal.is_term() {
            return Err(invalid(
                "Use an interactive terminal or pipe one line on stdin",
            ));
        }
        terminal.write_str("Owner password: ").map_err(failed)?;
        let password = terminal.read_secure_line().map_err(failed)?;
        terminal.write_str("Confirm password: ").map_err(failed)?;
        if password != terminal.read_secure_line().map_err(failed)? {
            return Err(invalid("Password confirmation did not match"));
        }
        return Ok(password);
    }
    // Leave room for CRLF plus an extra byte so oversized input fails validation.
    let mut password = String::new();
    io::stdin()
        .lock()
        .take(1024 + 3)
        .read_line(&mut password)
        .map_err(failed)?;
    if password.ends_with('\n') {
        password.pop();
        if password.ends_with('\r') {
            password.pop();
        }
    }
    Ok(password)
}
