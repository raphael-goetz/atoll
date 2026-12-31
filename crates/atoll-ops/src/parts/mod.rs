//! Network part management. Fetching is separate from changing an active
//! generation. An installation needs only the already staged folder.
mod active;
mod change;
mod dependents;
mod dismiss;
mod git;
mod latest;
mod studio;
mod view;

use atoll_part::Git;
use atoll_store::{ReadTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    Context, Impact, Mutation, Operation, Preview, RegistrationError, Registry, Risk,
    uploads::{FileUploadId, parts::Fetched},
};

pub(crate) use active::damaged;
pub use active::{Broken, Loaded, RECHECK, active, authorize, loaded};
pub use atoll_part::encode_folder;
pub use latest::{Age, Latest};
pub(crate) use studio::Directory;
pub(crate) use view::Problems;

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_mutation(Fetch)?;
    registry.register_read(view::List)?;
    registry.register_read(view::Inspect)?;
    registry.register_read(studio::List)?;
    registry.register_read(studio::Get)?;
    registry.register_mutation(dismiss::Dismiss)?;
    change::register(registry)
}

fn network(ctx: &Context) -> Result<atoll_types::NetworkId, ApiError> {
    crate::kraken::unrestricted(ctx)?;
    crate::kraken::network(ctx)
}

fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::InvalidInput, message)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Repository {
    /// Public HTTPS Git repository, with part.toml at its root.
    url: String,
    /// Full lowercase commit ID, not a tag or branch.
    commit: String,
}

impl Repository {
    fn source(&self) -> Result<Git, ApiError> {
        let git = Git {
            url: self.url.clone(),
            commit: self.commit.clone(),
        };
        if !git.valid() {
            return Err(invalid(
                "Use a public HTTPS Git address and a full lowercase commit ID",
            ));
        }
        Ok(git)
    }
}

#[derive(Serialize, JsonSchema)]
struct Staged {
    /// Pass this handle unchanged to part.install or part.update.
    upload: FileUploadId,
}

struct Fetch;

impl Operation for Fetch {
    type Input = Repository;
    type Output = Staged;
    const NAME: &'static str = "part.fetch";
    const SUMMARY: &'static str = "Stage a part from an exact Git commit";
    const DESCRIPTION: &'static str = "In the selected network, fetch a public HTTPS repository by full commit. The resulting upload expires and does not install or run the part.";
    const CAPABILITY: &'static str = "parts.manage";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

impl Mutation for Fetch {
    const CHECK_BEFORE_PREPARE: bool = true;

    fn prepare(&self, ctx: &Context, input: &Repository) -> Result<Context, ApiError> {
        network(ctx)?;
        let source = input.source()?;
        let staged = Fetched::stage(ctx, source.clone(), || {
            let files = git::fetch(&source, ctx.deadline)?;
            encode_folder(&files).map_err(|e| invalid(e.to_string()))
        })?;
        Ok(ctx.clone().with_service(staged))
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &Repository,
        _: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let network = network(ctx)?;
        let source = input.source()?;
        Ok(Preview {
            observed: json!(network),
            impact: Impact {
                changes: json!({"repository":source.url,"commit":source.commit}),
                resources: vec![network.to_string()],
                ..Default::default()
            },
        })
    }

    fn apply(&self, ctx: &Context, _: Repository, tx: &mut WriteTx) -> Result<Staged, ApiError> {
        Ok(Staged {
            upload: ctx.service::<Fetched>()?.publish(ctx, tx)?,
        })
    }
}
