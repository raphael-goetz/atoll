//! Atoll management CLI, API host and local MCP server.

mod backup;
mod bootstrap;
#[cfg(test)]
mod documented;
mod friendly;
mod games;
mod mcp;
mod node;
mod part;
mod picture;
mod remote;
mod serve;
mod session;
mod studio;
mod up;

use std::fs::File;
use std::io::{self, BufReader, Write};
use std::process::ExitCode;

use anyhow::Context as _;
use atoll_ops::{Call, Context, Mode, Registry};
use atoll_types::{ApiError, ErrorCode};
use clap::{ArgGroup, ArgMatches, Command, arg};
use serde_json::Value;

#[tokio::main]
async fn main() -> anyhow::Result<ExitCode> {
    atoll_ops::instances::install_panic_hook();
    // The node monitor supplies the same arguments and one-use registration
    // pipe as it does to the standalone atoll-server binary.
    if std::env::var_os("ATOLL_RUNTIME_LINK").is_some() {
        atoll_server::run().await?;
        return Ok(ExitCode::SUCCESS);
    }
    // The game lab starts this executable again for every foreign component.
    let mut args = std::env::args_os().skip(1);
    if args
        .next()
        .is_some_and(|name| name == games::probe::COMMAND)
        && let Some(dir) = args.next()
    {
        games::probe::run(std::path::Path::new(&dir)).await?;
        return Ok(ExitCode::SUCCESS);
    }
    let registry = atoll_auth::registry().context("building operation registry")?;
    let ctx = Context::local();
    let argv: Vec<_> = std::env::args_os().collect();
    let mut cli = match friendly::discover(command(&registry, &ctx), &argv).await {
        Ok(cli) => cli,
        Err(error) => {
            let error = ctx.annotate(error);
            if argv.iter().any(|arg| arg == "--json") {
                serde_json::to_writer(io::stderr().lock(), &error)?;
                eprintln!();
            } else {
                eprintln!("{error}");
            }
            return Ok(exit_code(error.code));
        }
    };
    let matches = match cli.try_get_matches_from_mut(argv) {
        Ok(matches) => matches,
        Err(error) if error.exit_code() == 2 && std::env::args_os().any(|a| a == "--json") => {
            let failure = ctx.annotate(invalid("Invalid command or arguments. Check --help"));
            serde_json::to_writer(io::stderr().lock(), &failure)?;
            eprintln!();
            return Ok(ExitCode::from(2));
        }
        Err(error) => error.exit(),
    };
    let result = if let Err(error) = remote::check_leading(&cli, &matches) {
        Err(error)
    } else if let Some(args) = matches.subcommand_matches("part")
        && matches!(args.subcommand_name(), Some("catalogue" | "check"))
    {
        return part::run(args, matches.get_flag("json"), &registry);
    } else if let Some(result) = session::run(&matches).await {
        result
    } else if let Some(args) = matches.subcommand_matches("up") {
        match up::run(registry, args).await {
            Ok(()) => return Ok(ExitCode::SUCCESS),
            Err(error) => Err(error),
        }
    } else if let Some(args) = matches.subcommand_matches("status") {
        up::status(args)
    } else if let Some(args) = matches
        .subcommand_matches("node")
        .filter(|args| node::handles(args))
    {
        node::run(args).await
    } else if let Some(args) = matches.subcommand_matches("mcp") {
        match mcp::run(registry, args).await {
            Ok(()) => return Ok(ExitCode::SUCCESS),
            Err(error) => Err(error),
        }
    } else if matches.subcommand_name() == Some("agent") {
        mcp::issue(&matches)
            .await
            .map_err(|error| remote::sign_in_advice(error, &matches))
    } else if let Some(args) = matches
        .subcommand_matches("api")
        .and_then(|api| api.subcommand_matches("serve"))
    {
        serve::run(registry, args).await
    } else {
        let call = execute(&registry, &ctx, &matches).await;
        call.map_err(|error| remote::sign_in_advice(error, &matches))
    };
    match result {
        Ok(value) => {
            let left_out = if listing(&matches) && !matches.get_flag("json") {
                remote::left_out(&matches, &value).await
            } else {
                None
            };
            let mut out = io::stdout().lock();
            if matches.get_flag("json") {
                serde_json::to_writer(&mut out, &value)?;
                writeln!(out)?;
            } else {
                human_output(&mut out, &matches, &value)?;
                if let Some(line) = left_out {
                    writeln!(out, "{line}")?;
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Err(error) => {
            // Preserve a remote trace, which is the one the operator can look up.
            let error = if error.trace_id().is_some() {
                error
            } else {
                ctx.annotate(error)
            };
            let mut err = io::stderr().lock();
            if matches.get_flag("json") {
                serde_json::to_writer(&mut err, &error)?;
                writeln!(err)?;
            } else {
                writeln!(err, "{error}")?;
                for path in error.field_paths() {
                    writeln!(err, "  Field  {path}")?;
                }
                if let Some(advice) = error.guidance() {
                    writeln!(err, "{advice}")?;
                }
                if let Some(id) = error.trace_id() {
                    writeln!(err, "  Trace  {id}")?;
                }
            }
            Ok(exit_code(error.code))
        }
    }
}

/// Whether the command is `atoll ops list`.
fn listing(matches: &ArgMatches) -> bool {
    matches
        .subcommand_matches("ops")
        .is_some_and(|ops| ops.subcommand_name() == Some("list"))
}

fn exit_code(code: ErrorCode) -> ExitCode {
    ExitCode::from(match code {
        ErrorCode::Internal => 1,
        ErrorCode::InvalidInput => 7,
        ErrorCode::Unauthorized | ErrorCode::Forbidden => 3,
        ErrorCode::NotFound => 4,
        ErrorCode::Conflict => 5,
        ErrorCode::RateLimited | ErrorCode::Unavailable => 6,
    })
}

fn human_output(out: &mut impl Write, matches: &ArgMatches, value: &Value) -> io::Result<()> {
    let action = matches
        .subcommand_matches("ops")
        .and_then(ArgMatches::subcommand_name);
    if action == Some("list")
        && let Some(entries) = value.as_array()
    {
        if entries.is_empty() {
            writeln!(out, "No operations available")?;
        }
        for entry in entries {
            let name = entry["name"].as_str().unwrap_or_default();
            let summary = entry["summary"].as_str().unwrap_or_default();
            writeln!(out, "{name:<24}  {summary}")?;
        }
        return Ok(());
    }
    let mut result = value;
    if action == Some("call")
        && let Some(summary) = value["summary"].as_str()
        && let Some(output) = value.get("output")
    {
        writeln!(out, "{summary}")?;
        result = output;
    }
    if let Some(fields) = result.as_object() {
        for (name, field) in fields {
            writeln!(out, "{name:<20}  {field:#}")?;
        }
    } else {
        writeln!(out, "{result:#}")?;
    }
    if let Some(hint) = remote::next_step(result, remote::uses_token(matches)) {
        if matches.subcommand_name() == Some("part")
            && let Some(handle) = result["upload"].as_str()
        {
            writeln!(
                out,
                "Use --upload {handle} in place of the folder or Git source."
            )?;
        }
        writeln!(out, "{hint}")?;
    }
    if let Some(next) = value["next_cursor"].as_str() {
        writeln!(out, "Continue with --cursor {next}")?;
    }
    Ok(())
}

fn command(registry: &Registry, ctx: &Context) -> Command {
    let ops = Command::new("ops")
        .about("Discover and call operations")
        .subcommand_required(true)
        .subcommand(Command::new("list").about("List available operation descriptors"))
        .subcommand(
            Command::new("describe")
                .about("Show an operation and its schemas")
                .arg(arg!(<name> "Dotted operation name")),
        )
        .subcommand(with_review(
            Command::new("call")
                .about("Call an operation by name")
                .after_help("On a host, a top-level network_id in the input selects that network unless you pass --scope.")
                .arg(arg!(<name> "Dotted operation name"))
                .arg(arg!(--input <JSON> "Inline JSON, @file or - for stdin").default_value("{}"))
                .arg(arg!(--cursor <HANDLE> "Continue a remote read").conflicts_with_all(["plan", "apply", "review"])),
        ))
        .subcommand(
            Command::new("upload")
                .about("Upload a file to a running host and register it as an asset")
                .arg(arg!(<file> "PNG, OGG, model JSON, .bbmodel or .schem file").value_parser(clap::value_parser!(std::path::PathBuf)))
                .arg(arg!(--path <KEY> "Library path, for example mynetwork:models/lantern.bbmodel").required(true))
                .arg(
                    clap::Arg::new("as")
                        .long("as")
                        .value_name("USE")
                        .help("texture, item_texture, block_texture, font, sound, model, blockbench or schematic (guessed from the file name)"),
                )
                .arg(arg!(--replace "Overwrite the asset already stored at this path")),
        )
        .subcommand(
            Command::new("import-world")
                .about("Upload a world ZIP to a running host and import it as a new map")
                .arg(arg!(<file> "World ZIP or, with --from-build, a stopped session's world folder").value_parser(clap::value_parser!(std::path::PathBuf)))
                .arg(arg!(--"from-build" "Prepare a private copy of a retained Build world before upload"))
                .arg(arg!(--name <NAME> "Name of the new map").required(true))
                .arg(arg!(--category <NAME> "Optional map browser category")),
        );
    let mut cli = Command::new(env!("CARGO_PKG_NAME"))
        .version(env!("CARGO_PKG_VERSION"))
        .long_version(LONG_VERSION)
        .about("Manage Atoll operations")
        .subcommand_required(true)
        .arg_required_else_help(true)
        .arg(arg!(--json "Emit machine-readable JSON").global(true))
        .args(remote::leading_options())
        .subcommand(serve::command())
        .subcommand(up::command())
        .subcommand(up::status_command())
        .subcommand(node::command())
        .subcommand(
            Command::new("auth")
                .about("Sign in, sign out, create the first owner and replace a lost password")
                .subcommand_required(true)
                .subcommands(session::commands())
                .subcommand(bootstrap::command())
                .subcommand(bootstrap::reset_command()),
        )
        .subcommand(backup::command())
        .subcommand(backup::restore_command())
        .subcommand(
            Command::new("map")
                .about("Browse map operations and draw local pictures")
                .subcommand_required(true)
                .subcommand(picture::command()),
        )
        .subcommand(remote::options(ops, &remote::OPTIONS))
        .subcommand(games::project::command())
        .subcommand(part::command())
        .subcommand(mcp::agent_command())
        .subcommand(mcp::command());
    for descriptor in registry.descriptors(&ctx.principal) {
        cli = friendly::add(cli, descriptor);
    }
    cli
}

/// `--version` output. Release archives record the same fields in their manifest.
const LONG_VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    "\nrevision  ",
    env!("ATOLL_BUILD_REVISION"),
    "\ndate      ",
    env!("ATOLL_BUILD_DATE"),
    "\ntarget    ",
    env!("ATOLL_BUILD_TARGET"),
    "\nstudio    ",
    env!("ATOLL_BUILD_STUDIO"),
    "\nlicense   ",
    env!("CARGO_PKG_LICENSE"),
);

fn with_modes(command: Command) -> Command {
    command
        .arg(arg!(--"dry-run" "Preview changes without applying them (default for writes)"))
        .arg(arg!(--plan "Create a plan for review"))
        .arg(arg!(--apply <PLAN_ID> "Apply a previously reviewed plan"))
        .group(ArgGroup::new("execution").args(["dry-run", "plan", "apply"]))
}

fn with_review(command: Command) -> Command {
    with_modes(command)
        .arg(arg!(--"idempotency-key" <ID> "Remote apply request ID (defaults to the plan's ULID)"))
        .arg(arg!(--review "Show a new plan and confirm it at the terminal, signed in as staff")
            .conflicts_with_all(["dry-run", "plan", "apply"]))
        .arg(arg!(--"approve-plan" <DIGEST> "With --apply: confirm the plan you reviewed by its digest, signed in as staff")
            .requires("apply"))
}

async fn execute(
    registry: &Registry,
    ctx: &Context,
    matches: &ArgMatches,
) -> Result<Value, ApiError> {
    if let Some(args) = matches
        .subcommand_matches("auth")
        .and_then(|auth| auth.subcommand_matches("bootstrap"))
    {
        return bootstrap::run(args);
    }
    if let Some(args) = matches
        .subcommand_matches("auth")
        .and_then(|auth| auth.subcommand_matches("reset-password"))
    {
        return bootstrap::reset(args);
    }
    if let Some(args) = matches
        .subcommand_matches("backup")
        .and_then(|backup| backup.subcommand_matches("keygen"))
    {
        return backup::keygen(args);
    }
    if let Some(args) = matches.subcommand_matches("restore") {
        let args = args.clone();
        return tokio::task::spawn_blocking(move || backup::restore(&args))
            .await
            .map_err(|_| ApiError::new(ErrorCode::Internal, "Restore worker stopped"))?;
    }
    if let Some(args) = matches
        .subcommand_matches("map")
        .and_then(|map| map.subcommand_matches("picture"))
    {
        return picture::run(registry, args).await;
    }
    if let Some(result) = games::project::run(matches).await {
        return result;
    }
    if let Some(parts) = matches.subcommand_matches("part") {
        return part::manage(matches, parts).await;
    }
    let (name, args, input) = if let Some(ops) = matches.subcommand_matches("ops") {
        let Some((command, args)) = ops.subcommand() else {
            return Err(invalid("Choose an ops command"));
        };
        let remote = remote::Remote::from_args(matches)?;
        if matches!(command, "list" | "describe") {
            let catalog = match remote {
                Some(remote) => remote.catalog().await?,
                None => registry.export(&ctx.principal)?,
            };
            if command == "list" {
                return Ok(catalog);
            }
            let name = args
                .get_one::<String>("name")
                .ok_or_else(|| invalid("Missing operation name"))?;
            return catalog
                .as_array()
                .and_then(|entries| entries.iter().find(|d| d["name"] == *name))
                .cloned()
                .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "Operation not found"));
        }
        if matches!(command, "upload" | "import-world") {
            let remote = remote.ok_or_else(|| {
                invalid("Supply --server or ATOLL_SERVER; uploads go to a running host")
            })?;
            let file = args
                .get_one::<std::path::PathBuf>("file")
                .ok_or_else(|| invalid("Name a file"))?;
            return if command == "upload" {
                let path = args.get_one::<String>("path").ok_or_else(|| {
                    invalid("Add --path, for example mynetwork:models/lantern.bbmodel")
                })?;
                remote
                    .upload_asset(
                        file,
                        path,
                        args.get_one::<String>("as").map(String::as_str),
                        args.get_flag("replace"),
                    )
                    .await
            } else {
                let name = args
                    .get_one::<String>("name")
                    .ok_or_else(|| invalid("Add --name for the new map"))?;
                let archive = if args.get_flag("from-build") {
                    let world = file.clone();
                    Some(tokio::task::spawn_blocking(move || atoll_build::recovery_archive(&world))
                        .await
                        .map_err(|_| invalid("Could not prepare the Build world"))?
                        .map_err(|error| match error {
                            atoll_build::Error::Recovery => invalid("This world contains an unfinished edit. Keep the files and use the last saved revision"),
                            atoll_build::Error::Engine(atoll_pumpkin::EngineError::AlreadyRunning) => invalid("Stop the Build session before importing its world"),
                            _ => invalid("Could not copy the Build world. Check the folder, its files and free space"),
                        })?)
                } else {
                    None
                };
                remote
                    .import_world(
                        archive
                            .as_ref()
                            .map_or(file.as_path(), |archive| archive.path()),
                        name,
                        args.get_one::<String>("category").map(String::as_str),
                        archive.is_some(),
                    )
                    .await
            };
        }
        let name = args
            .get_one::<String>("name")
            .ok_or_else(|| invalid("Missing operation name"))?;
        let raw = args
            .get_one::<String>("input")
            .ok_or_else(|| invalid("Missing JSON input"))?;
        let input = read_input(raw)?;
        if let Some(remote) = remote {
            return remote
                .for_input(matches, &input)
                .invoke(name, args, make_call(args, input)?)
                .await;
        }
        if args.get_flag("review")
            || args.contains_id("idempotency-key")
            || args.contains_id("cursor")
            || args.contains_id("approve-plan")
        {
            return Err(invalid(
                "Review, plan approval, idempotency keys and cursors require a remote server. Run atoll auth login or supply --server",
            ));
        }
        (name.clone(), args, input)
    } else {
        let (name, args, input) = friendly::parse(matches);
        if let Some(remote) = remote::Remote::from_args(matches)? {
            let call = make_call(args, input)?;
            return remote.generated(&name, args, call).await;
        }
        (name, args, input)
    };
    let call = make_call(args, input)?;
    registry.dispatch(ctx, &name, call).await
}

fn make_call(args: &ArgMatches, input: Value) -> Result<Call, ApiError> {
    let (mode, plan_id) = if let Some(id) = args.get_one::<String>("apply") {
        (
            Mode::Apply,
            Some(id.parse().map_err(|_| invalid("Invalid plan ID"))?),
        )
    } else if args.get_flag("plan") {
        (Mode::Plan, None)
    } else {
        (Mode::DryRun, None)
    };
    Ok(Call {
        input,
        mode,
        plan_id,
    })
}

fn read_input(raw: &str) -> Result<Value, ApiError> {
    let parsed = if raw == "-" {
        serde_json::from_reader(io::stdin().lock())
    } else if let Some(path) = raw.strip_prefix('@') {
        let file = File::open(path).map_err(|_| invalid("Cannot open JSON input file"))?;
        serde_json::from_reader(BufReader::new(file))
    } else {
        serde_json::from_str(raw)
    };
    parsed.map_err(|_| invalid("Provide valid JSON using --input"))
}

fn invalid(message: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidInput, message)
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use std::io::Write;

    #[test]
    fn a_retained_build_world_uses_the_normal_map_import() {
        let registry = atoll_auth::registry().unwrap();
        let args = super::command(&registry, &super::Context::local())
            .try_get_matches_from([
                "atoll",
                "ops",
                "import-world",
                "--from-build",
                "build/session/instance/world",
                "--name",
                "Recovered",
            ])
            .unwrap();
        let command = args
            .subcommand_matches("ops")
            .unwrap()
            .subcommand_matches("import-world")
            .unwrap();
        assert!(command.get_flag("from-build"));
        assert_eq!(command.get_one::<String>("name").unwrap(), "Recovered");
    }

    #[test]
    fn reads_nested_json_from_a_file() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        let input = json!({"definition": {"tags": ["test"], "enabled": true}});
        write!(file, "{input}").unwrap();
        assert_eq!(
            super::read_input(&format!("@{}", file.path().display())).unwrap(),
            input
        );
    }
}
