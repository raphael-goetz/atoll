//! Translate node CLI options into the native supervisor.

use std::{env, path::PathBuf};

use atoll_node::Agent;
use atoll_observe::{LogFormat, ObserveConfig};
use atoll_types::{ApiError, ErrorCode};
use clap::{ArgMatches, Command, arg, value_parser};
use serde_json::Value;

use crate::invalid;

pub(super) fn command() -> Command {
    let helper = |name| {
        Command::new(name).hide(true).arg(
            arg!(--directory <DIRECTORY>)
                .required(true)
                .value_parser(value_parser!(PathBuf)),
        )
    };
    Command::new("node")
        .about("Manage a supervised server host")
        .subcommand_required(true)
        .subcommand(
            Command::new("run")
                .about("Reconcile this host using ATOLL_NODE_TOKEN and node.toml")
                .arg(arg!(--control <URL> "HTTPS or loopback control origin").required(true))
                .arg(
                    arg!(--"data-dir" <PATH> "Private node root containing node.toml")
                        .required(true)
                        .value_parser(value_parser!(PathBuf)),
                ),
        )
        .subcommand(helper("supervise"))
        .subcommand(helper("exec-server"))
        .subcommand(Command::new("local").hide(true).arg(arg!(--calm)))
}

pub(super) fn handles(args: &ArgMatches) -> bool {
    matches!(
        args.subcommand_name(),
        Some("run" | "local" | "supervise" | "exec-server")
    )
}

pub(super) async fn run(args: &ArgMatches) -> Result<Value, ApiError> {
    let (name, args) = args
        .subcommand()
        .ok_or_else(|| invalid("Choose a node command"))?;
    if matches!(name, "supervise" | "exec-server") {
        let directory = args
            .get_one::<PathBuf>("directory")
            .ok_or_else(|| invalid("Missing instance directory"))?;
        let result = if name == "supervise" {
            atoll_node::supervise(directory)
        } else {
            atoll_node::exec_server(directory)
        };
        return result
            .map(|()| Value::Null)
            .map_err(|_| ApiError::new(ErrorCode::Unavailable, "Instance monitor failed"));
    }
    let calm = name == "local" && args.get_flag("calm");
    let _guard = atoll_observe::try_init(if calm {
        ObserveConfig::calm()
    } else {
        ObserveConfig {
            format: LogFormat::Json,
            ..ObserveConfig::default()
        }
    })
    .map_err(|_| ApiError::new(ErrorCode::Internal, "Node logging unavailable"))?;
    if name == "local" {
        return crate::up::local().await.map(|()| Value::Null);
    }
    let control = args
        .get_one::<String>("control")
        .ok_or_else(|| invalid("Supply --control"))?;
    let data = args
        .get_one::<PathBuf>("data-dir")
        .ok_or_else(|| invalid("Supply --data-dir"))?;
    let identity = env::var("ATOLL_NODE_TOKEN")
        .map_err(|_| ApiError::new(ErrorCode::Unauthorized, "Supply ATOLL_NODE_TOKEN"))?;
    let enrollment = env::var("ATOLL_ENROLLMENT_TOKEN").ok();
    let failed = |e: atoll_node::Error| ApiError::new(e.code(), e.to_string());
    let mut agent = Agent::open(control, data, identity, enrollment).map_err(failed)?;
    agent.run().await.map_err(failed)?;
    Ok(Value::Null)
}
