//! Translate local folders into the same staged input Studio uses. Only
//! the upload handle crosses the operation boundary, never a local path.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use atoll_ops::Call;
use atoll_types::{ApiError, ErrorCode};
use clap::{ArgGroup, ArgMatches, Command, arg, value_parser};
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
                .about("Update an installed part")
                .arg(id()),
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
            .map_err(|_| {
                invalid("Reading this folder took more than 30 seconds. Try a local copy")
            })?
            .map_err(|_| ApiError::new(ErrorCode::Internal, "The folder reader stopped"))??;
        remote.upload_part_folder(bytes).await?
    };
    receipt["upload"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "The host returned no upload handle"))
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
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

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
