//! Local profile selection and interactive delegation. Profiles contain a
//! credential source, never the credential or a staff-session fallback.

use std::{
    env, fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use atoll_auth::Authenticator;
use atoll_ops::{
    PrincipalKind, Registry,
    auth::{Contract, CreateToken},
};
use atoll_store::Store;
use atoll_types::{ApiError, CallRequest, ErrorCode, Mode, Scope, Timestamp};
use clap::{ArgAction, ArgGroup, ArgMatches, Command, arg, value_parser};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    invalid,
    remote::{self, Remote},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    scope: Scope,
    audience: PrincipalKind,
    token_env: String,
    data_dir: Option<PathBuf>,
    server: Option<String>,
}

pub(super) fn command() -> Command {
    Command::new("mcp")
        .about("Serve MCP over authenticated standard input and output")
        .arg(arg!(--stdio "Use standard input and output (default)"))
        .arg(
            arg!(--profile <NAME> "Name under ~/.atoll/profiles or absolute TOML file")
                .default_value("default"),
        )
}

pub(super) fn agent_command() -> Command {
    let create = Command::new("create")
        .about("Issue a scoped agent credential after a staff review. Displays it once")
        .arg(arg!(--label <NAME> "Label for the staff token inventory").required(true))
        .arg(
            arg!(--capability <GRANT> "Exact delegated capability, repeat for each grant")
                .required(true)
                .action(ArgAction::Append),
        )
        .arg(
            arg!(--"expires-at" <UTC> "Expiry in RFC 3339 format")
                .required(true)
                .value_parser(value_parser!(Timestamp)),
        )
        .arg(arg!(--plan "Print the plan for a scripted review instead of asking"))
        .arg(arg!(--apply <PLAN_ID> "Apply a plan that --plan printed"))
        .arg(
            arg!(--"approve-plan" <DIGEST> "Confirm the reviewed plan by its digest")
                .requires("apply"),
        )
        .group(ArgGroup::new("execution").args(["plan", "apply"]))
        .after_help("Sign in with atoll auth login first. --scope is required and is the exact scope of the new credential. By default the command shows the plan and asks you to type apply. A script runs it with --plan, checks the plan, then runs the same command with --apply <PLAN_ID> --approve-plan <DIGEST>.");
    let agent = Command::new("agent")
        .about("Manage delegated agent credentials")
        .subcommand_required(true)
        .subcommand(
            Command::new("token")
                .about("Issue agent credentials")
                .subcommand_required(true)
                .subcommand(create),
        );
    remote::options(agent, &["server", "scope"])
}

pub(super) async fn issue(matches: &ArgMatches) -> Result<Value, ApiError> {
    let args = matches
        .subcommand_matches("agent")
        .and_then(|a| a.subcommand_matches("token"))
        .and_then(|t| t.subcommand_matches("create"))
        .ok_or_else(|| invalid("Choose agent token create"))?;
    let scope: Scope = remote::option(matches, "scope")
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .ok_or_else(|| invalid("Supply an exact delegation --scope in JSON"))?;
    let remote =
        Remote::from_args(matches)?.ok_or_else(|| invalid("Supply --server or ATOLL_SERVER"))?;
    let capabilities: Vec<_> = args
        .get_many::<String>("capability")
        .into_iter()
        .flatten()
        .collect();
    let input = json!({
        "kind":"agent", "scope":scope, "capabilities":capabilities,
        "label":args.get_one::<String>("label"), "expires_at":args.get_one::<Timestamp>("expires-at"),
    });
    let mut request = CallRequest {
        input,
        ..Default::default()
    };
    let mut result = if args.get_flag("plan") {
        request.mode = Mode::Plan;
        remote.approve(CreateToken::NAME, None, &request).await?
    } else if let Some(id) = args.get_one::<String>("apply") {
        request.mode = Mode::Apply;
        request.plan_id = Some(id.parse().map_err(|_| invalid("Invalid plan ID"))?);
        let digest = args.get_one::<String>("approve-plan");
        remote.approve(CreateToken::NAME, digest, &request).await?
    } else {
        remote.review(CreateToken::NAME, request).await?
    };
    Ok(result["output"].take())
}

fn profile_path(value: &str) -> Result<PathBuf, ApiError> {
    if Path::new(value).is_absolute() {
        return Ok(value.into());
    }
    if value.is_empty()
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(invalid("Supply a profile name or absolute TOML path"));
    }
    env::home_dir()
        .map(|dir| dir.join(".atoll/profiles").join(format!("{value}.toml")))
        .ok_or_else(|| invalid("Specify an absolute profile file"))
}

fn read_profile(args: &ArgMatches) -> Result<Profile, ApiError> {
    let profile = args
        .get_one::<String>("profile")
        .ok_or_else(|| invalid("Missing profile"))?;
    let path = profile_path(profile)?;
    let raw = fs::read_to_string(path).map_err(|_| invalid("Cannot read the MCP profile"))?;
    // A parse error may contain a line of the profile. Never print it verbatim.
    let profile: Profile = toml::from_str(&raw).map_err(|_| invalid("Invalid MCP profile"))?;
    if !matches!(profile.audience, PrincipalKind::Agent | PrincipalKind::Api)
        || profile.token_env.is_empty()
        || !profile
            .token_env
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err(invalid(
            "Choose an API or agent audience and token environment variable",
        ));
    }
    Ok(profile)
}

pub(super) async fn run(registry: Registry, args: &ArgMatches) -> Result<(), ApiError> {
    let profile = read_profile(args)?;
    let token = env::var(&profile.token_env)
        .ok()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::new(ErrorCode::Unauthorized, "MCP credential unavailable"))?;
    let failed = |_| ApiError::new(ErrorCode::Unavailable, "MCP connection stopped");
    match (profile.server, profile.data_dir) {
        (Some(server), None) if profile.audience == PrincipalKind::Agent => {
            if !atoll_auth::looks_like_agent_token(&token) {
                return Err(ApiError::new(
                    ErrorCode::Unauthorized,
                    "Expected an agent credential",
                ));
            }
            atoll_mcp::serve_hosted_stdio(&server, token, &profile.scope)
                .await
                .map_err(failed)
        }
        (None, Some(data)) if data.is_absolute() && data.is_dir() => {
            let store = Store::open(data)?;
            atoll_ops::assistant::charge_lost_requests(&store)?;
            let auth = Authenticator::new(store.clone());
            let principal = auth.authenticate_mcp(&token, profile.audience, profile.scope)?;
            drop(token);
            let games = crate::games::lab(&store)?;
            let ctx = auth.context(principal).with_service(games.clone());
            let registry = Arc::new(registry);
            tokio::select! {
                result = atoll_mcp::serve_stdio(registry.clone(), ctx) => result.map_err(failed),
                result = registry.clone().run_jobs(store, move |owner| Ok(auth.job_context(owner)?.with_service(games.clone()))) => result,
            }
        }
        _ => Err(invalid(
            "Set either an existing absolute data_dir or an agent server origin",
        )),
    }
}
