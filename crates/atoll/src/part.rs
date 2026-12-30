//! Local authoring check. Reading the caller's folder is not a host operation.

mod catalogue;

use std::{
    collections::BTreeSet,
    io::{self, Write},
    path::PathBuf,
    process::ExitCode,
};

use anyhow::Context;
use atoll_part::{Checked, Kind};
use clap::{ArgMatches, Command, arg};
use serde_json::{Value, json};

pub(super) fn command() -> Command {
    Command::new("part")
        .about("Work with parts on this machine")
        .subcommand_required(true)
        .subcommand(Command::new("catalogue").about("Print this build's public names and schemas"))
        .subcommand(
            Command::new("check")
                .about("Check a part folder offline without installing or running it")
                .arg(
                    arg!(<folder> "Folder with part.toml")
                        .value_parser(clap::value_parser!(PathBuf)),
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
    let checked = match atoll_part::check_with(folder, &[], |name| {
        registry
            .descriptor(name)
            .map(|d| (d.risk, d.capability.to_owned()))
    }) {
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
            for (field, title) in [
                ("available", "Available now"),
                ("pending", "Not yet available"),
                ("skipped", "Skipped"),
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
    let mut available = BTreeSet::from(["Check the folder and verify file digests"]);
    let mut pending = BTreeSet::from(["Install, update and remove parts"]);
    for (_, item) in &checked.manifest.provide {
        pending.insert(match item.kind {
            Kind::Type {} => {
                available.insert("Check content schemas and reference paths");
                "Deliver custom types and nested references to servers and games"
            }
            Kind::State { .. } => "Store progress and settle rewards once per enrolment",
            Kind::Service { .. } => {
                available.insert("Check service component exports");
                "Run services on network events"
            }
            Kind::Event { .. } => "Publish and replay events from parts",
            Kind::Operation {} => "Register operations from parts",
            Kind::Page {} => {
                available.insert("Check Studio page descriptions");
                "Open contributed pages and forms in Studio"
            }
            Kind::Recipe {} => {
                available.insert("Check recipe connections");
                "Run recipes"
            }
            Kind::Game { .. } => "Launch games from parts",
            Kind::Texts {} | Kind::Pack { .. } => "Load texts and pack files from parts",
            Kind::Test {} => "Run part fixtures on the host",
        });
    }
    let skipped: Vec<_> = checked
        .resolution
        .skipped
        .iter()
        .map(|(_, dep)| format!("Optional part {dep} is absent"))
        .collect();
    json!({"id": checked.lock.id, "version": checked.lock.version, "files": checked.lock.files.len(), "available":available, "pending":pending,"skipped":skipped})
}
