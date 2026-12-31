//! Typed management handlers. The registry authenticates the exact network,
//! supplies the caller and runs the decision again under its commit transaction.
//! No request can set its own authority, author or review identity.

mod batch;
mod catalog;
mod diff;
mod edit;
mod environment;
mod history;
mod read;
mod review;
mod rollout;
mod search;
mod studio;

use std::collections::{BTreeMap, BTreeSet};

use atoll_store::{BlobId, ReadTransaction, Table, WriteTransaction, WriteTx};
use atoll_types::{AccountId, ApiError, ContentId, ErrorCode, GroupId, Impact, NetworkId, TokenId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{
    Draft, DraftId, DraftStatus, Kraken, Result, RevisionMetadata, Schema, distribution::Grant,
    draft, release, schema::invalid, storage,
};

pub use batch::DraftBatch;
pub use diff::*;
pub use edit::*;
pub(crate) use edit::{PROPOSALS, materialize, pending};
pub use environment::*;
pub use history::*;
pub use read::*;
pub use review::*;
pub use rollout::*;
pub use search::*;
pub use studio::*;

type Catalog = BTreeSet<(String, u32)>;
pub(crate) const CATALOG: Table<NetworkId, Catalog> = Table::new("kraken.schema_index", 1);
pub(crate) const BRIEFS: Table<(NetworkId, DraftId), Brief> = Table::new("kraken.briefs", 1);

impl Kraken {
    // Both capabilities are proven by the edit and review-request operations.
    // Staff status alone never implies an additional binding capability.
    fn editor_allows(&self, permission: &str) -> bool {
        matches!(permission, "cms.write" | "content.read")
            || self.binding_permissions.contains(permission)
    }
}

/// Server-resolved caller. Delegation binds both the issuer and exact credential.
#[derive(Clone, Copy)]
pub struct Actor {
    /// Issuing staff account.
    pub account: AccountId,
    /// Delegated credential reference, never its secret.
    pub agent: Option<TokenId>,
    /// True only for interactive staff sessions.
    pub staff: bool,
}

impl Actor {
    fn owns(self, item: &Draft) -> Result<()> {
        if self.account != item.author || self.agent != item.agent {
            return Err(denied());
        }
        Ok(())
    }

    fn require_staff(self) -> Result<()> {
        if !self.staff || self.agent.is_some() {
            return Err(denied());
        }
        Ok(())
    }
}

fn denied() -> ApiError {
    ApiError::new(ErrorCode::Forbidden, "Kraken access denied")
}

fn missing() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "Kraken content unavailable")
}

fn schema(tx: &impl ReadTransaction, network: NetworkId, id: &str, version: u32) -> Result<Schema> {
    if let Some(row) = tx.get(storage::SCHEMAS, &(network, id.to_owned(), version))? {
        return Ok(row.value);
    }
    if id.len() > 128 || !crate::schema::valid_id(id) {
        return Err(missing());
    }
    let catalog = tx.get(CATALOG, &network)?.map(|row| row.value);
    let versions: Vec<_> = catalog
        .into_iter()
        .flatten()
        .filter_map(|(schema, version)| (schema == id).then(|| version.to_string()))
        .collect();
    let message = if versions.is_empty() {
        format!(
            "The content type {id} is not installed in this network. kraken.schema.list shows the installed types"
        )
    } else {
        format!(
            "Version {version} of the content type {id} is not installed in this network. Installed: {}",
            versions.join(", ")
        )
    };
    Err(ApiError::new(ErrorCode::NotFound, message))
}

/// A query using a single snapshot. A host-supplied distribution grant restricts
/// the caller to a published projection, excluding all raw authoring data.
pub trait Query: DeserializeOwned + JsonSchema + Send + 'static {
    /// Result available to the authorized caller.
    type Output: Serialize + JsonSchema + Send + 'static;
    /// Read the exact network. Recheck a projection before releasing its results.
    fn query(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        grant: Option<&Grant>,
    ) -> Result<Self::Output>;
}

type Commit<T> = dyn Fn(&mut WriteTx) -> Result<T> + Send + Sync;

/// Staged domain decision. Only the registry may invoke it, in the same writer
/// that rechecked its observations, approval and request fingerprint.
pub struct Prepared<T> {
    /// Private immutable inputs and revisions for the plan digest.
    pub observed: Value,
    /// Authorized public effects for review.
    pub impact: Impact,
    /// Groups that the network settings in this change send players to, by
    /// entry key and route. The host knows what kind of group each one is.
    pub routes: BTreeMap<String, GroupId>,
    resource: Option<history::Resource>,
    apply: Box<Commit<T>>,
}

impl<T> Prepared<T> {
    fn new(
        observed: Value,
        impact: Impact,
        apply: impl Fn(&mut WriteTx) -> Result<T> + Send + Sync + 'static,
    ) -> Self {
        Self {
            observed,
            impact,
            routes: BTreeMap::new(),
            resource: None,
            apply: Box::new(apply),
        }
    }

    fn leading_to(mut self, routes: BTreeMap<String, GroupId>) -> Self {
        self.routes = routes;
        self
    }
}

/// The routes of one entry, if it holds network settings.
fn routes_of(key: &crate::ContentKey, schema: &str, payload: &Value) -> BTreeMap<String, GroupId> {
    if schema != crate::builtin::NETWORK_SETTINGS {
        return BTreeMap::new();
    }
    serde_json::from_value::<crate::builtin::NetworkSettings>(payload.clone())
        .map(|settings| settings.routes)
        .unwrap_or_default()
        .into_iter()
        .map(|(route, group)| (format!("{} {route}", key.as_str()), group))
        .collect()
}

/// The routes of every network settings entry in a release.
fn release_routes(
    cms: &Kraken,
    manifest: &crate::ReleaseManifest,
) -> Result<BTreeMap<String, GroupId>> {
    let mut routes = BTreeMap::new();
    for row in manifest.content.values() {
        if row.schema == crate::builtin::NETWORK_SETTINGS {
            routes.extend(routes_of(&row.key, &row.schema, &cms.payload(row.digest)?));
        }
    }
    Ok(routes)
}

/// A planned operation. Preview does not persist revisions, blobs or votes.
pub trait Change: DeserializeOwned + Serialize + JsonSchema + Send + 'static {
    /// Bounded receipt, safe to retain for authorized retries.
    type Output: Serialize + JsonSchema + Send + 'static;
    /// Check inputs and resolve all state that affects this action.
    fn preview(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        actor: Actor,
    ) -> Result<Prepared<Self::Output>>;
}

fn impact(target: impl ToString, changes: Value) -> Impact {
    Impact {
        resources: vec![target.to_string()],
        changes,
        affected_players: Some(0),
        cost: Some("Embedded storage only".into()),
        migration: Some("No runtime migration".into()),
        recovery: vec!["Amend or discard the draft before publication.".into()],
        ..Impact::default()
    }
}

/// Bounded attribution and lifecycle information without payloads or discussion.
#[derive(Serialize, JsonSchema)]
pub struct DraftSummary {
    draft_id: DraftId,
    environment: String,
    author: AccountId,
    agent: Option<TokenId>,
    edit_version: u64,
    status: DraftStatus,
    #[schemars(with = "Option<String>")]
    candidate: Option<BlobId>,
    entry_id: Option<ContentId>,
}

impl From<&Draft> for DraftSummary {
    fn from(item: &Draft) -> Self {
        Self {
            draft_id: item.id,
            environment: item.environment.clone(),
            author: item.author,
            agent: item.agent,
            edit_version: item.edit_version,
            status: item.status,
            candidate: item.candidate,
            entry_id: None,
        }
    }
}

/// Author-supplied context for an editable proposal. Never used as authority.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Brief {
    source: Option<String>,
    assumptions: Vec<String>,
    questions: Vec<String>,
}

/// Open an empty changeset. Add or patch entries in separate versioned saves.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateDraft {
    environment: String,
    name: String,
    #[serde(default)]
    brief: Brief,
}

impl Change for CreateDraft {
    type Output = DraftSummary;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        actor: Actor,
    ) -> Result<Prepared<DraftSummary>> {
        let n = cms.network;
        if self.name.len() > 128 || json!(self.brief).to_string().len() > 4096 {
            return Err(invalid("limit name to 128 bytes and brief to 4096 bytes"));
        }
        let item = draft::open(
            tx,
            n,
            &self.environment,
            &self.name,
            actor.account,
            actor.agent,
            crate::ReleaseKind::Changes,
        )?;
        let env = release::environment(tx, n, &self.environment)?;
        let brief = self.brief.clone();
        let id = item.id;
        let impact = impact(
            &env.name,
            json!({"create": self.name, "base": item.base, "agent": actor.agent}),
        );
        Ok(Prepared::new(json!(env), impact, move |tx| {
            draft::insert(tx, n, &item)?;
            tx.put(BRIEFS, &(n, item.id), &brief, Some(0))?;
            Ok(DraftSummary::from(&item))
        })
        .tracking(history::Resource::Draft(id)))
    }
}

/// Close a draft while retaining edit and review evidence.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DiscardDraft {
    draft_id: DraftId,
    expected: u64,
}

impl Change for DiscardDraft {
    type Output = DraftSummary;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        actor: Actor,
    ) -> Result<Prepared<DraftSummary>> {
        let n = cms.network;
        let item = draft::draft(tx, n, self.draft_id)?;
        actor.owns(&item)?;
        crate::parts::ownership::check_import_change(tx, n, &item)?;
        let closed = draft::discard(&item, self.expected)?;
        let mut impact = impact(item.id, json!({"from": item.status, "to": closed.status}));
        impact.recovery = vec!["Recreate the proposal in a new draft.".into()];
        Ok(Prepared::new(json!(item), impact, move |tx| {
            crate::parts::ownership::check_import_change(tx, n, &item)?;
            tx.put(draft::DRAFTS, &(n, closed.id), &closed, None)?;
            crate::distribution::rollout::forget(tx, n, &closed)?;
            Ok(DraftSummary::from(&closed))
        })
        .tracking(history::Resource::Draft(self.draft_id)))
    }
}
