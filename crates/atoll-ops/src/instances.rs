//! Relayed inspection of supervised instances: logs, console output and
//! workspace files.
//!
//! Nodes accept no inbound connections. The control host queues each request
//! for the owning node, which collects it in its next [NODE_ACCESS] exchange,
//! performs it inside that instance's directories and returns the result in a
//! following exchange. Every text that leaves a node passes [redact] here,
//! before it reaches a client. Console commands are durable control-plane
//! changes (`instance.console.send`) delivered through the same exchange.

mod furniture;
mod item_status;
mod redact;
mod relay;

use std::{marker::PhantomData, sync::Arc};

use atoll_control::{
    Boundary, ConsoleBacklog, ConsoleCursor, ConsoleDelivery, LocateInstance, Location, Query,
};
use atoll_store::Storage;
use atoll_types::{
    ApiError, ErrorCode, InstanceId, NetworkId, NodeId,
    instances::{
        FileContent, FileListing, InstanceFile, InstanceLogs, LogFilter, LogPage, workspace_path,
    },
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(crate) use redact::{address, personal_id};
pub use redact::{install_panic_hook, redact};
use relay::Relay;

use crate::{
    Context, Operation, ReadOperation, RegistrationError, Registry, Risk, WriteServices,
    control::{NODE_ASSIGNMENTS, boundary},
};

/// Node exchange operation. Protected by the node polling grant.
pub const NODE_ACCESS: &str = "node.access";
/// Log tail and follow.
pub const LOGS: &str = "instance.logs";
/// Workspace directory listing.
pub const FILES_LIST: &str = "instance.files.list";
/// Workspace file read.
pub const FILES_READ: &str = "instance.files.read";
/// Console command submission, registered with the control plane.
pub const CONSOLE: &str = "instance.console.send";
/// Grant for reading instance logs, which include console output.
pub const LOGS_GRANT: &str = "instance.logs";
/// Grant for browsing and reading workspace files.
pub const FILES_GRANT: &str = "instance.files";
/// Dedicated grant for sending console commands.
pub const CONSOLE_GRANT: &str = "instance.console";
/// Most responses or requests in one exchange.
pub const MAX_EXCHANGE: usize = 64;

/// Work a node performs for one generation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", tag = "kind", deny_unknown_fields)]
pub enum Task {
    /// Read lines from the generation's log files.
    Logs {
        /// Position, size and filters.
        filter: LogFilter,
    },
    /// List one workspace directory.
    ListFiles {
        /// Workspace-relative directory.
        path: String,
    },
    /// Read the start of one workspace file.
    ReadFile {
        /// Workspace-relative file.
        path: String,
    },
}

/// One relayed request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Request {
    /// Correlates the node's response.
    pub id: u64,
    /// Replica assigned to the node.
    pub instance_id: InstanceId,
    /// Process lifetime whose directory to read.
    pub generation: u64,
    /// What to do.
    pub task: Task,
}

/// Result of one task. Text is redacted by the control host, not trusted to the node.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", tag = "kind", deny_unknown_fields)]
pub enum Outcome {
    /// Log lines.
    Logs {
        /// The page read.
        page: LogPage,
    },
    /// Directory entries.
    Listing {
        /// The listing read.
        listing: FileListing,
    },
    /// File content.
    Content {
        /// The content read.
        content: FileContent,
    },
    /// The node refused or could not complete the task.
    Failed {
        /// Stable category: not_found, forbidden, invalid_input or unavailable.
        code: ErrorCode,
    },
}

/// A node's answer to one request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Response {
    /// Request ID.
    pub id: u64,
    /// Result.
    pub outcome: Outcome,
}

/// One round trip between an enrolled node and the control host.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Exchange {
    /// Owning network.
    pub network_id: NetworkId,
    /// Must be bound to the calling node credential.
    pub node_id: NodeId,
    /// Answers to earlier requests, at most [MAX_EXCHANGE].
    #[serde(default)]
    pub responses: Vec<Response>,
    /// Console positions of the generations the node supervises.
    #[serde(default)]
    pub console: Vec<ConsoleCursor>,
}

/// New work for the node.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Work {
    /// Relayed reads, oldest first.
    pub requests: Vec<Request>,
    /// Console commands to hand to their processes, in sequence order.
    pub console: Vec<ConsoleDelivery>,
}

fn invalid(path: &str, message: &'static str) -> ApiError {
    let mut error = ApiError::new(ErrorCode::InvalidInput, message);
    error.details = json!({ "path": path });
    error
}

fn worker_stopped() -> ApiError {
    ApiError::new(ErrorCode::Internal, "Instance access worker stopped")
}

async fn query<Q: Query>(ctx: &Context, input: Q) -> Result<Q::Output, ApiError> {
    let scope: Boundary = boundary(ctx)?;
    let store = ctx.service::<WriteServices>()?.store.clone();
    tokio::task::spawn_blocking(move || {
        store
            .read(|tx| Ok(input.query(tx, scope)?))
            .map_err(Into::into)
    })
    .await
    .map_err(|_| worker_stopped())?
}

fn failed(outcome: Outcome) -> ApiError {
    match outcome {
        Outcome::Failed {
            code: ErrorCode::NotFound,
        } => ApiError::new(ErrorCode::NotFound, "Not found in the instance workspace"),
        Outcome::Failed {
            code: ErrorCode::Forbidden,
        } => ApiError::new(
            ErrorCode::Forbidden,
            "The path leaves the instance workspace or is a link",
        ),
        Outcome::Failed {
            code: ErrorCode::InvalidInput,
        } => invalid(
            "path",
            "Choose a file for reading or a directory for listing",
        ),
        _ => ApiError::new(
            ErrorCode::Unavailable,
            "The node could not read this instance. Check that the generation still exists",
        ),
    }
}

struct Instances<T>(Arc<Relay>, PhantomData<fn() -> T>);

impl<T> Instances<T> {
    async fn locate(
        &self,
        ctx: &Context,
        input: LocateInstance,
        task: Task,
    ) -> Result<Outcome, ApiError> {
        let instance_id = input.instance_id;
        let Location {
            node_id,
            generation,
            ..
        } = query(ctx, input).await?;
        self.0.call(node_id, instance_id, generation, task).await
    }
}

impl Operation for Instances<InstanceLogs> {
    type Input = InstanceLogs;
    type Output = LogPage;
    const NAME: &'static str = LOGS;
    const CAPABILITY: &'static str = LOGS_GRANT;
    const SUMMARY: &'static str = "Tail or follow one instance's bounded, redacted log";
    const DESCRIPTION: &'static str = "Read up to 1000 lines of a generation's standard output and error. Omit filter.after for the newest lines, then pass back next to follow without losing position. Credentials and personal data are masked.";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Instances<InstanceLogs> {
    async fn execute(&self, ctx: &Context, input: InstanceLogs) -> Result<LogPage, ApiError> {
        input
            .filter
            .validate()
            .map_err(|message| invalid("filter", message))?;
        let locate = LocateInstance {
            network_id: input.network_id,
            group_id: input.group_id,
            instance_id: input.instance_id,
            generation: input.generation,
        };
        match self
            .locate(
                ctx,
                locate,
                Task::Logs {
                    filter: input.filter,
                },
            )
            .await?
        {
            Outcome::Logs { mut page } => {
                for line in &mut page.lines {
                    let (text, changed) = redact(&line.text);
                    line.text = text;
                    page.redacted |= changed;
                }
                Ok(page)
            }
            other => Err(failed(other)),
        }
    }
}

struct Listing;
struct Reading;

/// The workspace grant cannot stand in for permission to inspect player data.
/// Hide the entries as well as their contents: some names are player UUIDs.
pub fn private_entry(part: &str) -> bool {
    let name = part.trim_end_matches(['.', ' ']).to_ascii_lowercase();
    name.starts_with(".tmp")
        // Kept copies of a world from before an upgrade, and their digests.
        || name.starts_with("rollout-checkpoint")
        // Release caches, and the updates and commands a node hands over.
        || name.starts_with("kraken-cache-")
        || name.starts_with("kraken-live-")
        || name.starts_with("game-reload.")
        || matches!(
            name.as_str(),
            "players"
                | "playerdata"
                | "stats"
                | "advancements"
                | "entities"
                | "atoll-furniture.json"
                | ".atoll"
                | ".atoll-privacy"
                | "results"
                | "refused"
                | "console"
                | "clicks"
                | "live.json"
                | "arena.json"
                | "reload.json"
                | "dev.json"
                | "usercache.json"
                | "ops.json"
                | "whitelist.json"
                | "banned-players.json"
                | "banned-ips.json"
        )
}

fn public_entry(name: &str) -> bool {
    !private_entry(name) && !atoll_control::server_privacy::live_report(name)
}

fn file_target(input: &InstanceFile) -> Result<LocateInstance, ApiError> {
    let parts = workspace_path(&input.path)
        .map_err(|_| invalid("path", "Use a relative path inside the instance workspace"))?;
    // The node relay also serves furniture.list and item.delivery.get. Their
    // fixed internal requests may read a report, but a workspace grant alone
    // must not expose the owners of every piece or all delivery receipts.
    if parts.into_iter().any(|part| !public_entry(part)) {
        return Err(ApiError::new(
            ErrorCode::Forbidden,
            "This entry contains private server data",
        ));
    }
    Ok(LocateInstance {
        network_id: input.network_id,
        group_id: input.group_id,
        instance_id: input.instance_id,
        generation: None,
    })
}

impl Operation for Instances<Listing> {
    type Input = InstanceFile;
    type Output = FileListing;
    const NAME: &'static str = FILES_LIST;
    const CAPABILITY: &'static str = FILES_GRANT;
    const SUMMARY: &'static str = "List one directory of an instance workspace";
    const DESCRIPTION: &'static str = "Read-only. Paths are relative to the instance's data directory. Parent components, absolute paths and links are refused and links are never followed.";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Instances<Listing> {
    async fn execute(&self, ctx: &Context, input: InstanceFile) -> Result<FileListing, ApiError> {
        let locate = file_target(&input)?;
        match self
            .locate(
                ctx,
                locate,
                Task::ListFiles {
                    path: input.path.clone(),
                },
            )
            .await?
        {
            Outcome::Listing { mut listing }
                if listing.path == input.path.trim_end_matches('/') =>
            {
                listing.entries.retain(|entry| public_entry(&entry.name));
                Ok(listing)
            }
            other => Err(failed(other)),
        }
    }
}

impl Operation for Instances<Reading> {
    type Input = InstanceFile;
    type Output = FileContent;
    const NAME: &'static str = FILES_READ;
    const CAPABILITY: &'static str = FILES_GRANT;
    const SUMMARY: &'static str = "Read the start of one instance workspace file";
    const DESCRIPTION: &'static str = "Read-only and audited. Returns at most 64 KiB of redacted UTF-8 text and no content for binary files. Parent components, absolute paths and links are refused.";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Instances<Reading> {
    async fn execute(&self, ctx: &Context, input: InstanceFile) -> Result<FileContent, ApiError> {
        let locate = file_target(&input)?;
        match self
            .locate(
                ctx,
                locate,
                Task::ReadFile {
                    path: input.path.clone(),
                },
            )
            .await?
        {
            Outcome::Content { mut content } if content.path == input.path => {
                if let Some(text) = content.text.take() {
                    let (text, changed) = redact(&text);
                    content.text = Some(text);
                    content.redacted |= changed;
                }
                Ok(content)
            }
            other => Err(failed(other)),
        }
    }
}

impl Operation for Instances<Exchange> {
    type Input = Exchange;
    type Output = Work;
    const NAME: &'static str = NODE_ACCESS;
    const CAPABILITY: &'static str = NODE_ASSIGNMENTS;
    const SUMMARY: &'static str =
        "Exchange relayed instance reads and console commands with an enrolled node";
    const DESCRIPTION: &'static str = Self::SUMMARY;
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = false;
}

impl ReadOperation for Instances<Exchange> {
    async fn execute(&self, ctx: &Context, input: Exchange) -> Result<Work, ApiError> {
        if input.responses.len() > MAX_EXCHANGE {
            return Err(invalid("responses", "Send up to 64 responses"));
        }
        // The backlog query also proves that the credential owns this node.
        let scope = boundary(ctx)?;
        let store = ctx.service::<WriteServices>()?.store.clone();
        let backlog = ConsoleBacklog {
            network_id: input.network_id,
            node_id: input.node_id,
            cursors: input.console,
        };
        let console = tokio::task::spawn_blocking(move || {
            backlog.exchange(&store, scope, atoll_types::Timestamp::now())
        })
        .await
        .map_err(|_| worker_stopped())??;
        Ok(Work {
            requests: self.0.exchange(input.node_id, input.responses)?,
            console,
        })
    }
}

/// Install log, file and node exchange operations sharing one relay.
pub(crate) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    let relay = Arc::new(Relay::default());
    registry.register_read(Instances::<InstanceLogs>(relay.clone(), PhantomData))?;
    registry.register_read(Instances::<Listing>(relay.clone(), PhantomData))?;
    registry.register_read(Instances::<Reading>(relay.clone(), PhantomData))?;
    registry.register_read(Instances::<item_status::Lookup>(relay.clone(), PhantomData))?;
    registry.register_read(Instances::<furniture::List>(relay.clone(), PhantomData))?;
    registry.register_read(Instances::<Exchange>(relay, PhantomData))?;
    Ok(())
}

/// An exchange input that answers nothing. See [idle_work].
pub(crate) fn idle_exchange(name: &str, input: &Value) -> bool {
    name == NODE_ACCESS
        && input
            .get("responses")
            .is_none_or(|responses| responses.as_array().is_some_and(Vec::is_empty))
}

/// An exchange result that hands the node no request and no console line.
/// The registry writes no access audit row for such an idle tick.
pub(crate) fn idle_work(output: &Value) -> bool {
    ["requests", "console"]
        .iter()
        .all(|key| output[key].as_array().is_some_and(Vec::is_empty))
}

/// Audit instance reads and console commands against the instance, never
/// against a caller-supplied path or command.
pub(crate) fn audit_target(name: &str, input: &Value) -> Option<String> {
    if ![
        crate::control::NODE_SECRETS,
        LOGS,
        FILES_LIST,
        FILES_READ,
        CONSOLE,
        item_status::NAME,
        furniture::NAME,
        "furniture.remove",
    ]
    .contains(&name)
        && !name.starts_with("actor.")
        && !matches!(
            name,
            "hud.show" | "hud.clear" | "menu.open" | "menu.close" | "scene.play" | "scene.stop"
        )
    {
        return None;
    }
    let id: InstanceId = input.get("instance_id")?.as_str()?.parse().ok()?;
    Some(format!("instance:{id}"))
}

#[test]
fn privacy_rejects_player_folders_before_relay_and_filters_older_nodes() {
    let mut request = InstanceFile {
        network_id: NetworkId::generate(),
        group_id: atoll_types::GroupId::generate(),
        instance_id: InstanceId::generate(),
        path: "world/region".into(),
    };
    assert!(file_target(&request).is_ok());
    assert!(public_entry("region"));
    for folder in [
        "players",
        "playerdata",
        "stats",
        "advancements",
        "PLAYERS. ",
        "kraken-cache-v1",
        "kraken-live-v1",
        "reload.json",
        "game-reload.wasm",
        "game-reload.json",
        "dev.json",
    ] {
        assert!(!public_entry(folder));
        for suffix in ["", "/data", "/profile.json"] {
            request.path = format!("world/{folder}{suffix}");
            assert!(matches!(file_target(&request), Err(e) if e.code == ErrorCode::Forbidden));
        }
    }
}
