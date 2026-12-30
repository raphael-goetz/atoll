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

// Keep the gap visible until the corresponding host path actually works.
fn support(checked: &Checked) -> Value {
    const FACTS: &str = "Evaluate facts from permitted records";
    const ALARMS: &str = "Schedule and cancel named alarms";
    const MATCH_STEPS: &str = "Run reusable steps in a match";
    let mut available = BTreeSet::from([
        "Check the folder and verify file digests",
        "Install, update and remove parts",
    ]);
    let mut pending = BTreeSet::new();
    let mut records = None;
    for (_, item) in &checked.manifest.provide {
        if let Kind::Service { functions, .. } | Kind::Game { functions, .. } = &item.kind {
            for f in functions.values() {
                if f.reads.values().any(|read| read.limit.is_some()) {
                    pending.insert("Read records in bounded pages");
                }
                if !f.facts.is_empty() {
                    pending.insert(FACTS);
                }
                if f.effects.contains("atoll.wake") {
                    pending.insert(ALARMS);
                }
                if f.effects.contains("atoll.transfer") || f.effects.contains("atoll.reverse") {
                    pending.insert("Move money between accounts and reverse transfers by receipt");
                }
                if f.effects.contains("atoll.pay") {
                    records = Some("Store progress and settle rewards once per enrolment");
                }
            }
        }
        let gap = match &item.kind {
            Kind::Type {} => {
                available.insert("Check content schemas and reference paths");
                available.insert("Deliver custom types and nested references to servers");
                pending.insert("Deliver custom types to running games and services");
                continue;
            }
            Kind::State { .. } => {
                records.get_or_insert("Store and update records by key");
                continue;
            }
            Kind::Fact {} => FACTS,
            Kind::Service { .. } => {
                available.insert("Check service component exports");
                "Run services on network events"
            }
            Kind::Event { .. } => {
                available.insert("Subscribe to declared public events by name");
                "Publish events from running services"
            }
            Kind::Operation {} => {
                available.insert("Register operations from parts");
                "Run operations with part services"
            }
            Kind::Page {} => {
                available.insert("Check Studio page descriptions");
                "Open contributed pages and forms in Studio"
            }
            Kind::Recipe {} => {
                available.insert("Check recipe connections");
                "Run recipes"
            }
            Kind::Game { .. } => {
                pending.insert(MATCH_STEPS);
                "Launch games from parts"
            }
            Kind::Texts {} | Kind::Pack { .. } => {
                available.insert("Load texts and pack files from parts");
                continue;
            }
        };
        pending.insert(gap);
    }
    pending.extend(records);
    for recipe in checked.documents.recipes.values() {
        if recipe.scope == Execution::Match {
            pending.insert(MATCH_STEPS);
        }
        if recipe
            .on
            .as_ref()
            .is_some_and(|on| on.event == "atoll.clock.wake")
        {
            pending.insert(ALARMS);
        }
    }
    if checked
        .documents
        .operations
        .values()
        .any(|op| op.requires.is_some())
    {
        pending.insert(FACTS);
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
