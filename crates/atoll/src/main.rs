//! Atoll operation CLI and local MCP server.

mod bootstrap;
mod friendly;

use std::fs::File;
use std::io::{self, BufReader, Write};
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::Context as _;
use atoll_ops::{Call, Context, Mode, Registry};
use atoll_types::{ApiError, ErrorCode};
use clap::{ArgGroup, ArgMatches, Command, arg};
use serde_json::Value;

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<ExitCode> {
    let registry = Arc::new(atoll_auth::registry().context("building operation registry")?);
    let ctx = Context::local();
    let matches = command(&registry, &ctx).get_matches();
    if matches.subcommand_name() == Some("mcp") {
        atoll_mcp::serve_stdio(registry, ctx)
            .await
            .context("serving MCP over stdio")?;
        return Ok(ExitCode::SUCCESS);
    }

    match execute(&registry, &ctx, &matches).await {
        Ok(value) => {
            let mut out = io::stdout().lock();
            if matches.get_flag("json") {
                serde_json::to_writer(&mut out, &value)?;
            } else {
                serde_json::to_writer_pretty(&mut out, &value)?;
            }
            writeln!(out)?;
            Ok(ExitCode::SUCCESS)
        }
        Err(error) => {
            let error = ctx.annotate(error);
            let mut err = io::stderr().lock();
            serde_json::to_writer(&mut err, &error)?;
            writeln!(err)?;
            Ok(exit_code(error.code))
        }
    }
}

fn exit_code(code: ErrorCode) -> ExitCode {
    ExitCode::from(match code {
        ErrorCode::Internal => 1,
        ErrorCode::InvalidInput => 2,
        ErrorCode::Unauthorized | ErrorCode::Forbidden => 3,
        ErrorCode::NotFound => 4,
        ErrorCode::Conflict => 5,
        ErrorCode::RateLimited | ErrorCode::Unavailable => 6,
    })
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
        .subcommand(with_modes(
            Command::new("call")
                .about("Call an operation by name")
                .arg(arg!(<name> "Dotted operation name"))
                .arg(arg!(--input <JSON> "Inline JSON, @file or - for stdin").default_value("{}")),
        ));
    let mut cli = Command::new(env!("CARGO_PKG_NAME"))
        .version(env!("CARGO_PKG_VERSION"))
        .about("Manage Atoll operations")
        .subcommand_required(true)
        .arg_required_else_help(true)
        .arg(arg!(--json "Emit compact JSON instead of pretty JSON").global(true))
        .subcommand(
            Command::new("auth")
                .about("Manage authentication")
                .subcommand_required(true)
                .subcommand(bootstrap::command()),
        )
        .subcommand(ops)
        .subcommand(Command::new("mcp").about("Serve MCP over standard input and output"));
    for descriptor in registry.descriptors(&ctx.principal) {
        cli = friendly::add(cli, descriptor);
    }
    cli
}

fn with_modes(command: Command) -> Command {
    command
        .arg(arg!(--"dry-run" "Preview changes without applying them (default for writes)"))
        .arg(arg!(--plan "Create a plan for review"))
        .arg(arg!(--apply <PLAN_ID> "Apply a previously reviewed plan"))
        .group(ArgGroup::new("execution").args(["dry-run", "plan", "apply"]))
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
    let (name, args, input) = if let Some(ops) = matches.subcommand_matches("ops") {
        let Some((command, args)) = ops.subcommand() else {
            return Err(invalid("Choose an ops command"));
        };
        if command == "list" {
            return registry.export(&ctx.principal);
        }
        let name = args
            .get_one::<String>("name")
            .ok_or_else(|| invalid("Missing operation name"))?;
        if command == "describe" {
            let descriptor = registry
                .descriptors(&ctx.principal)
                .find(|d| d.name == name)
                .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "Operation not found"))?;
            return serde_json::to_value(descriptor).map_err(|_| {
                ApiError::new(ErrorCode::Internal, "Cannot serialize operation metadata")
            });
        }
        let raw = args
            .get_one::<String>("input")
            .ok_or_else(|| invalid("Missing JSON input"))?;
        (name.clone(), args, read_input(raw)?)
    } else {
        friendly::parse(matches)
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
