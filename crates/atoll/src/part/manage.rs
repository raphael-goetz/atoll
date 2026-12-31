//! Translate local folders into the same staged input Studio uses. Only
//! the upload handle crosses the operation boundary, never a local path.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use atoll_ops::Call;
use atoll_types::{ApiError, ErrorCode};
use clap::{Arg, ArgAction, ArgGroup, ArgMatches, Command, arg, value_parser};
use serde_json::{Value, json};

use crate::{invalid, make_call, remote, with_review};

pub(super) fn commands() -> impl Iterator<Item = Command> {
    let id = || arg!(<id> "Installed part ID");
    let source = |command: Command| {
        with_review(command)
            .arg(arg!([folder] "Folder containing part.toml").value_parser(value_parser!(PathBuf)).conflicts_with("apply"))
            .arg(arg!(--git <URL> "Public HTTPS repository").requires("commit").conflicts_with("apply"))
            .arg(arg!(--commit <HASH> "Full Git commit ID").requires("git"))
            .arg(arg!(--upload <HANDLE> "Reuse the staged files from the plan"))
            .group(ArgGroup::new("source").args(["folder", "git", "upload"]).required(true))
            .after_help("A folder or Git source stages the files on the host. Use --review to confirm interactively. For a separate --apply, replace the source with --upload and the handle printed by --plan.")
    };
    [
        Command::new("list").about("List installed parts"),
        Command::new("inspect")
            .about("Show a part's contributions and rights")
            .arg(id()),
        source(Command::new("install").about("Add a part")),
        source(
            Command::new("update")
                .about("Update a part and review its dependent parts together")
                .arg(id())
                .arg(arg!(--also <FOLDER> "Include a new folder for a dependent part. Repeat for more parts")
                    .action(ArgAction::Append).value_parser(value_parser!(PathBuf)).conflicts_with("apply"))
                .arg(Arg::new("also-git").long("also-git")
                    .help("Include a dependent part from a public repository and full commit ID")
                    .value_names(["URL","COMMIT"]).num_args(2)
                    .action(ArgAction::Append).conflicts_with("apply"))
                .arg(arg!(--"also-upload" <HANDLE> "Reuse a dependent upload. Repeat in the order shown in together")
                    .action(ArgAction::Append)),
        ),
        with_review(
            Command::new("disable")
                .about("Switch a part off and keep its data")
                .arg(id()),
        ),
        with_review(Command::new("enable").about("Switch a part on").arg(id())),
        with_review(
            Command::new("remove")
                .about("Remove a part and retain its data")
                .arg(id())
                .arg(arg!(--"keep-data" "Keep the part's entries and state").required(true)),
        ),
        with_review(
            Command::new("replace")
                .about("Choose a recipe for one step")
                .arg(id())
                .arg(arg!(<recipe> "Recipe ID"))
                .arg(arg!(<step> "Step ID"))
                .arg(arg!(--with <RECIPE> "Use this inner recipe"))
                .arg(arg!(--reset "Remove the local choice"))
                .group(
                    ArgGroup::new("choice")
                        .args(["with", "reset"])
                        .required(true),
                ),
        ),
    ]
    .into_iter()
    .map(|command| remote::options(command, &remote::OPTIONS))
}

fn text<'a>(args: &'a ArgMatches, name: &str) -> Result<&'a str, ApiError> {
    args.get_one::<String>(name)
        .map(String::as_str)
        .ok_or_else(|| invalid(&format!("Supply {name}")))
}

fn problems(problems: Vec<atoll_part::Problem>) -> ApiError {
    let mut error = invalid(
        &problems
            .first()
            .map_or_else(|| "Cannot read this folder".to_owned(), ToString::to_string),
    );
    error.details = json!({"problems": problems});
    error
}

fn bundle(path: &Path) -> Result<Vec<u8>, ApiError> {
    let files = atoll_part::read_folder(path).map_err(problems)?;
    // A mistyped path should never upload an unrelated directory. Only the
    // host can validate the complete set with its installed dependencies.
    let manifest = files
        .get("part.toml")
        .ok_or_else(|| invalid("Choose the folder containing part.toml"))?;
    let text = std::str::from_utf8(manifest).map_err(|_| invalid("Save part.toml as UTF-8"))?;
    atoll_part::parse(text).map_err(problems)?;
    atoll_part::encode_folder(&files).map_err(|problem| invalid(&problem.to_string()))
}

async fn upload(remote: &remote::Remote, args: &ArgMatches) -> Result<String, ApiError> {
    if let Some(handle) = args.get_one::<String>("upload") {
        return Ok(handle.clone());
    }
    let receipt = if let Some(url) = args.get_one::<String>("git") {
        remote.fetch_part(url, text(args, "commit")?).await?
    } else {
        let path = args
            .get_one::<PathBuf>("folder")
            .ok_or_else(|| invalid("Choose a part folder"))?
            .clone();
        return upload_folder(remote, path).await;
    };
    handle(&receipt)
}

async fn upload_folder(remote: &remote::Remote, path: PathBuf) -> Result<String, ApiError> {
    // A stalled filesystem must not hold up the CLI during runtime
    // shutdown. The reader has no credentials and cannot send the files.
    let (sender, read) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .spawn(move || {
            let _ = sender.send(bundle(&path));
        })
        .map_err(|_| ApiError::new(ErrorCode::Unavailable, "Cannot start the folder reader"))?;
    let bytes = tokio::time::timeout(Duration::from_secs(30), read)
        .await
        .map_err(|_| invalid("Reading this folder took more than 30 seconds. Try a local copy"))?
        .map_err(|_| ApiError::new(ErrorCode::Internal, "The folder reader stopped"))??;
    let receipt = remote.upload_part_folder(bytes).await?;
    handle(&receipt)
}

fn handle(receipt: &Value) -> Result<String, ApiError> {
    receipt["upload"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "The host returned no upload handle"))
}

async fn companions(remote: &remote::Remote, args: &ArgMatches) -> Result<Vec<String>, ApiError> {
    let mut handles = args
        .get_many::<String>("also-upload")
        .into_iter()
        .flatten()
        .cloned()
        .collect::<Vec<_>>();
    for path in args.get_many::<PathBuf>("also").into_iter().flatten() {
        handles.push(upload_folder(remote, path.clone()).await?);
    }
    let sources = args
        .get_many::<String>("also-git")
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    for pair in sources.as_chunks::<2>().0 {
        handles.push(handle(&remote.fetch_part(pair[0], pair[1]).await?)?);
    }
    Ok(handles)
}

pub(crate) async fn manage(matches: &ArgMatches, parts: &ArgMatches) -> Result<Value, ApiError> {
    let (action, args) = parts
        .subcommand()
        .ok_or_else(|| invalid("Choose a part command"))?;
    let remote = remote::Remote::from_args(matches)?.ok_or_else(|| {
        invalid("Run atoll auth login or supply --server to manage installed parts")
    })?;
    let name = format!("part.{action}");
    let mut input = json!({});
    if !matches!(action, "list" | "install") {
        input["id"] = text(args, "id")?.into();
    }
    match action {
        "list" | "inspect" => {
            return remote
                .generated(
                    &name,
                    args,
                    Call {
                        input,
                        ..Call::default()
                    },
                )
                .await;
        }
        "install" | "update" => input["upload"] = upload(&remote, args).await?.into(),
        "remove" => input["data"] = "keep".into(),
        "replace" => {
            input["recipe"] = text(args, "recipe")?.into();
            input["step"] = text(args, "step")?.into();
            input["with"] = json!(args.get_one::<String>("with"));
        }
        _ => {}
    }
    if action == "update" {
        let together = companions(&remote, args).await?;
        if !together.is_empty() {
            input["together"] = json!(together);
        }
    }
    let together = input.get("together").cloned();
    let handle = input.get("upload").cloned();
    let mut output = remote
        .generated(&name, args, make_call(args, input)?)
        .await?;
    if let Some(handle) = handle
        && !args.contains_id("apply")
        && !args.get_flag("review")
        && let Some(fields) = output.as_object_mut()
    {
        fields.insert("upload".into(), handle);
        if let Some(handles) = together {
            fields.insert("together".into(), handles);
        }
    }
    Ok(output)
}

/// The interactive review leads with consequences. Scripted plans retain
/// the registry's exact JSON including the confirmation digest.
pub(crate) fn review(name: &str, changes: &Value) -> Option<Vec<String>> {
    let verb = match name {
        "part.install" => "Install",
        "part.update" => "Update",
        "part.enable" => "Turn on",
        "part.disable" => "Turn off",
        "part.remove" => "Remove",
        "part.replace" => "Change a recipe in",
        _ => return None,
    };
    let part = &changes["part"];
    let id = part["id"].as_str()?;
    let version = part["version"].as_str()?;
    let mut lines = vec![match changes["previous_version"].as_str() {
        Some(old) if old != version => format!("{verb} {id} from {old} to {version}"),
        _ => format!("{verb} {id} {version}"),
    }];
    if let Some(network) = changes["network"].as_str() {
        lines.push(format!("Network {network}"));
    }
    if let Some(origin) = changes["origin"].as_str() {
        lines.push(origin.into());
    }
    for pin in changes["dependencies"].as_array().into_iter().flatten() {
        lines.push(format!("Needs {}", pin.as_str()?));
    }
    for member in changes["coordinated"].as_array().into_iter().flatten() {
        lines.push(member.as_str()?.to_owned());
    }
    if let Some(data) = changes["data"].as_str() {
        lines.push(data.into());
    }
    for notice in changes["notices"].as_array().into_iter().flatten() {
        lines.push(notice.as_str()?.to_owned());
    }
    for (field, label) in [
        ("added", "Adds"),
        ("changed", "Changes"),
        ("removed", "Removes"),
        ("rights", "Requested rights"),
        ("defines", "Rights for owners and administrators"),
        ("denied", "You cannot grant"),
        ("affected", "Affects"),
        ("blocked", "Cannot continue"),
    ] {
        let items = changes[field].as_array()?;
        if !items.is_empty() {
            lines.push(label.into());
            for item in items {
                lines.push(format!("  {}", item.as_str()?));
            }
        }
    }
    Some(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interactive_review_names_changes_and_explains_a_blocked_update() {
        let plan = json!({
            "network":"hub","origin":"Verified Git repository https://example.org/parts at abc","dependencies":["demo.base 3.2.1 (pin)"],
            "coordinated":["Update the lock of demo.consumer 1.0.0 using its installed files."],
            "part":{"id":"demo.rules","version":"2.0.0"},"previous_version":"1.0.0",
            "added":["page demo.guide"],"removed":["type demo.rule"],"changed":[],
            "rights":["content.read"],"defines":["demo.rules.read"],"denied":["content.read"],
            "affected":["hub:entry"],"blocked":["Move hub:entry first"],"digest":"internal",
            "notices":["An earlier part left 2 records."]
        });
        let lines = review("part.update", &plan).unwrap().join("\n");
        assert!(lines.starts_with("Update demo.rules from 1.0.0 to 2.0.0"));
        assert!(lines.contains("You cannot grant\n  content.read"));
        assert!(lines.contains("Rights for owners and administrators\n  demo.rules.read"));
        assert!(lines.contains("Network hub"));
        assert!(lines.contains("https://example.org/parts at abc"));
        assert!(lines.contains("Needs demo.base 3.2.1 (pin)"));
        assert!(lines.contains("Move hub:entry first"));
        assert!(lines.contains("\nAn earlier part left 2 records.\n"));
        assert!(lines.contains("Update the lock of demo.consumer 1.0.0"));
        assert!(!lines.contains("internal"));
        assert!(review("part.fetch", &plan).is_none());
    }

    #[test]
    fn updates_can_stage_many_sources_and_only_reuse_handles_on_apply() {
        let parse = |args: &[&str]| {
            Command::new("part")
                .subcommands(commands())
                .try_get_matches_from(
                    ["part", "update", "demo.base"]
                        .into_iter()
                        .chain(args.iter().copied()),
                )
        };
        let staged = parse(&[
            "root",
            "--also",
            "client",
            "--also",
            "child",
            "--also-git",
            "https://example.org/repo",
            &"a".repeat(40),
            "--plan",
        ])
        .unwrap();
        let args = staged.subcommand_matches("update").unwrap();
        assert_eq!(args.get_many::<PathBuf>("also").unwrap().len(), 2);
        assert!(parse(&["--upload", "root", "--also", "client", "--apply", "plan"]).is_err());
        assert!(
            parse(&[
                "--upload",
                "root",
                "--also-git",
                "https://example.org/repo",
                &"a".repeat(40),
                "--apply",
                "plan"
            ])
            .is_err()
        );
        let approved = parse(&[
            "--upload",
            "root",
            "--also-upload",
            "first",
            "--also-upload",
            "second",
            "--apply",
            "plan",
        ])
        .unwrap();
        let args = approved.subcommand_matches("update").unwrap();
        assert_eq!(
            args.get_many::<String>("also-upload")
                .unwrap()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["first", "second"]
        );
    }

    #[test]
    fn applying_a_plan_cannot_upload_or_fetch_another_copy() {
        let git = [
            "--git",
            "https://example.org/team/parts",
            "--commit",
            &"a".repeat(40),
        ];
        let parse = |args: &[&str]| {
            Command::new("part")
                .subcommands(commands())
                .try_get_matches_from(["part", "install"].into_iter().chain(args.iter().copied()))
        };
        assert!(parse(&git).is_ok());
        assert!(parse(&git[..2]).is_err());
        assert!(parse(&[&git[..], &["--apply", "plan"]].concat()).is_err());
        assert!(parse(&["folder", "--apply", "plan"]).is_err());
        assert!(parse(&["folder", "--upload", "handle"]).is_err());
        assert!(parse(&["--upload", "handle", "--apply", "plan"]).is_ok());
    }
}
