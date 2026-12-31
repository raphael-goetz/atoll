//! Offline author checks and management of parts on a running host.

mod catalogue;
mod manage;

pub(super) use manage::{manage, review};

use std::{
    collections::BTreeSet,
    io::{self, Write},
    path::PathBuf,
    process::ExitCode,
};

use anyhow::Context;
use atoll_part::{Checked, Kind, recipe::Execution};
use clap::{ArgAction, ArgMatches, Command, arg};
use serde_json::{Value, json};

pub(super) fn command() -> Command {
    Command::new("part")
        .about("Check a part offline or manage parts on a network")
        .subcommand_required(true)
        .subcommands(manage::commands())
        .subcommand(
            Command::new("catalogue").about("Print the public names and fields checked offline"),
        )
        .subcommand(
            Command::new("check")
                .about("Check a part folder offline without installing or running it")
                .arg(
                    arg!(<folder> "Folder with part.toml")
                        .value_parser(clap::value_parser!(PathBuf)),
                )
                .arg(
                    arg!(--with <FOLDER> "Check a dependency folder too. Repeat in any order")
                        .value_parser(clap::value_parser!(PathBuf))
                        .action(ArgAction::Append),
                )
                .arg(arg!(--lock "Print only the computed part.lock as JSON")),
        )
}

pub(super) fn run(
    args: &ArgMatches,
    json: bool,
    registry: &atoll_ops::Registry,
) -> anyhow::Result<ExitCode> {
    if args.subcommand_matches("catalogue").is_some() {
        io::stdout()
            .lock()
            .write_all(catalogue::render(registry)?.as_bytes())?;
        return Ok(ExitCode::SUCCESS);
    }
    let args = args
        .subcommand_matches("check")
        .context("Choose part check")?;
    let folder = args
        .get_one::<PathBuf>("folder")
        .context("Name a part folder")?;
    let other: Vec<_> = args
        .get_many::<PathBuf>("with")
        .into_iter()
        .flatten()
        .cloned()
        .collect();
    let checked = match atoll_part::check_set(folder, &other) {
        Ok(part) => part,
        Err(errors) => {
            let mut err = io::stderr().lock();
            if json {
                serde_json::to_writer(&mut err, &json!({"problems":errors}))?;
                writeln!(err)?;
            } else {
                for problem in errors {
                    writeln!(err, "{problem}")?;
                }
            }
            return Ok(ExitCode::from(7));
        }
    };
    let mut out = io::stdout().lock();
    if args.get_flag("lock") {
        serde_json::to_writer_pretty(&mut out, &checked.lock)?;
        writeln!(out)?;
    } else {
        let report = support(&checked);
        if json {
            serde_json::to_writer(&mut out, &report)?;
            writeln!(out)?;
        } else {
            writeln!(
                out,
                "{} {} passed. Checked {} files.",
                checked.lock.id,
                checked.lock.version,
                checked.lock.files.len()
            )?;
            if checked.resolution.order.len() > 1 {
                writeln!(out, "Parts in dependency order")?;
                for id in &checked.resolution.order {
                    writeln!(out, "  {id}")?;
                }
            }
            for (field, title) in [
                ("available", "Available now"),
                ("pending", "Not yet available"),
            ] {
                if let Some(lines) = report[field].as_array()
                    && !lines.is_empty()
                {
                    writeln!(out, "{title}")?;
                    for line in lines.iter().filter_map(Value::as_str) {
                        writeln!(out, "  {line}")?;
                    }
                }
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

// Name a gap until the host path behind it works. Everything else a folder
// uses belongs in the first list.
fn support(checked: &Checked) -> Value {
    const ALARMS: &str = "Schedule and cancel named alarms";
    const MATCH_STEPS: &str = "Run reusable steps in a match";
    let mut available = BTreeSet::from([
        "Check the folder and verify file digests",
        "Install, update and remove parts",
    ]);
    let mut pending = BTreeSet::new();
    for (_, item) in &checked.manifest.provide {
        if let Kind::Service { functions, .. } | Kind::Game { functions, .. } = &item.kind {
            for f in functions.values() {
                let uses = |effect: &str| f.effects.contains(effect);
                if f.reads.values().any(|read| read.limit.is_some()) {
                    available.insert("Read records in bounded pages");
                }
                if uses("atoll.wake") {
                    available.insert(ALARMS);
                }
                if uses("atoll.transfer") || uses("atoll.reverse") {
                    available
                        .insert("Move money between accounts and reverse transfers by receipt");
                }
                if uses("atoll.pay") {
                    available.insert("Settle rewards once per enrolment");
                }
                // A debit needs the player's own approval of the order.
                if uses("atoll.transfer") {
                    pending.insert("Let players approve a payment from their account");
                }
                if uses("atoll.request") {
                    pending.insert("Run another operation for a service");
                }
            }
        }
        let lines: &[&str] = match &item.kind {
            Kind::Type {} => &[
                "Check content schemas and reference paths",
                "Deliver custom types and nested references to servers, games and services",
            ],
            Kind::State { .. } => &["Store and update records by key"],
            Kind::Fact {} => &["Evaluate facts from permitted records"],
            Kind::Service { .. } => &[
                "Check service component exports",
                "Run services on network events",
            ],
            Kind::Event { .. } => &[
                "Publish events from running services",
                "Subscribe to declared public events by name",
            ],
            Kind::Operation {} => &["Run operations with part services"],
            Kind::Page {} => &["Open contributed pages and forms in Studio"],
            Kind::List { .. } => &["Show players a list from a menu or a command"],
            Kind::Recipe {} => &["Check recipe connections"],
            Kind::Texts {} | Kind::Pack { .. } => &["Load texts and pack files from parts"],
            Kind::Game { .. } => {
                pending.extend(["Launch games from parts", MATCH_STEPS]);
                &[]
            }
        };
        available.extend(lines);
    }
    for recipe in checked.documents.recipes.values() {
        if recipe.scope == Execution::Match {
            pending.insert(MATCH_STEPS);
            continue;
        }
        available.insert("Run recipes on network events");
        if recipe
            .on
            .as_ref()
            .is_some_and(|on| on.event == "atoll.clock.wake")
        {
            available.insert(ALARMS);
        }
    }
    json!({
        "id": checked.lock.id,
        "version": checked.lock.version,
        "files": checked.lock.files.len(),
        "order": checked.resolution.order,
        "available": available,
        "pending": pending
    })
}
