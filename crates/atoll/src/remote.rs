//! Remote dispatch shares the CLI's input parsing with local registry calls.

use std::{
    collections::HashSet,
    env,
    io::{self, IsTerminal, Read, Write},
    time::Duration,
};

use atoll_client::Client;
use atoll_ops::{
    Call,
    jobs::{Job, State},
};
use atoll_types::{ApiError, CallRequest, Cursor, ErrorCode, Mode, NetworkId, Plan, Scope};
use clap::{Arg, ArgMatches, Command, arg};
use serde_json::Value;

use crate::{invalid, session::Saved};

/// Every option that selects a remote host, its credential and its scope.
pub(super) const OPTIONS: [&str; 3] = ["server", "token", "scope"];

fn definition(id: &str) -> Arg {
    match id {
        "server" => {
            arg!(--server <URL> "Running host to use (or ATOLL_SERVER, or the last sign-in)")
        }
        "token" => arg!(--token <TOKEN> "API token (prefer ATOLL_TOKEN)"),
        _ => arg!(--scope <JSON> "Exact scope, for example '{\"network\":\"net_...\"}'"),
    }
}

/// Offer remote options on a command and everything below it.
pub(super) fn options(command: Command, ids: &[&str]) -> Command {
    command.args(ids.iter().map(|id| definition(id).global(true)))
}

/// Accept the same options in front of the command name. They stay out of the
/// top-level help because most commands there work on this machine only.
pub(super) fn leading_options() -> impl Iterator<Item = Arg> {
    OPTIONS.iter().map(|id| definition(id).hide(true))
}

/// Refuse a leading option that the chosen command does not list in its help.
/// `cli` must be the built command that produced `matches`.
pub(super) fn check_leading(cli: &Command, matches: &ArgMatches) -> Result<(), ApiError> {
    let given: Vec<_> = OPTIONS
        .into_iter()
        .filter(|id| matches.try_contains_id(id).unwrap_or(false))
        .collect();
    let (mut command, mut args) = (cli, matches);
    let mut taken = Vec::new();
    let mut path = Vec::new();
    while let Some((name, child)) = args.subcommand() {
        let Some(next) = command.find_subcommand(name) else {
            break;
        };
        taken.extend(next.get_arguments().map(|arg| arg.get_id().as_str()));
        path.push(name);
        (command, args) = (next, child);
    }
    match given.iter().find(|id| !taken.contains(id)) {
        None => Ok(()),
        Some(id) => Err(invalid(&format!(
            "atoll {} does not take --{id}. atoll ops call reaches every operation of a remote host",
            path.join(" ")
        ))),
    }
}

/// The value given closest to the command that runs.
pub(super) fn option(mut args: &ArgMatches, id: &str) -> Option<String> {
    let get = |args: &ArgMatches| args.try_get_one::<String>(id).ok().flatten().cloned();
    let mut found = get(args);
    while let Some((_, child)) = args.subcommand() {
        found = get(child).or(found);
        args = child;
    }
    found
}

/// A credential from a variable or option belongs to one server, and it is
/// not sent to the server of the saved sign-in or to a default address.
pub(super) fn unnamed_server(credential: &str) -> ApiError {
    invalid(&format!(
        "{credential} is set, but not the server it belongs to. Name it with --server or ATOLL_SERVER, or drop {credential} to use the sign-in of atoll auth login"
    ))
}

/// Where the command takes an explicit credential from. It wins over the
/// saved sign-in, so signing in alone does not replace it.
fn explicit(args: &ArgMatches) -> Option<&'static str> {
    if option(args, "token").is_some() {
        return Some("--token");
    }
    ["ATOLL_TOKEN", "ATOLL_SESSION"]
        .into_iter()
        .find(|name| env::var(name).is_ok_and(|value| !value.is_empty()))
}

/// The next step after a host refused an explicit credential.
pub(super) fn replace_advice(source: &str) -> String {
    let drop = if source.starts_with("--") {
        "Leave it out"
    } else {
        "Unset it"
    };
    format!(
        "Replace the credential in {source}. A new sign-in does not change it. {drop} to use the sign-in of atoll auth login."
    )
}

/// The next step for a command that only a staff session may run.
fn staff_advice(source: Option<&str>) -> String {
    match source {
        Some(source) if source.starts_with("--") => {
            format!("Leave out {source}, then sign in with atoll auth login or set ATOLL_SESSION.")
        }
        Some(source) => {
            format!(
                "Unset {source} first, then sign in with atoll auth login or set ATOLL_SESSION."
            )
        }
        None => "Sign in with atoll auth login, or set ATOLL_SESSION.".into(),
    }
}

/// Tell a rejected caller how to go on with the credential they used.
pub(super) fn sign_in_advice(error: ApiError, args: &ArgMatches) -> ApiError {
    if error.code != ErrorCode::Unauthorized {
        return error;
    }
    error.with_guidance(match explicit(args) {
        Some(source) => replace_advice(source),
        None => "Sign in with atoll auth login.".into(),
    })
}

/// Whether the command uses an API token, which cannot confirm a plan.
pub(super) fn uses_token(args: &ArgMatches) -> bool {
    option(args, "token").is_some() || env::var("ATOLL_TOKEN").is_ok_and(|token| !token.is_empty())
}

/// How to apply a plan that a command printed. A plan is only useful with
/// that command. None for any other output, plan.get included.
pub(super) fn next_step(result: &Value, token: bool) -> Option<String> {
    let id = result["plan_id"].as_str()?;
    let digest = result["digest"].as_str()?;
    if !result["impact"].is_object() || !result["operation"].is_null() {
        return None;
    }
    let protected = result["impact"]["approvals"]
        .as_array()
        .is_some_and(|needed| !needed.is_empty());
    Some(if protected && token {
        format!(
            "Review the plan. An API token cannot confirm it. Ask a staff member to confirm it with atoll ops call plan.approve --review, with this plan_id and digest as input. Then repeat the command with --apply {id} in place of --plan"
        )
    } else if protected {
        format!(
            "Review the plan. To apply it, repeat the command with --apply {id} --approve-plan {digest} in place of --plan"
        )
    } else {
        format!(
            "Review the plan. To apply it, repeat the command with --apply {id} in place of --plan"
        )
    })
}

/// Say that `atoll ops list` without a scope leaves out what works on one
/// network. None if nothing is missing, or if this machine gave the list.
pub(super) async fn left_out(args: &ArgMatches, listed: &Value) -> Option<String> {
    if option(args, "scope").is_some() {
        return None;
    }
    let client = Remote::from_args(args).ok()??.client;
    let input = serde_json::json!({});
    let Ok(networks) = client.read::<Vec<Value>>("network.directory", &input).await else {
        return Some(
            "Operations that need a network are not listed. Add --scope '{\"network\":\"<network ID>\"}' to see them".into(),
        );
    };
    let Some(first) = networks.output.first() else {
        return Some(
            "Operations that need a network are not listed. Create one with network.create first"
                .into(),
        );
    };
    let scope = serde_json::json!({"network": first["id"]});
    let scoped = client.with_scope(serde_json::from_value(scope.clone()).ok()?);
    let known: HashSet<_> = listed
        .as_array()?
        .iter()
        .filter_map(|op| op["name"].as_str())
        .collect();
    let hidden = scoped.discover().await.ok()?;
    let hidden = hidden
        .iter()
        .filter(|op| !known.contains(op.name.as_str()))
        .count();
    (hidden > 0).then(|| {
        format!("{hidden} more operations need a network. Add --scope '{scope}' to see them")
    })
}

/// Name the host in the error of a command that a person may expect to be
/// answered by this machine.
fn at_host(server: &str, mut error: ApiError) -> ApiError {
    if matches!(error.code, ErrorCode::Unavailable | ErrorCode::Unauthorized) {
        error.message = format!("{} ({server})", error.message);
        if error.code == ErrorCode::Unavailable {
            return error.with_guidance(format!(
                "Check that Atoll runs at {server}, or choose another host with --server. After atoll auth logout --server {server}, and without ATOLL_SERVER, this command answers from this machine."
            ));
        }
    }
    error
}

pub(super) struct Remote {
    server: String,
    client: Client,
    /// Source of an explicit credential, None for the saved sign-in.
    credential: Option<&'static str>,
    staff_session: bool,
}

impl Remote {
    pub(super) fn from_args(args: &ArgMatches) -> Result<Option<Self>, ApiError> {
        let setting = |flag, key| {
            option(args, flag).or_else(|| env::var(key).ok().filter(|value| !value.is_empty()))
        };
        let token = setting("token", "ATOLL_TOKEN");
        let session = env::var("ATOLL_SESSION")
            .ok()
            .filter(|value| !value.is_empty());
        let scope = option(args, "scope");
        // An explicit credential replaces the saved sign-in entirely.
        let saved = if token.is_none() && session.is_none() {
            Saved::load()?
        } else {
            Saved::default()
        };
        let Some(server) = setting("server", "ATOLL_SERVER").or_else(|| saved.current.clone())
        else {
            if session.is_some() {
                return Err(unnamed_server("ATOLL_SESSION"));
            }
            if token.is_some() {
                return Err(unnamed_server(if option(args, "token").is_some() {
                    "--token"
                } else {
                    "ATOLL_TOKEN"
                }));
            }
            if scope.is_some() {
                return Err(invalid(
                    "Supply --server or ATOLL_SERVER, or run atoll auth login",
                ));
            }
            return Ok(None);
        };
        let session = session.or_else(|| saved.token(&server).map(str::to_owned));
        let mut client = Client::new(&server)?;
        // Token issuance is a staff operation at installation scope. The
        // requested delegation scope belongs in the typed operation input.
        if args.subcommand_name() != Some("agent")
            && let Some(raw) = &scope
        {
            client = client
                .with_scope(serde_json::from_str(raw).map_err(|_| invalid("Invalid scope JSON"))?);
        }
        let mut staff_session = false;
        match (token, session) {
            (Some(_), Some(_)) => return Err(invalid("Choose an API token or a staff session")),
            (Some(token), None) => client = client.bearer(token),
            (None, Some(session)) => {
                staff_session = true;
                client = client.cookie(session);
            }
            (None, None) => {}
        }
        Ok(Some(Self {
            server,
            client,
            credential: explicit(args),
            staff_session,
        }))
    }

    /// Only `ops call` infers a scope. Keep the same boundary for the entire
    /// request, including review and apply. The host checks the caller's grant.
    pub(super) fn for_input(mut self, args: &ArgMatches, input: &Value) -> Self {
        if option(args, "scope").is_none()
            && let Some(raw) = input.get("network_id").and_then(Value::as_str)
            && let Ok(id) = raw.parse::<NetworkId>()
        {
            self.client = self.client.with_scope(Scope::Network(id));
        }
        self
    }

    pub(super) async fn descriptors(
        &self,
    ) -> Result<Vec<atoll_types::OperationDescriptor>, ApiError> {
        self.client
            .discover()
            .await
            .map_err(|error| at_host(&self.server, error))
    }

    pub(super) async fn catalog(&self) -> Result<Value, ApiError> {
        let operations = self.descriptors().await?;
        serde_json::to_value(operations)
            .map_err(|_| ApiError::new(ErrorCode::Internal, "Cannot serialize operation metadata"))
    }

    /// Run a generated command such as `system info`, which looks local.
    pub(super) async fn generated(
        self,
        name: &str,
        args: &ArgMatches,
        call: Call,
    ) -> Result<Value, ApiError> {
        let server = self.server.clone();
        let result = self.invoke(name, args, call).await;
        Ok(result.map_err(|error| at_host(&server, error))?["output"].take())
    }

    pub(super) async fn invoke(
        self,
        name: &str,
        args: &ArgMatches,
        call: Call,
    ) -> Result<Value, ApiError> {
        // Generated commands offer fewer options than `ops call`.
        let text = |id: &str| args.try_get_one::<String>(id).ok().flatten();
        let request = CallRequest {
            input: call.input,
            mode: call.mode,
            plan_id: call.plan_id,
            idempotency_key: text("idempotency-key")
                .map(|s| s.parse().map_err(|_| invalid("Invalid idempotency key")))
                .transpose()?,
            cursor: text("cursor").map(Cursor::new),
        };
        if matches!(args.try_get_one::<bool>("review"), Ok(Some(true))) {
            return self.review(name, request).await;
        }
        self.approve(name, text("approve-plan"), &request).await
    }

    /// Send a call that may carry the digest of a plan its caller has read.
    /// The host compares it with the stored plan before anything changes.
    pub(super) async fn approve(
        mut self,
        name: &str,
        digest: Option<&String>,
        request: &CallRequest,
    ) -> Result<Value, ApiError> {
        if let Some(digest) = digest {
            if !self.staff_session {
                return Err(ApiError::new(
                    ErrorCode::Forbidden,
                    "Only a staff session can confirm a plan",
                )
                .with_guidance(staff_advice(self.credential)));
            }
            if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(invalid(
                    "Pass --approve-plan the digest exactly as --plan printed it",
                ));
            }
            self.client = self.client.confirm(digest);
        }
        self.send(name, request).await
    }

    pub(super) async fn review(
        mut self,
        name: &str,
        mut request: CallRequest,
    ) -> Result<Value, ApiError> {
        if !self.staff_session {
            return Err(
                ApiError::new(ErrorCode::Forbidden, "Review requires a staff session")
                    .with_guidance(staff_advice(self.credential)),
            );
        }
        if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
            return Err(ApiError::new(
                ErrorCode::Forbidden,
                "Review requires an interactive terminal",
            )
            .with_guidance(SCRIPTED_REVIEW));
        }
        let plan = self.client.plan(name, &request.input).await?;
        confirm(name, &plan)?;
        self.client = self.client.confirm(&plan.digest);
        request.mode = Mode::Apply;
        request.plan_id = Some(plan.plan_id);
        self.send(name, &request).await
    }

    /// Plan and apply one change. The command itself is the operator's
    /// consent; a staff session also confirms the exact plan digest.
    async fn change(&self, name: &str, input: &Value) -> Result<Value, ApiError> {
        self.change_with(&self.client, name, input).await
    }

    async fn change_with(
        &self,
        client: &Client,
        name: &str,
        input: &Value,
    ) -> Result<Value, ApiError> {
        let plan = client.plan(name, input).await?;
        if name == "game.build.push" {
            for warning in &plan.impact.warnings {
                let _ = writeln!(io::stderr().lock(), "{warning}");
            }
        }
        if !plan.impact.approvals.is_empty() {
            // An upload in the input stays usable for the confirmed plan.
            let mut error = ApiError::new(
                ErrorCode::Forbidden,
                "This change needs a reviewer. Ask staff to confirm the plan in the details, then apply it.",
            );
            error.details = serde_json::json!({
                "plan_id": plan.plan_id,
                "digest": plan.digest,
                "input": input,
            });
            return Err(error.with_guidance(format!(
                "Staff confirms with atoll ops call plan.approve --review and this plan_id and digest. Then run atoll ops call {name} --apply {} with the input from the details.",
                plan.plan_id
            )));
        }
        let client = if self.staff_session {
            client.clone().confirm(&plan.digest)
        } else {
            client.clone()
        };
        Ok(client
            .apply::<Value>(name, input, plan.plan_id, None)
            .await?
            .output)
    }

    /// Upload one file and register it in the asset library in one step.
    pub(super) async fn upload_asset(
        self,
        file: &std::path::Path,
        path: &str,
        used_as: Option<&str>,
        replace: bool,
    ) -> Result<Value, ApiError> {
        let name = file
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| invalid("Name a file to upload"))?;
        let used_as = match used_as {
            Some(kind) => kind.to_owned(),
            None => serde_json::to_value(
                atoll_ops::assets::AssetUse::from_name(name)
                    .ok_or_else(|| invalid("Add --as: texture, item_texture, block_texture, font, sound, model, blockbench or schematic"))?,
            )
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .ok_or_else(|| invalid("Unknown asset use"))?,
        };
        let receipt = self.send_file("asset", file, Some(name)).await?;
        self.change(
            "asset.register",
            &serde_json::json!({"upload":receipt["upload"],"path":path,"used_as":used_as,"replace":replace}),
        )
        .await
        .map_err(|mut error| {
            if !replace && error.details["replace"] == true {
                error.message = format!(
                    "An asset already uses the path {}. Choose another --path, or add --replace to overwrite it.",
                    error.details["path"].as_str().unwrap_or(path)
                );
            }
            error
        })
    }

    /// Stage a bounded folder or pinned Git checkout. Both return the handle
    /// that must be reused unchanged between review and apply.
    pub(super) async fn upload_part_folder(&self, bytes: Vec<u8>) -> Result<Value, ApiError> {
        self.client
            .clone()
            .with_timeout(FINISH_TIMEOUT)
            .upload("part", None, bytes)
            .await
    }

    pub(super) async fn fetch_part(&self, url: &str, commit: &str) -> Result<Value, ApiError> {
        self.change(
            "part.fetch",
            &serde_json::json!({"url":url,"commit":commit}),
        )
        .await
    }

    /// Upload a component and pin it as the development build of a game.
    pub(super) async fn push_game(
        self,
        component: &std::path::Path,
        mut input: Value,
    ) -> Result<Value, ApiError> {
        let receipt = self
            .send_file("asset", component, Some("game.wasm"))
            .await?;
        input["upload"] = receipt["upload"].clone();
        // The host starts the component once for the plan and once to apply it.
        let patient = self.client.clone().with_timeout(FINISH_TIMEOUT);
        self.change_with(&patient, "game.build.push", &input).await
    }

    /// Upload a world ZIP, stage it and import it as a new map.
    pub(super) async fn import_world(
        self,
        file: &std::path::Path,
        name: &str,
        category: Option<&str>,
        recovered: bool,
    ) -> Result<Value, ApiError> {
        let file_name = file.file_name().and_then(|n| n.to_str());
        let receipt = self.send_file("world", file, file_name).await?;
        for finding in receipt["findings"].as_array().into_iter().flatten() {
            let path = finding["path"].as_str().unwrap_or_default();
            let _ = writeln!(io::stderr().lock(), "Left out of the import: {path}");
        }
        let mut input = serde_json::json!({
            "name": name,
            "category": category,
            "upload": receipt["map_upload"],
        });
        if recovered {
            // The rules of the old map are not in its files.
            input["restricted"] = true.into();
            let _ = writeln!(
                io::stderr().lock(),
                "Only you can open the recovered map until you share it with map.access.set, which needs the grant maps.release. Access rules, protected regions, starts, objectives, markers and undo history of the old map are missing."
            );
        }
        let job = self.change("map.import", &input).await?;
        // The host's job worker verifies and publishes the world.
        let mut polls = 1200;
        loop {
            let state = self
                .client
                .read::<Job>("job.get", &job)
                .await
                .map_err(|error| import_error(error, &job))?
                .output;
            polls -= 1;
            if polls == 0 || !matches!(state.state, State::Queued | State::Running) {
                return import_result(state);
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    /// Stream a file to the host in parts of at most [`PART_BYTES`], read
    /// through one fixed buffer. Each part has its own timeout, so a slow link
    /// only has to move one part at a time. A failure names the upload.
    async fn send_file(
        &self,
        kind: &str,
        file: &std::path::Path,
        name: Option<&str>,
    ) -> Result<Value, ApiError> {
        let mut reader = std::fs::File::open(file).map_err(|_| invalid("Cannot read the file"))?;
        let size = reader
            .metadata()
            .map_err(|_| invalid("Cannot read the file"))?
            .len();
        let begun = self
            .change(
                "upload.begin",
                &serde_json::json!({"kind": kind, "size": size, "name": name}),
            )
            .await?;
        let upload = begun["upload"]
            .as_str()
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "The host returned no upload"))?
            .to_owned();
        let progress = io::stderr().is_terminal();
        let sender = self
            .client
            .clone()
            .with_timeout(PART_TIMEOUT + Duration::from_secs(5));
        let mut parts = Parts::new(&mut reader);
        let mut offset = 0u64;
        loop {
            let part = match parts.next_part() {
                Ok(Some(part)) => part.to_vec(),
                Ok(None) => break,
                Err(_) => {
                    return Err(self
                        .stopped(&upload, offset, size, "the file could not be read")
                        .await);
                }
            };
            let len = part.len() as u64;
            let sent = tokio::time::timeout(
                PART_TIMEOUT,
                sender.upload_part::<Value>(&upload, offset, part),
            )
            .await;
            match sent {
                Ok(Ok(_)) => offset += len,
                Ok(Err(error)) => {
                    return Err(self.stopped(&upload, offset, size, &error.message).await);
                }
                Err(_) => {
                    return Err(self
                        .stopped(
                            &upload,
                            offset,
                            size,
                            "one part took longer than two minutes",
                        )
                        .await);
                }
            }
            if progress {
                let percent = offset.saturating_mul(100) / size.max(1);
                let mut err = io::stderr().lock();
                let _ = write!(err, "\rUploading {offset} of {size} bytes ({percent}%)");
                let _ = err.flush();
            }
        }
        if progress {
            let _ = writeln!(io::stderr().lock());
        }
        // The host checks and stages a whole world before it answers.
        let finisher = self.client.clone().with_timeout(FINISH_TIMEOUT);
        self.change_with(
            &finisher,
            "upload.finish",
            &serde_json::json!({"upload": upload}),
        )
        .await
        .map_err(|mut error| {
            error.message = format!("Upload {upload} could not finish: {}", error.message);
            error
        })
    }

    /// Abort a half-sent upload and describe where it stopped.
    async fn stopped(&self, upload: &str, offset: u64, size: u64, reason: &str) -> ApiError {
        let aborted = self
            .change("upload.abort", &serde_json::json!({"upload": upload}))
            .await
            .is_ok();
        let after = if aborted {
            "It was aborted; run the command again."
        } else {
            "It expires on its own within an hour; run the command again."
        };
        ApiError::new(
            ErrorCode::Unavailable,
            format!("Upload {upload} stopped after {offset} of {size} bytes: {reason}. {after}"),
        )
    }

    async fn send(&self, name: &str, request: &CallRequest) -> Result<Value, ApiError> {
        serde_json::to_value(self.client.invoke::<Value>(name, request).await?)
            .map_err(|_| ApiError::new(ErrorCode::Internal, "Cannot serialize operation result"))
    }
}

const SCRIPTED_REVIEW: &str = "In a script, run the same command with --plan first and check the printed plan. Then run it with --apply <plan_id> --approve-plan <digest>.";

fn import_error(mut error: ApiError, job: &Value) -> ApiError {
    let id = job["job_id"].as_str().unwrap_or("unknown");
    error.message = format!("Map import {id} — {}", error.message);
    if !error.details.is_object() {
        error.details = serde_json::json!({"cause": error.details});
    }
    error.details["job_id"] = job["job_id"].clone();
    error
}

fn import_result(job: Job) -> Result<Value, ApiError> {
    let state = serde_json::to_value(&job)
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Cannot encode the import result"))?;
    let error = match job.state {
        State::Committed => return Ok(state),
        State::Failed => job
            .diagnostic
            .unwrap_or_else(|| ApiError::new(ErrorCode::Conflict, "Import failed")),
        State::Cancelled => ApiError::new(ErrorCode::Conflict, "Import cancelled"),
        State::Queued | State::Running => {
            ApiError::new(ErrorCode::Unavailable, "Still waiting for publication")
                .with_guidance("Check job.get before submitting another import.")
        }
    };
    Err(import_error(error, &state))
}

fn confirm(name: &str, plan: &Plan) -> Result<(), ApiError> {
    let failed = |_| invalid("Unable to read or display the confirmation");
    let mut terminal = io::stderr().lock();
    writeln!(terminal, "Review {name}").map_err(failed)?;
    if let Some(lines) = crate::part::review(name, &plan.impact.changes) {
        for line in lines {
            writeln!(terminal, "{}", line.escape_debug()).map_err(failed)?;
        }
        for approval in &plan.impact.approvals {
            writeln!(terminal, "Requires {}", approval.escape_debug()).map_err(failed)?;
        }
        if plan.impact.changes["blocked"]
            .as_array()
            .is_some_and(|v| !v.is_empty())
        {
            return Err(invalid(
                "Resolve the issues above and review the part again",
            ));
        }
    } else {
        serde_json::to_writer_pretty(&mut terminal, plan)
            .map_err(|_| invalid("Cannot display plan"))?;
    }
    write!(terminal, "\nType apply to confirm this plan > ").map_err(failed)?;
    terminal.flush().map_err(failed)?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer).map_err(failed)?;
    if answer.trim() != "apply" {
        return Err(ApiError::new(
            ErrorCode::Forbidden,
            "Plan was not confirmed",
        ));
    }
    Ok(())
}

/// Bytes per part; the host accepts up to 4 MiB.
const PART_BYTES: usize = 1024 * 1024;
/// Longest one part may take, which tolerates links down to about 9 KiB/s.
const PART_TIMEOUT: Duration = Duration::from_secs(120);

/// Longest the host may take to check a complete file.
const FINISH_TIMEOUT: Duration = Duration::from_secs(300);

/// Reads a file part by part through one fixed buffer, so memory stays at
/// [`PART_BYTES`] whatever the file size.
struct Parts<'a, R> {
    reader: &'a mut R,
    buffer: Box<[u8]>,
}

impl<'a, R: Read> Parts<'a, R> {
    fn new(reader: &'a mut R) -> Self {
        Self {
            reader,
            buffer: vec![0; PART_BYTES].into_boxed_slice(),
        }
    }

    /// The next full part, a shorter last part, or `None` at the end.
    fn next_part(&mut self) -> io::Result<Option<&[u8]>> {
        let mut filled = 0;
        while filled < PART_BYTES {
            match self.reader.read(&mut self.buffer[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        Ok((filled > 0).then(|| &self.buffer[..filled]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_committed_import_succeeds() {
        let now = atoll_types::Timestamp::now();
        let id = atoll_ops::jobs::JobId::generate();
        let job = |state| Job {
            job_id: id,
            operation: "map.import".into(),
            state,
            progress: 0,
            submitted_at: now,
            updated_at: now,
            cancellation_after_commit: false,
            result_ref: None,
            diagnostic: None,
        };
        assert_eq!(
            import_result(job(State::Committed)).unwrap()["state"],
            "committed"
        );
        for (state, code) in [
            (State::Failed, ErrorCode::Conflict),
            (State::Cancelled, ErrorCode::Conflict),
            (State::Running, ErrorCode::Unavailable),
            (State::Queued, ErrorCode::Unavailable),
        ] {
            let error = import_result(job(state)).unwrap_err();
            assert_eq!(error.code, code);
            assert_eq!(error.details["job_id"], id.to_string());
        }
        let trace = atoll_types::OperationId::generate();
        let mut failed = job(State::Failed);
        failed.diagnostic =
            Some(ApiError::new(ErrorCode::InvalidInput, "Invalid map").with_trace(trace));
        let error = import_result(failed).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(error.trace_id(), Some(trace));
        assert!(error.message.contains("Invalid map"));
    }

    /// A reader that fails the test if anyone asks it for more than one part.
    struct Strict {
        left: usize,
        largest: usize,
    }

    impl Read for Strict {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            assert!(buf.len() <= PART_BYTES, "read into {} bytes", buf.len());
            self.largest = self.largest.max(buf.len());
            // Short reads, like a pipe or a slow disk.
            let n = buf.len().min(self.left).min(300_000);
            buf[..n].fill(7);
            self.left -= n;
            Ok(n)
        }
    }

    #[test]
    fn parts_read_through_one_fixed_buffer() {
        let total = 3 * PART_BYTES + 12_345;
        let mut reader = Strict {
            left: total,
            largest: 0,
        };
        let mut parts = Parts::new(&mut reader);
        let mut lengths = Vec::new();
        while let Some(part) = parts.next_part().unwrap() {
            lengths.push(part.len());
        }
        assert_eq!(lengths, [PART_BYTES, PART_BYTES, PART_BYTES, 12_345]);
        assert_eq!(reader.largest, PART_BYTES);
    }
}

#[cfg(test)]
mod hint_tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_next_step_fits_the_credential() {
        let plan = |approvals: &[&str]| json!({"plan_id":"plan_1", "digest":"abc", "impact":{"approvals":approvals}});
        let staff = next_step(&plan(&["Human confirmation"]), false).unwrap();
        assert!(staff.contains("--apply plan_1 --approve-plan abc"));
        let token = next_step(&plan(&["Human confirmation"]), true).unwrap();
        assert!(token.contains("plan.approve") && token.contains("--apply plan_1"));
        assert!(!token.contains("--approve-plan"));
        for token in [false, true] {
            let open = next_step(&plan(&[]), token).unwrap();
            assert!(!open.contains("approve"), "{open}");
        }
        let mut read = plan(&[]);
        read["operation"] = json!("role.create");
        assert!(next_step(&read, false).is_none());
        assert!(next_step(&json!([1]), false).is_none());
    }

    #[test]
    fn a_credential_without_a_server_is_told_how_to_go_on() {
        let error = unnamed_server("ATOLL_TOKEN");
        assert!(error.message.contains("--server"));
        assert!(error.message.contains("drop ATOLL_TOKEN"));
    }
}
