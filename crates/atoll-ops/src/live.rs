//! One immutable set of service bindings per active network generation.
//! No component is opened for discovery. A request retains its own snapshot.

use std::{borrow::Cow, collections::BTreeMap, path::PathBuf, sync::Arc};

use atoll_part::{ActivePart, ActiveSet, Operation};
use atoll_store::{ReadTransaction, Storage, Store, View, WriteTx};
use atoll_types::{ApiError, ErrorCode, NetworkId};
use serde_json::{Value, json};

use crate::{
    Call, Context, Contract, Descriptor, Entry, HandlerResult, Preview, ReadAccess, Registry,
    Response, ReviewRules, Risk, WriteServices, kraken, mutation,
    mutation::action::{Action, Identity},
    parts::{self, Age, Latest, Loaded},
};

mod network;

pub use network::NetworkParts;

/// A checked binding selected by the host. The service uses the declared
/// function and the caller in the context, never a function supplied in JSON.
#[derive(Clone, Copy)]
pub struct PartCall<'a> {
    /// Network selected by the authenticated scope.
    pub network: NetworkId,
    /// Exact provider set, including pinned files and grants.
    pub active: &'a ActiveSet,
    /// Owner of the operation.
    pub part: &'a str,
    /// Registered operation name.
    pub name: &'a str,
    /// Checked declaration, including the service function and its ports.
    pub operation: &'a Operation,
}

/// Trusted service host. Attach once with [Registry::with_part_runtime].
/// A missing host cannot acknowledge a delivery.
pub trait PartRuntime: Send + Sync + 'static {
    /// Return only the declared output. Reads cannot stage effects.
    fn read(
        &self,
        _: &Context,
        _: PartCall<'_>,
        _: &Value,
        _: View<'_>,
    ) -> Result<Value, ApiError> {
        Err(unavailable())
    }

    /// Finish everything that cannot run inside the operation's writer. Only
    /// an apply with a valid plan and no receipt gets here. [Self::preview]
    /// and [Self::apply] receive the returned context in that writer.
    fn prepare(&self, ctx: &Context, _: PartCall<'_>, _: &Value) -> Result<Context, ApiError> {
        Ok(ctx.clone())
    }

    /// Describe the proposal and pin every read in the private observation.
    fn preview(
        &self,
        _: &Context,
        _: PartCall<'_>,
        _: &Value,
        _: View<'_>,
    ) -> Result<Preview, ApiError> {
        Err(unavailable())
    }

    /// Validate and stage effects in the operation's writer. Never start a
    /// second transaction. An invalid result rolls back the entire delivery.
    fn apply(
        &self,
        _: &Context,
        _: PartCall<'_>,
        _: &Value,
        _: &mut WriteTx,
    ) -> Result<Value, ApiError> {
        Err(unavailable())
    }

    /// The effects are saved. Runs once, with the context of [Self::prepare],
    /// and not again for a repeated request.
    fn committed(&self, _: &Context) {}
}

fn unavailable() -> ApiError {
    ApiError::new(
        ErrorCode::Unavailable,
        "The service for this part is unavailable",
    )
}

pub(crate) fn validator(schema: &Value) -> Result<jsonschema::Validator, ApiError> {
    struct Offline;
    impl jsonschema::Retrieve for Offline {
        fn retrieve(
            &self,
            _: &jsonschema::Uri<String>,
        ) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
            Err("Only local schema references are available".into())
        }
    }
    jsonschema::options()
        .with_retriever(Offline)
        .build(schema)
        .map_err(|_| {
            ApiError::new(
                ErrorCode::Unavailable,
                "The part schema could not be loaded",
            )
        })
}

struct Binding {
    network: NetworkId,
    active: ActiveSet,
    owner: String,
    name: String,
    // The author writes the summary, so Atoll puts the origin before it.
    description: String,
    operation: Operation,
    // These are immutable for the generation. Compile outside the effect's
    // transaction, not while another caller is waiting to write.
    input: jsonschema::Validator,
    output: jsonschema::Validator,
    runtime: Option<Arc<dyn PartRuntime>>,
}

impl Binding {
    fn call(&self) -> PartCall<'_> {
        PartCall {
            network: self.network,
            active: &self.active,
            part: &self.owner,
            name: &self.name,
            operation: &self.operation,
        }
    }

    fn runtime(&self) -> Result<&dyn PartRuntime, ApiError> {
        self.runtime.as_deref().ok_or_else(unavailable)
    }

    fn descriptor(&self) -> Contract<'_> {
        let op = &self.operation;
        Contract {
            name: &self.name,
            summary: &op.summary,
            description: &self.description,
            capability: &op.right,
            version: op.version,
            risk: op.risk,
            idempotent: op.risk == Risk::Read,
            supports_plan: op.risk != Risk::Read,
            input_schema: op.input.clone(),
            output_schema: op.output.clone(),
        }
    }

    fn check(&self, ctx: &Context, tx: &WriteTx) -> Result<(), ApiError> {
        let right = &self.operation.right;
        ctx.principal.authorize(right, Some(tx))?;
        parts::authorize(
            ctx,
            tx,
            self.network,
            self.active.generation(),
            &self.owner,
            right,
        )
    }

    fn output(&self, value: Value) -> Response {
        if !self.output.is_valid(&value) {
            return Err(ApiError::new(
                ErrorCode::Internal,
                "The part returned a result outside its declared schema",
            ));
        }
        Ok(value)
    }

    fn execute(self: Arc<Self>, ctx: &Context, call: Call) -> HandlerResult {
        let store = &ctx.service::<WriteServices>()?.store;
        if !self.input.is_valid(&call.input) {
            return Err(ApiError::new(
                ErrorCode::InvalidInput,
                "Check the input against this operation's schema",
            ));
        }
        store.preview_write(|tx| Ok(self.check(ctx, tx)?))?;
        ctx.check_deadline()?;
        let input = call.input.clone();
        if self.operation.risk != Risk::Read {
            return Ok((
                mutation::run(self.as_ref(), ctx, call, input)?,
                ReadAccess::default(),
            ));
        }
        if call.mode != crate::Mode::DryRun || call.plan_id.is_some() {
            return Err(ApiError::new(
                ErrorCode::InvalidInput,
                "A read needs no plan or apply",
            ));
        }
        let runtime = self.runtime()?;
        let output =
            store.read(|tx| Ok(runtime.read(ctx, self.call(), &input, View::Snapshot(tx))?))?;
        let output = self.output(output)?;
        let access = ReadAccess {
            check: Some(Arc::new(move |ctx, view| {
                self.check(ctx, view.writer().ok_or_else(unavailable)?)
            })),
            ..ReadAccess::default()
        };
        Ok((output, access))
    }

    fn entry(self: &Arc<Self>) -> Entry<'_> {
        let op = self.clone();
        Entry {
            descriptor: self.descriptor(),
            mcp_allowed: true,
            confirmed: false,
            budget: None,
            handler: Box::new(move |_, ctx, call| {
                let op = op.clone();
                Ok(Box::pin(async move {
                    tokio::task::spawn_blocking(move || op.execute(&ctx, call))
                        .await
                        .map_err(|_| unavailable())?
                }))
            }),
        }
    }
}

impl Action for Binding {
    type Input = Value;
    type Output = Value;
    // Only explicit public declarations may expose a part's activity.
    const DOMAIN_EVENT_ONLY: bool = true;
    // Neither a lost response nor an old plan may run the component again.
    const CHECK_BEFORE_PREPARE: bool = true;
    // The component sees the time of its delivery, so a result can differ
    // between the plan and its application. The plan pins what it read.
    const REPORTED: &'static [&'static str] = &["result"];

    fn identity(&self) -> Identity<'_> {
        Identity {
            name: &self.name,
            version: self.operation.version,
            capability: &self.operation.right,
            risk: self.operation.risk,
            private_review: false,
        }
    }

    fn normalized_input(&self, input: &Value, _: &Value) -> Response {
        Ok(json!([self.owner, self.active.generation(), input]))
    }

    fn authorize(&self, ctx: &Context, _: &Value, tx: &WriteTx) -> Result<(), ApiError> {
        self.check(ctx, tx)
    }

    fn rules(&self, _: &Context, _: &Value, _: View<'_>) -> Result<ReviewRules, ApiError> {
        Ok(ReviewRules::default())
    }

    fn prepare(&self, ctx: &Context, input: &Value) -> Result<Context, ApiError> {
        self.runtime()?.prepare(ctx, self.call(), input)
    }

    fn inspect(&self, ctx: &Context, input: &Value, tx: View<'_>) -> Result<Preview, ApiError> {
        let mut preview = self.runtime()?.preview(ctx, self.call(), input, tx)?;
        mutation::approvals(
            &mut preview,
            self.operation.risk,
            &self.operation.right,
            false,
        );
        Ok(preview)
    }

    fn apply(&self, ctx: &Context, input: Value, tx: &mut WriteTx) -> Response {
        self.output(self.runtime()?.apply(ctx, self.call(), &input, tx)?)
    }

    fn committed(&self, ctx: &Context) {
        if let Some(runtime) = &self.runtime {
            runtime.committed(ctx);
        }
    }

    fn target(&self, _: &Value, impact: &crate::Impact) -> String {
        if impact.resources.is_empty() {
            self.name.clone()
        } else {
            crate::audit::resource_target(&impact.resources)
        }
    }
}

// Bound residency independently of how many networks a host serves. A cache
// miss costs one checked assembly. Old generations drop with in-flight calls.
pub(super) type Cache = Latest<Index>;

pub(super) struct Index {
    directory: PathBuf,
    network: NetworkId,
    pub(super) loaded: Loaded,
    /// Parts that run without their operations, each with the reason.
    unbound: BTreeMap<String, String>,
    operations: BTreeMap<String, Arc<Binding>>,
}

impl Registry {
    /// Supply the host that runs the services of parts.
    pub fn with_part_runtime(mut self, runtime: impl PartRuntime) -> Self {
        self.part_runtime = Some(Arc::new(runtime));
        self.part_cache = Cache::default();
        self
    }

    pub(super) fn index(&self, ctx: &Context) -> Result<Option<Arc<Index>>, ApiError> {
        let (Ok(network), Ok(services), Ok(())) = (
            kraken::network(ctx),
            ctx.service::<WriteServices>(),
            kraken::unrestricted(ctx),
        ) else {
            return Ok(None);
        };
        let store = &services.store;
        let generation = store.read(|tx| {
            Ok(tx
                .get(atoll_store::parts::SETS, &network)?
                .map(|row| row.value.generation))
        })?;
        let Some(generation) = generation else {
            return Ok(None);
        };
        let age = |index: &Index| {
            if index.network == network && index.directory == store.data_dir() {
                index.loaded.age(generation)
            } else {
                Age::Old
            }
        };
        let read = || self.read_index(store, network);
        self.part_cache.get(age, read).map(Some)
    }

    fn read_index(&self, store: &Store, network: NetworkId) -> Result<Index, ApiError> {
        let loaded = parts::loaded(store, network)?;
        let mut unbound = BTreeMap::new();
        let mut operations = BTreeMap::new();
        for part in loaded.active.parts() {
            match self.bind(network, &loaded.active, part) {
                Ok(bound) => operations.extend(bound),
                // The other parts and the built-in operations stay.
                Err(error) => {
                    unbound.insert(part.manifest.id.clone(), error.message);
                }
            }
        }
        Ok(Index {
            directory: store.data_dir().to_owned(),
            network,
            loaded,
            unbound,
            operations,
        })
    }

    /// All operations of one part, or the reason why it can offer none.
    fn bind(
        &self,
        network: NetworkId,
        active: &ActiveSet,
        part: &ActivePart,
    ) -> Result<Vec<(String, Arc<Binding>)>, ApiError> {
        let bind = |(name, operation): (&String, &Operation)| {
            // The resolver already checks other providers and the offline
            // catalogue. Also protect operations registered by this host.
            if self.tools.contains_key(&name.replace('.', "_")) {
                return Err(ApiError::new(
                    ErrorCode::Conflict,
                    format!("This host has an operation {name} of its own"),
                ));
            }
            let binding = Binding {
                network,
                active: active.clone(),
                owner: part.manifest.id.clone(),
                name: name.clone(),
                description: format!(
                    "An operation of the part {}. {}",
                    part.manifest.id, operation.summary
                ),
                operation: operation.clone(),
                input: validator(&operation.input)?,
                output: validator(&operation.output)?,
                runtime: self.part_runtime.clone(),
            };
            Ok((name.clone(), Arc::new(binding)))
        };
        part.documents.operations.iter().map(bind).collect()
    }

    /// Parts of this network that do not run or lack their operations.
    pub(super) fn part_problems(&self, ctx: &Context) -> Result<parts::Problems, ApiError> {
        let Some(index) = self.index(ctx)? else {
            return Ok(parts::Problems::default());
        };
        let unbound = index.unbound.iter().map(|(id, reason)| {
            let text =
                format!("The operations of this part are missing. {reason}. Update the part.");
            (id.clone(), text)
        });
        let broken = index.loaded.broken.iter();
        let broken = broken.map(|(id, why)| (id.clone(), why.text()));
        Ok(parts::Problems(unbound.chain(broken).collect()))
    }

    /// Snapshot of the authorized operation list in this request's network.
    /// Rebuild for each discovery request, including the next page of a list.
    pub fn catalog<'a>(&'a self, ctx: &'a Context) -> Result<Catalog<'a>, ApiError> {
        let mut parts = Vec::new();
        let index = self.index(ctx)?;
        if let Some(index) = &index
            && !index.operations.is_empty()
        {
            let store = &ctx.service::<WriteServices>()?.store;
            store.preview_write(|tx| {
                for op in index.operations.values() {
                    match op.check(ctx, tx) {
                        Ok(()) => parts.push(op.clone()),
                        Err(e)
                            if matches!(e.code, ErrorCode::Forbidden | ErrorCode::Unauthorized) => {
                        }
                        Err(e) => return Err(e.into()),
                    }
                }
                Ok(())
            })?;
        }
        Ok(Catalog {
            builtins: self.descriptors(&ctx.principal).collect(),
            parts,
            index,
        })
    }
}

/// Authorized metadata for a single discovery request. Its owned bindings
/// keep strings alive without interning names from removed releases.
pub struct Catalog<'a> {
    builtins: Vec<&'a Descriptor>,
    parts: Vec<Arc<Binding>>,
    index: Option<Arc<Index>>,
}

impl Catalog<'_> {
    /// The same generation and the same rights, for the pages in Studio.
    pub(super) fn directory(&self) -> parts::Directory {
        let operations = self.descriptors();
        parts::Directory {
            active: self.index.as_ref().map(|index| index.loaded.active.clone()),
            operations: Arc::new(
                operations
                    .iter()
                    .map(|op| (op.name.to_owned(), op.capability.to_owned()))
                    .collect(),
            ),
        }
    }

    /// Stable order across both compiled and contributed operations.
    pub fn descriptors<'a>(&'a self) -> Vec<Cow<'a, Contract<'a>>> {
        let mut items = Vec::<Cow<'a, Contract<'a>>>::new();
        for &op in &self.builtins {
            items.push(Cow::Borrowed(op));
        }
        items.extend(self.parts.iter().map(|op| Cow::Owned(op.descriptor())));
        items.sort_unstable_by(|a, b| a.name.cmp(b.name));
        items
    }

    /// Resolve a contributed tool within this caller's authorized catalogue.
    pub fn part_tool(&self, tool: &str) -> Option<Contract<'_>> {
        self.parts
            .iter()
            .find(|op| op.name.replace('.', "_") == tool)
            .map(|op| op.descriptor())
    }
}

pub(super) fn entry<'a>(index: &'a Option<Arc<Index>>, name: &str) -> Option<Entry<'a>> {
    index.as_ref()?.operations.get(name).map(Binding::entry)
}

/// The player that the arguments of a part's operation name, for the record
/// of a call that only reads or that was refused.
pub(super) fn player_target(
    index: &Option<Arc<Index>>,
    name: &str,
    input: &Value,
) -> Option<String> {
    let binding = index.as_ref()?.operations.get(name)?;
    let player = network::affected(&binding.operation, input)?;
    Some(crate::audit::resource_target(&[player.to_string()]))
}

#[cfg(test)]
mod tests;
