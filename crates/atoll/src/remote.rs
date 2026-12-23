//! Remote dispatch shares the CLI's input parsing with local registry calls.

use std::{
    env,
    io::{self, IsTerminal, Read, Write},
    time::Duration,
};

use atoll_client::Client;
use atoll_ops::Call;
use atoll_types::{ApiError, CallRequest, Cursor, ErrorCode, Mode, Plan};
use clap::ArgMatches;
use serde_json::Value;

use crate::invalid;

pub(super) struct Remote {
    client: Client,
    staff_session: bool,
}

impl Remote {
    pub(super) fn from_args(args: &ArgMatches) -> Result<Option<Self>, ApiError> {
        let option = |flag, key| {
            args.get_one::<String>(flag)
                .cloned()
                .or_else(|| env::var(key).ok())
        };
        let token = option("token", "ATOLL_TOKEN");
        let session = env::var("ATOLL_SESSION").ok();
        let Some(server) = option("server", "ATOLL_SERVER") else {
            if token.is_some() || session.is_some() || args.contains_id("scope") {
                return Err(invalid(
                    "Supply --server or ATOLL_SERVER for remote operations",
                ));
            }
            return Ok(None);
        };
        let mut client = Client::new(&server)?;
        // Token issuance is a staff operation at installation scope. The
        // requested delegation scope belongs in the typed operation input.
        if args.subcommand_name() != Some("agent")
            && let Some(raw) = args.get_one::<String>("scope")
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
            client,
            staff_session,
        }))
    }

    pub(super) async fn catalog(&self) -> Result<Value, ApiError> {
        serde_json::to_value(self.client.discover().await?)
            .map_err(|_| ApiError::new(ErrorCode::Internal, "Cannot serialize operation metadata"))
    }

    pub(super) async fn invoke(
        self,
        name: &str,
        args: &ArgMatches,
        call: Call,
    ) -> Result<Value, ApiError> {
        let request = CallRequest {
            input: call.input,
            mode: call.mode,
            plan_id: call.plan_id,
            idempotency_key: args
                .get_one::<String>("idempotency-key")
                .map(|s| s.parse().map_err(|_| invalid("Invalid idempotency key")))
                .transpose()?,
            cursor: args.get_one::<String>("cursor").map(Cursor::new),
        };
        if args.get_flag("review") {
            return self.review(name, request).await;
        }
        self.send(name, &request).await
    }

    pub(super) async fn review(
        mut self,
        name: &str,
        mut request: CallRequest,
    ) -> Result<Value, ApiError> {
        if !self.staff_session || !io::stdin().is_terminal() || !io::stderr().is_terminal() {
            return Err(ApiError::new(
                ErrorCode::Forbidden,
                "Review requires a staff session and an interactive terminal",
            ));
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
        if !plan.impact.approvals.is_empty() {
            return Err(ApiError::new(
                ErrorCode::Forbidden,
                "This change needs a reviewer. Use ops call with --plan and ask staff to confirm it.",
            ));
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

    /// Upload a world ZIP, stage it and import it as a new map.
    pub(super) async fn import_world(
        self,
        file: &std::path::Path,
        name: &str,
        category: Option<&str>,
    ) -> Result<Value, ApiError> {
        let file_name = file.file_name().and_then(|n| n.to_str());
        let receipt = self.send_file("world", file, file_name).await?;
        for finding in receipt["findings"].as_array().into_iter().flatten() {
            let path = finding["path"].as_str().unwrap_or_default();
            let _ = writeln!(io::stderr().lock(), "Left out of the import: {path}");
        }
        let job = self
            .change(
                "map.import",
                &serde_json::json!({"name":name,"category":category,"upload":receipt["map_upload"]}),
            )
            .await?;
        // The host's job worker verifies and publishes the world.
        for _ in 0..1200 {
            let state = self.client.read::<Value>("job.get", &job).await?.output;
            if !matches!(state["state"].as_str(), Some("queued" | "running")) {
                return Ok(state);
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
        Ok(job)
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

fn confirm(name: &str, plan: &Plan) -> Result<(), ApiError> {
    let failed = |_| invalid("Unable to read or display the confirmation");
    let mut terminal = io::stderr().lock();
    writeln!(terminal, "Review {name}").map_err(failed)?;
    serde_json::to_writer_pretty(&mut terminal, plan)
        .map_err(|_| invalid("Cannot display plan"))?;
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
