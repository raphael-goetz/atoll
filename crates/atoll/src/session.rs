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

impl Saved {
    /// Read the saved sessions. A missing file or home is an empty store.
    pub(super) fn load() -> Result<Self, ApiError> {
        file().map_or_else(|_| Ok(Self::default()), |path| Self::read(&path))
    }

    fn read(path: &Path) -> Result<Self, ApiError> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(_) => return Err(invalid("Cannot read ~/.atoll/sessions.json")),
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(path)
                .map_err(|_| invalid("Cannot read ~/.atoll/sessions.json"))?
                .permissions()
                .mode();
            if mode & 0o077 != 0 {
                return Err(invalid(
                    "Other users can read ~/.atoll/sessions.json. Run chmod 600 on it, then sign in again with atoll auth login",
                ));
            }
        }
        serde_json::from_str(&text).map_err(|_| {
            invalid("~/.atoll/sessions.json is damaged. Remove it and run atoll auth login")
        })
    }

    /// Replace the file in one step. The temporary file is created private.
    fn write(&self, path: &Path) -> Result<(), ApiError> {
        let failed = |_| ApiError::new(ErrorCode::Unavailable, "Cannot save the session");
        let dir = path
            .parent()
            .ok_or_else(|| invalid("Invalid session file"))?;
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(dir).map_err(failed)?;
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
                .arg(arg!(--handle <HANDLE> "Staff login handle").default_value("owner"))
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

async fn login(matches: &ArgMatches, args: &ArgMatches) -> Result<Value, ApiError> {
    let path = file()?;
    // A damaged or exposed file must not block the sign-in that replaces it.
    let mut saved = Saved::load().unwrap_or_default();
    let server = server(matches, &saved)?;
    let handle = args
        .get_one::<String>("handle")
        .ok_or_else(|| invalid("Missing handle"))?;
    let mut input = json!({"handle": handle, "password": bootstrap::secret("Password: ")?});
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
    saved.sessions.insert(
        server.clone(),
        Session {
            token: field("token")?,
            handle: handle.clone(),
            account_id: account_id.clone(),
        },
    );
    saved.current = Some(server.clone());
    saved.write(&path)?;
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
        "overridden_by": overriding(),
    })))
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
    let mut saved = Saved::load()?;
    let server = server(matches, &saved)?;
    let session = saved
        .sessions
        .remove(&server)
        .ok_or_else(|| signed_out(&server))?;
    if saved.current.as_ref() == Some(&server) {
        saved.current = None;
    }
    // Forget the secret first, so it is gone even if the host is away.
    saved.write(&file()?)?;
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
    let mut error = signed_out(server);
    error.message = format!("{server} does not accept the {source}");
    error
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
                (
                    server,
                    session.token.clone(),
                    "saved session",
                    Some(session),
                )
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
        assert!(Saved::read(&path).unwrap().current.is_none());
        let mut saved = Saved::default();
        saved
            .sessions
            .insert("https://a.test".into(), session("one"));
        saved.write(&path).unwrap();
        let read = Saved::read(&path).unwrap();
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
            let error = Saved::read(&path).err().unwrap();
            assert!(error.message.contains("chmod 600"));
        }
    }
}
