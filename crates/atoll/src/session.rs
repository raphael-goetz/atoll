//! Staff sign-in for the command line. The session secret lives in one file
//! that only its owner can read. It is never printed, logged or passed as an
//! argument.

use std::{
    collections::BTreeMap,
    env, fs,
    io::{self, ErrorKind, IsTerminal, Write},
    path::{Path, PathBuf},
};

use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode};
use clap::{ArgMatches, Command, arg};
use console::Term;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;

use crate::{bootstrap, invalid, remote};

/// The address `atoll up` and `atoll api serve` listen on by default.
const DEFAULT_SERVER: &str = "http://127.0.0.1:8080";

/// Name of the credential that `atoll auth login` saves.
const SAVED: &str = "saved session";

/// Sessions by server origin. No Debug impl, because it holds secrets.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Saved {
    /// Server of the last sign-in, used when a command names none.
    pub(super) current: Option<String>,
    sessions: BTreeMap<String, Session>,
}

#[derive(Serialize, Deserialize)]
struct Session {
    token: String,
    handle: String,
    account_id: String,
}

fn file() -> Result<PathBuf, ApiError> {
    env::home_dir()
        .filter(|home| !home.as_os_str().is_empty())
        .map(|home| home.join(".atoll/sessions.json"))
        .ok_or_else(|| {
            invalid("There is no home directory for saved sessions. Set HOME or ATOLL_SESSION")
        })
}

fn origin(server: &str) -> Result<String, ApiError> {
    Client::new(server)?;
    Url::parse(server)
        .map(|url| url.origin().ascii_serialization())
        .map_err(|_| invalid("Invalid server URL"))
}

/// What stands in the way of using the saved sessions.
enum Unusable {
    /// Other users could have read these sessions.
    Exposed(Saved),
    /// The content, and with it the list of servers, is lost.
    Damaged,
    Unreadable,
}

impl From<Unusable> for ApiError {
    fn from(problem: Unusable) -> Self {
        invalid(match problem {
            Unusable::Exposed(_) => {
                "Other users can read ~/.atoll/sessions.json. Run chmod 600 on it, then sign in again with atoll auth login"
            }
            Unusable::Damaged => {
                "~/.atoll/sessions.json is damaged. Run atoll auth login --server <URL> to replace it"
            }
            Unusable::Unreadable => "Cannot read ~/.atoll/sessions.json",
        })
    }
}

/// Whether another local user could have written the file, or put another one
/// in its place.
#[cfg(unix)]
fn others_can_change(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    [Some(path), path.parent()]
        .into_iter()
        .flatten()
        .any(|path| fs::metadata(path).is_ok_and(|data| data.permissions().mode() & 0o022 != 0))
}

#[cfg(not(unix))]
fn others_can_change(_: &Path) -> bool {
    false
}

impl Saved {
    /// Read the saved sessions. A missing file or home is an empty store.
    pub(super) fn load() -> Result<Self, ApiError> {
        match file() {
            Ok(path) => Ok(Self::read(&path)?),
            Err(_) => Ok(Self::default()),
        }
    }

    fn read(path: &Path) -> Result<Self, Unusable> {
        let text = match fs::read(path) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(_) => return Err(Unusable::Unreadable),
        };
        let saved = serde_json::from_slice(&text).map_err(|_| Unusable::Damaged)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(path)
                .map_err(|_| Unusable::Unreadable)?
                .permissions()
                .mode();
            if mode & 0o077 != 0 {
                return Err(Unusable::Exposed(saved));
            }
        }
        Ok(saved)
    }

    /// Change the file while no other command does: read it again under a
    /// lock, edit it and write it back. Nothing slow may run in `edit`.
    fn change<T>(
        path: &Path,
        edit: impl FnOnce(Result<Self, Unusable>) -> Result<(Self, T), ApiError>,
    ) -> Result<T, ApiError> {
        let failed = |_| ApiError::new(ErrorCode::Unavailable, "Cannot save the session");
        let dir = path
            .parent()
            .ok_or_else(|| invalid("Invalid session file"))?;
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(dir).map_err(failed)?;
        // The session file is replaced on each write, so it cannot carry the
        // lock itself. This one stays, and holds no content.
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path.with_extension("lock"))
            .map_err(failed)?;
        lock.lock().map_err(failed)?;
        let (saved, result) = edit(Self::read(path))?;
        saved.write(path)?;
        Ok(result)
    }

    /// Replace the file in one step. The temporary file is created private.
    fn write(&self, path: &Path) -> Result<(), ApiError> {
        let failed = |_| ApiError::new(ErrorCode::Unavailable, "Cannot save the session");
        let dir = path
            .parent()
            .ok_or_else(|| invalid("Invalid session file"))?;
        let mut file = tempfile::NamedTempFile::new_in(dir).map_err(failed)?;
        serde_json::to_writer(&mut file, self)
            .map_err(|_| ApiError::new(ErrorCode::Internal, "Cannot encode the session"))?;
        file.flush().map_err(failed)?;
        file.persist(path).map_err(|error| failed(error.error))?;
        Ok(())
    }

    /// The session for exactly this server. A secret never goes to another one.
    pub(super) fn token(&self, server: &str) -> Option<&str> {
        let session = self.sessions.get(&origin(server).ok()?)?;
        Some(session.token.as_str())
    }
}

pub(super) fn commands() -> [Command; 3] {
    let server = &["server"];
    [
        remote::options(
            Command::new("login")
                .about("Sign in to a running host and remember the session for later commands")
                .after_help("Enter the password at the hidden prompt, or pipe it as one line on stdin. Without --server or ATOLL_SERVER this signs in to http://127.0.0.1:8080. The session ends after 30 minutes without use or 12 hours in total.")
                .arg(arg!(--handle <HANDLE> "Sign-in name (prompt in a terminal, owner with piped input)"))
                .arg(arg!(--"second-factor" "Also ask for a second-factor code, or read it from the second line of stdin")),
            server,
        ),
        remote::options(
            Command::new("logout").about("End the current session and forget it"),
            server,
        ),
        remote::options(
            Command::new("status").about("Show which host and account later commands use"),
            server,
        ),
    ]
}

/// Run a sign-in command, or return `None` for another `auth` subcommand.
pub(super) async fn run(matches: &ArgMatches) -> Option<Result<Value, ApiError>> {
    let (name, args) = matches.subcommand_matches("auth")?.subcommand()?;
    Some(match name {
        "login" => login(matches, args).await,
        "logout" => logout(matches).await,
        "status" => status(matches).await,
        _ => return None,
    })
}

fn variable(name: &str) -> Option<String> {
    env::var(name).ok().filter(|value| !value.is_empty())
}

/// The server that the command or its environment names.
fn named(matches: &ArgMatches) -> Result<Option<String>, ApiError> {
    remote::option(matches, "server")
        .or_else(|| variable("ATOLL_SERVER"))
        .map(|server| origin(&server))
        .transpose()
}

/// The server for a sign-in and for the session it saves. A credential from
/// a variable never goes here: see [`owner_of`].
fn server(matches: &ArgMatches, saved: &Saved) -> Result<String, ApiError> {
    match (named(matches)?, &saved.current) {
        (Some(server), _) => Ok(server),
        (None, Some(server)) => origin(server),
        (None, None) => Ok(DEFAULT_SERVER.into()),
    }
}

/// The server for the credential in the variable `name`. Only the caller
/// knows which host issued it, so no other address may be guessed.
fn owner_of(name: &str, matches: &ArgMatches) -> Result<String, ApiError> {
    named(matches)?.ok_or_else(|| remote::unnamed_server(name))
}

fn overriding() -> Option<&'static str> {
    ["ATOLL_TOKEN", "ATOLL_SESSION"]
        .into_iter()
        .find(|name| variable(name).is_some())
}

fn sign_in_name(
    handle: Option<&str>,
    interactive: bool,
    ask: impl FnOnce(&str) -> io::Result<String>,
) -> Result<String, ApiError> {
    if let Some(name) = handle {
        return Ok(name.to_owned());
    }
    // Piped input starts with the password, even when no name was supplied.
    if interactive {
        let name = ask("Sign-in name [owner]: ")
            .map_err(|_| invalid("Cannot read the sign-in name from the terminal"))?;
        if !name.trim().is_empty() {
            return Ok(name.trim().to_owned());
        }
    }
    Ok("owner".into())
}

async fn login(matches: &ArgMatches, args: &ArgMatches) -> Result<Value, ApiError> {
    let path = file()?;
    // A damaged or exposed file must not block the sign-in that replaces it,
    // but the password goes to no address that is only a guess.
    let saved = Saved::read(&path);
    let server = match saved {
        Ok(_) | Err(Unusable::Exposed(_)) if others_can_change(&path) => named(matches)?
            .ok_or_else(|| {
                invalid(
                    "Other users can change ~/.atoll or the sessions.json in it, so the server saved there may not be yours. Name the server with --server or ATOLL_SERVER; the sign-in then replaces the file. Run chmod 700 ~/.atoll to close the directory",
                )
            })?,
        Ok(saved) | Err(Unusable::Exposed(saved)) => server(matches, &saved)?,
        Err(Unusable::Damaged | Unusable::Unreadable) => named(matches)?.ok_or_else(|| {
            invalid(
                "Cannot read the server of the last sign-in from ~/.atoll/sessions.json. Name the server with --server or ATOLL_SERVER; the sign-in then replaces the file",
            )
        })?,
    };
    let terminal = Term::stderr();
    let handle = sign_in_name(
        args.get_one::<String>("handle").map(String::as_str),
        io::stdin().is_terminal() && terminal.is_term(),
        |label| {
            terminal.write_str(label)?;
            terminal.read_line()
        },
    )?;
    let mut input = json!({"handle": handle, "password": bootstrap::secret(&format!("Password for {handle} at {server}: "))?});
    if args.get_flag("second-factor") {
        input["second_factor"] = json!(bootstrap::secret("Second-factor code: ")?);
    }
    let client = Client::new(&server)?;
    let refused = |error: ApiError| {
        if error.code == ErrorCode::Unauthorized {
            error.with_guidance("Check --handle, the password and any second factor.")
        } else {
            error
        }
    };
    let plan = client.plan("auth.login", &input).await.map_err(refused)?;
    let issued: Value = client
        .apply("auth.login", &input, plan.plan_id, None)
        .await
        .map_err(refused)?
        .output;
    let field = |name: &str| {
        issued[name]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "The host returned no session"))
    };
    let account_id = field("account_id")?;
    let token = field("token")?;
    let session = Session {
        token: token.clone(),
        handle: handle.clone(),
        account_id: account_id.clone(),
    };
    let kept = Saved::change(&path, |saved| Ok(replace(saved, &server, session)));
    let (replaced, lost) = match kept {
        Ok(kept) => kept,
        Err(error) => {
            // Nobody can use a session that was not saved.
            let _ = end(&server, token).await;
            return Err(error);
        }
    };
    // Only now is there a new session to work with. The old one may have
    // ended by itself, and a failure here must not hide the sign-in.
    let ended = match replaced {
        Some(old) => match end(&server, old.token).await {
            Ok(()) => None,
            Err(error) if error.code == ErrorCode::Unauthorized => None,
            Err(_) => Some(
                "The session this sign-in replaced could not be ended. It ends on the host after 30 minutes without use.",
            ),
        },
        None => None,
    };
    if let Some(name) = overriding()
        && io::stderr().is_terminal()
    {
        let _ = writeln!(
            io::stderr().lock(),
            "{name} is set and overrides this session. Unset it to use the sign-in."
        );
    }
    Ok(report(json!({
        "signed_in": true, "server": server, "handle": handle, "account_id": account_id,
        "overridden_by": overriding(), "sessions_not_kept": lost, "note": ended,
    })))
}

/// Put a new session into the file. Returns the session it replaces, and a
/// text about sessions of other servers that could not be kept.
fn replace(
    saved: Result<Saved, Unusable>,
    server: &str,
    session: Session,
) -> (Saved, (Option<Session>, Option<String>)) {
    let (mut saved, replaced, lost) = match saved {
        Ok(mut saved) => {
            let replaced = saved.sessions.remove(server);
            (saved, replaced, None)
        }
        Err(Unusable::Exposed(mut old)) => {
            let replaced = old.sessions.remove(server);
            let servers: Vec<_> = old.sessions.into_keys().collect();
            let lost = (!servers.is_empty()).then(|| {
                format!(
                    "Other users could read the file, so the sessions for these servers were removed: {}. Sign in there again; the old sessions end after 30 minutes without use.",
                    servers.join(", ")
                )
            });
            (Saved::default(), replaced, lost)
        }
        Err(Unusable::Damaged | Unusable::Unreadable) => (
            Saved::default(),
            None,
            Some("The file could not be read, so the sessions for all other servers were lost. Sign in there again; the old sessions end after 30 minutes without use.".into()),
        ),
    };
    saved.sessions.insert(server.to_owned(), session);
    saved.current = Some(server.to_owned());
    (saved, (replaced, lost))
}

/// Leave out what does not apply instead of printing null.
fn report(mut value: Value) -> Value {
    if let Some(fields) = value.as_object_mut() {
        fields.retain(|_, field| !field.is_null());
    }
    value
}

fn signed_out(server: &str) -> ApiError {
    ApiError::new(
        ErrorCode::Unauthorized,
        format!("You are not signed in to {server}"),
    )
    .with_guidance(format!("Run atoll auth login --server {server}"))
}

async fn logout(matches: &ArgMatches) -> Result<Value, ApiError> {
    // The variable wins here as in every other command.
    if let Some(token) = variable("ATOLL_SESSION") {
        let server = owner_of("ATOLL_SESSION", matches)?;
        end(&server, token)
            .await
            .map_err(|error| rejected(error, &server, "ATOLL_SESSION"))?;
        return Ok(json!({"signed_out": true, "server": server, "ended_on_host": true}));
    }
    let server = server(matches, &Saved::load()?)?;
    // Forget the secret first, so it is gone even if the host is away.
    let session = Saved::change(&file()?, |saved| {
        let mut saved = saved?;
        let session = saved
            .sessions
            .remove(&server)
            .ok_or_else(|| signed_out(&server))?;
        if saved.current.as_ref() == Some(&server) {
            saved.current = None;
        }
        Ok((saved, session))
    })?;
    let ended = match end(&server, session.token).await {
        Ok(()) => true,
        // This host issued the session and had already ended it.
        Err(error) => error.code == ErrorCode::Unauthorized,
    };
    Ok(report(json!({
        "signed_out": true, "server": server, "ended_on_host": ended,
        "note": (!ended).then_some("The host did not answer. The session is forgotten here and ends there after 30 minutes without use."),
    })))
}

/// End one session on the host that issued it.
async fn end(server: &str, token: String) -> Result<(), ApiError> {
    let client = Client::new(server)?.cookie(token);
    let plan = client.plan("auth.logout", &json!({})).await?;
    client
        .apply::<Value>("auth.logout", &json!({}), plan.plan_id, None)
        .await?;
    Ok(())
}

/// Say which credential the host refused, without naming its value.
fn rejected(error: ApiError, server: &str, source: &str) -> ApiError {
    if error.code != ErrorCode::Unauthorized {
        return error;
    }
    let mut refused = signed_out(server);
    refused.message = format!("{server} does not accept the {source}");
    if source == SAVED {
        refused
    } else {
        refused.with_guidance(remote::replace_advice(source))
    }
}

async fn status(matches: &ArgMatches) -> Result<Value, ApiError> {
    let saved;
    let (server, token, source, session) =
        match (variable("ATOLL_TOKEN"), variable("ATOLL_SESSION")) {
            (Some(_), Some(_)) => {
                return Err(invalid(
                    "ATOLL_TOKEN and ATOLL_SESSION are both set. Unset one of them",
                ));
            }
            (Some(token), None) => (
                owner_of("ATOLL_TOKEN", matches)?,
                token,
                "ATOLL_TOKEN",
                None,
            ),
            (None, Some(token)) => (
                owner_of("ATOLL_SESSION", matches)?,
                token,
                "ATOLL_SESSION",
                None,
            ),
            (None, None) => {
                saved = Saved::load()?;
                let server = server(matches, &saved)?;
                let session = saved
                    .sessions
                    .get(&server)
                    .ok_or_else(|| signed_out(&server))?;
                (server, session.token.clone(), SAVED, Some(session))
            }
        };
    let client = Client::new(&server)?;
    let client = if source == "ATOLL_TOKEN" {
        client.bearer(token)
    } else {
        client.cookie(token)
    };
    client
        .discover_page(None)
        .await
        .map_err(|error| rejected(error, &server, source))?;
    Ok(report(json!({
        "signed_in": true, "server": server, "credential": source,
        "handle": session.map(|s| &s.handle), "account_id": session.map(|s| &s.account_id),
    })))
}

/// Ask for one secret on the terminal without echo.
pub(super) fn prompt(label: &str) -> Result<String, ApiError> {
    let failed = |_| invalid("Cannot read from the terminal");
    let terminal = Term::stderr();
    if !terminal.is_term() {
        return Err(invalid(
            "Use an interactive terminal or pipe one line on stdin",
        ));
    }
    terminal.write_str(label).map_err(failed)?;
    terminal.read_secure_line().map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_terminal_without_a_handle_asks_for_a_sign_in_name() {
        for (answer, expected) in [("", "owner"), (" builder ", "builder")] {
            let name = sign_in_name(None, true, |label| {
                assert_eq!(label, "Sign-in name [owner]: ");
                Ok(answer.into())
            });
            assert_eq!(name.unwrap(), expected);
        }
        assert!(sign_in_name(None, true, |_| Err(io::Error::other("closed"))).is_err());
        let skip =
            |_: &str| -> io::Result<String> { panic!("the first input line is the password") };
        assert_eq!(sign_in_name(None, false, skip).unwrap(), "owner");
        for interactive in [true, false] {
            assert_eq!(
                sign_in_name(Some("builder"), interactive, skip).unwrap(),
                "builder"
            );
        }
    }

    fn session(token: &str) -> Session {
        Session {
            token: token.into(),
            handle: "owner".into(),
            account_id: "acc".into(),
        }
    }

    #[test]
    fn sessions_are_private_and_bound_to_their_server() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new/sessions.json");
        assert!(Saved::read(&path).ok().unwrap().current.is_none());
        let mut saved = Saved::default();
        saved
            .sessions
            .insert("https://a.test".into(), session("one"));
        Saved::change(&path, |_| Ok((saved, ()))).unwrap();
        let read = Saved::read(&path).ok().unwrap();
        assert_eq!(read.token("https://a.test:443/"), Some("one"));
        assert_eq!(read.token("https://b.test"), None);
        assert_eq!(read.token("http://a.test"), None);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&path), 0o600);
            assert_eq!(mode(path.parent().unwrap()), 0o700);
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
            let error = ApiError::from(Saved::read(&path).err().unwrap());
            assert!(error.message.contains("chmod 600"));
        }
    }

    #[test]
    fn a_change_starts_from_what_is_in_the_file_now() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.json");
        let login = |server: &'static str, token: &'static str| {
            Saved::change(&path, move |saved| {
                Ok(replace(saved, server, session(token)))
            })
            .unwrap()
        };
        // Many sign-ins at once: each one keeps what the others wrote.
        std::thread::scope(|threads| {
            for server in ["https://a.test", "https://b.test", "https://c.test"] {
                threads.spawn(move || login(server, "first"));
            }
        });
        let saved = Saved::read(&path).ok().unwrap();
        assert_eq!(saved.sessions.len(), 3);

        // A second sign-in hands back the session it replaces.
        let (replaced, lost) = login("https://a.test", "second");
        assert_eq!(replaced.unwrap().token, "first");
        assert!(lost.is_none());
        // One that fails leaves the file as it was.
        let failed = Saved::change(&path, |_| Err::<(Saved, ()), _>(invalid("no")));
        assert!(failed.is_err());
        let saved = Saved::read(&path).ok().unwrap();
        assert_eq!(saved.token("https://a.test"), Some("second"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
            let (replaced, lost) = login("https://a.test", "third");
            assert_eq!(replaced.unwrap().token, "second");
            let lost = lost.unwrap();
            assert!(lost.contains("https://b.test") && lost.contains("https://c.test"));
            assert!(!lost.contains("first"));
        }
        fs::write(&path, "{").unwrap();
        let (replaced, lost) = login("https://a.test", "fourth");
        assert!(replaced.is_none());
        assert!(lost.unwrap().contains("all other servers"));
    }
}
