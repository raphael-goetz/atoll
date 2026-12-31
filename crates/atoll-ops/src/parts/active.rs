//! Rebuild a checked network snapshot solely from immutable local objects.
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
    time::{Duration, Instant},
};

use atoll_part::{ActiveSet, Checked, Manifest, Problem, Replacement};
use atoll_store::{
    BlobId, ReadTransaction, Storage, Store, WriteTx,
    parts::{FILES, InstalledPart, InstalledSet, SETS},
};
use atoll_types::{ApiError, ErrorCode, NetworkId};
use serde::Serialize;
use serde_json::Value;

use super::{invalid, latest::Age};
use crate::{
    Context, PrincipalKind,
    auth::{self, PartAuthority},
};

pub(super) type Files = BTreeMap<String, Vec<u8>>;

pub(super) fn problems(errors: Vec<Problem>) -> ApiError {
    let mut error = invalid(
        errors
            .first()
            .map_or_else(|| "Check this part".into(), ToString::to_string),
    );
    error.details = serde_json::json!({"problems":errors});
    error
}

pub(super) fn changed() -> ApiError {
    ApiError::new(
        ErrorCode::Conflict,
        "The installed parts changed. Review the change again",
    )
}

pub(crate) fn damaged() -> ApiError {
    ApiError::new(
        ErrorCode::Unavailable,
        "A checked part file is missing or damaged. Restore it from a backup",
    )
}

pub(super) fn digest(value: &impl Serialize) -> Result<BlobId, ApiError> {
    Ok(BlobId::digest(
        &serde_json::to_vec(value).map_err(atoll_store::Error::from)?,
    ))
}

pub(super) fn load(
    tx: &impl ReadTransaction,
    network: NetworkId,
) -> Result<(u64, InstalledSet), ApiError> {
    Ok(tx
        .get(SETS, &network)?
        .map(|row| (row.version, row.value))
        .unwrap_or_default())
}

pub(super) fn header(bytes: &[u8]) -> Result<Manifest, ApiError> {
    let text = std::str::from_utf8(bytes).map_err(|_| invalid("Save part.toml as UTF-8"))?;
    atoll_part::parse(text).map_err(problems)
}

pub(super) fn choices(part: &InstalledPart) -> Vec<Replacement> {
    part.choices
        .iter()
        .flat_map(|(recipe, steps)| {
            steps.iter().map(move |(step, with)| Replacement {
                recipe: recipe.clone(),
                step: step.clone(),
                with: with.clone(),
            })
        })
        .collect()
}

fn get(store: &Store, id: BlobId) -> Result<Vec<u8>, ApiError> {
    let bytes = store
        .blobs()
        .clone()
        .with_max_bytes(atoll_part::BUNDLE_LIMIT)
        .get(id)
        .map_err(|_| damaged())?;
    if BlobId::digest(&bytes) != id {
        return Err(damaged());
    }
    Ok(bytes)
}

fn folder(
    store: &Store,
    tx: &impl ReadTransaction,
    network: NetworkId,
    part: &InstalledPart,
) -> Result<(BTreeMap<String, BlobId>, Manifest), ApiError> {
    let pins = tx
        .get(FILES, &(network, part.release))?
        .ok_or_else(damaged)?
        .value;
    let manifest = header(&get(store, *pins.get("part.toml").ok_or_else(damaged)?)?)?;
    Ok((pins, manifest))
}

/// A recipe as the installed folder supplies it.
pub(super) fn supplied(
    store: &Store,
    tx: &impl ReadTransaction,
    network: NetworkId,
    part: &InstalledPart,
    recipe: &str,
) -> Result<Value, ApiError> {
    let (pins, manifest) = folder(store, tx, network, part)?;
    let pin = manifest
        .provide
        .iter()
        .find(|(_, item)| item.id == recipe)
        .and_then(|(_, item)| pins.get(&item.file))
        .ok_or_else(damaged)?;
    serde_json::from_slice(&get(store, *pin)?).map_err(|_| damaged())
}

/// Steps of a recipe that an installed folder fills with another recipe.
/// Each comes with that part and its recipe. Local choices are not among them.
pub(super) fn filled(
    store: &Store,
    tx: &impl ReadTransaction,
    network: NetworkId,
    set: &InstalledSet,
    recipe: &str,
) -> Result<BTreeMap<String, (String, String)>, ApiError> {
    let mut steps = BTreeMap::new();
    for (id, part) in set.parts.iter().filter(|(_, part)| part.enabled) {
        // A folder that cannot be read fills nothing. The review names it.
        let Ok((_, manifest)) = folder(store, tx, network, part) else {
            continue;
        };
        for (_, change) in manifest.replace {
            if change.recipe == recipe {
                steps.insert(change.step, (id.clone(), change.with));
            }
        }
    }
    Ok(steps)
}

/// Why a set cannot run, and the part to blame if there is one.
pub(super) struct Fault {
    pub(super) part: Option<String>,
    // Boxed because a good result is the rule and should stay small.
    pub(super) error: Box<ApiError>,
}

fn blame(id: &str) -> impl Fn(ApiError) -> Fault {
    move |error| Fault {
        part: Some(id.to_owned()),
        error: Box::new(error),
    }
}

/// Rebuild every edge in dependency order. Only explicitly uploaded folders
/// and consumers included in the review may change their lock.
pub(super) fn check(
    store: &Store,
    tx: &impl ReadTransaction,
    network: NetworkId,
    set: &InstalledSet,
    incoming: &BTreeMap<String, Files>,
    relock: &BTreeSet<String>,
    deadline: Option<Instant>,
) -> Result<Vec<Checked>, Fault> {
    let mut headers = Vec::new();
    let mut stored = BTreeMap::new();
    for (id, part) in &set.parts {
        let manifest = if let Some(files) = incoming.get(id) {
            files
                .get("part.toml")
                .ok_or_else(damaged)
                .and_then(|bytes| header(bytes))
                .map_err(blame(id))?
        } else if part.enabled {
            let (pins, manifest) = folder(store, tx, network, part).map_err(blame(id))?;
            stored.insert(id.clone(), pins);
            manifest
        } else {
            continue;
        };
        if manifest.id != *id || manifest.version.to_string() != part.version {
            return Err(blame(id)(damaged()));
        }
        headers.push(manifest);
    }
    let resolution = atoll_part::resolve(&headers).map_err(|errors| Fault {
        // A problem of the whole set names the folder of the part it is in.
        part: errors
            .first()
            .and_then(|problem| Some(problem.file.split_once('/')?.0.to_owned())),
        error: Box::new(problems(errors)),
    })?;
    for (id, git) in &resolution.sources {
        if set.parts.get(id).and_then(|p| p.git.as_ref())
            != Some(&(git.url.clone(), git.commit.clone()))
        {
            return Err(blame(id)(invalid(format!(
                "Fetch {id} from the exact Git commit required by its dependent part"
            ))));
        }
    }
    let mut checked = Vec::new();
    for id in resolution.order {
        if deadline.is_some_and(|end| Instant::now() >= end) {
            return Err(Fault {
                part: None,
                error: Box::new(ApiError::new(
                    ErrorCode::Unavailable,
                    "Checking the parts took too long. Try a smaller set",
                )),
            });
        }
        let mut one = || -> Result<Checked, ApiError> {
            let installed = set.parts.get(&id).ok_or_else(damaged)?;
            let files = if let Some(files) = incoming.get(&id) {
                files.clone()
            } else {
                stored
                    .remove(&id)
                    .ok_or_else(damaged)?
                    .into_iter()
                    .map(|(name, pin)| Ok((name, get(store, pin)?)))
                    .collect::<Result<Files, ApiError>>()?
            };
            let part =
                atoll_part::check_files(files, &checked, &choices(installed), &installed.recipes)
                    .map_err(problems)?;
            if !incoming.contains_key(&id)
                && !relock.contains(&id)
                && digest(&part.lock)? != installed.release
            {
                return Err(invalid(format!(
                    "{id} needs the previous version of a dependency. Update its lock first"
                )));
            }
            Ok(part)
        };
        let part = one().map_err(blame(&id))?;
        checked.push(part);
    }
    Ok(checked)
}

/// Why a part that is switched on does not run.
#[derive(Clone, Debug)]
pub enum Broken {
    /// It does not pass its own check, for this reason.
    Fault(String),
    /// It needs this part, which does not pass its check.
    Needs(String),
}

impl Broken {
    /// Name the way out on the page of the part. As long as a part does not
    /// run, nothing else can be installed.
    pub(crate) fn text(&self) -> String {
        match self {
            Self::Fault(reason) => format!(
                "This part does not run. {reason}. You can also update exactly this part or switch it off. New parts and updates of other parts have to wait until then."
            ),
            Self::Needs(id) => format!(
                "This part does not run because it needs {id}, which has a problem. Look at {id} first."
            ),
        }
    }

    /// A notice in the review of a change that goes on without this part.
    pub(super) fn line(&self, id: &str) -> String {
        match self {
            Self::Fault(reason) => format!("{id} does not run. {reason}."),
            Self::Needs(root) => format!("{id} does not run because it needs {root}."),
        }
    }
}

/// Off in this copy of the set only. A part does not run without the ones
/// that it needs either.
pub(super) fn leave_out(
    set: &mut InstalledSet,
    broken: &mut BTreeMap<String, Broken>,
    root: &str,
    reason: &str,
) {
    let mut out = vec![root.to_owned()];
    while let Some(id) = out.pop() {
        for (name, part) in &mut set.parts {
            if !part.enabled {
                continue;
            }
            if *name == id {
                part.enabled = false;
                broken.insert(id.clone(), Broken::Needs(root.to_owned()));
            } else if part.requires.contains_key(&id) {
                out.push(name.clone());
            }
        }
    }
    broken.insert(root.to_owned(), Broken::Fault(reason.to_owned()));
}

/// Everything that is switched on and passes its checks, and why the rest
/// does not. One broken part must not take the others down with it.
pub(super) fn healthy(
    store: &Store,
    tx: &impl ReadTransaction,
    network: NetworkId,
    set: &InstalledSet,
    deadline: Option<Instant>,
) -> Result<(Vec<Checked>, BTreeMap<String, Broken>), ApiError> {
    let mut set = set.clone();
    let mut broken = BTreeMap::new();
    let (incoming, relock) = Default::default();
    loop {
        let Fault { part, error } =
            match check(store, tx, network, &set, &incoming, &relock, deadline) {
                Ok(checked) => return Ok((checked, broken)),
                Err(fault) => fault,
            };
        match part.filter(|id| set.parts.get(id).is_some_and(|part| part.enabled)) {
            Some(id) => leave_out(&mut set, &mut broken, &id, &error.message),
            None => return Err(*error),
        }
    }
}

/// How long a part stays out before its files are read again. It can recover
/// without a switch, for example once they are restored from a backup.
pub const RECHECK: Duration = Duration::from_secs(60);

/// One generation of a network's parts.
pub struct Loaded {
    /// The parts that run.
    pub active: ActiveSet,
    /// Parts that are switched on and do not run, each with the reason.
    pub broken: BTreeMap<String, Broken>,
    at: Instant,
}

impl Loaded {
    /// How well this describes the given generation.
    pub fn age(&self, generation: u64) -> Age {
        if self.active.generation() != generation {
            Age::Old
        } else if self.broken.is_empty() || self.at.elapsed() < RECHECK {
            Age::Current
        } else {
            Age::Due
        }
    }
}

/// Load one coherent generation for this network. Bytes are checked at
/// assembly and again on demand. No Git, checkout or guest is needed.
pub fn loaded(store: &Store, network: NetworkId) -> Result<Loaded, ApiError> {
    let at = Instant::now();
    let (set, checked, broken) = store.read(|tx| {
        let (_, set) = load(tx, network)?;
        let (checked, broken) = healthy(store, tx, network, &set, None)?;
        Ok((set, checked, broken))
    })?;
    Ok(Loaded {
        active: assemble(store, &set, checked, HashMap::new())?,
        broken,
        at,
    })
}

/// The parts of this network that run.
pub fn active(store: &Store, network: NetworkId) -> Result<ActiveSet, ApiError> {
    Ok(loaded(store, network)?.active)
}

pub(super) fn assemble(
    store: &Store,
    set: &InstalledSet,
    checked: Vec<Checked>,
    pending: HashMap<BlobId, Vec<u8>>,
) -> Result<ActiveSet, ApiError> {
    let grants = set
        .parts
        .iter()
        .map(|(id, p)| (id.clone(), p.grants.clone()))
        .collect();
    // Updates check disabled folders too, but their exports stay inactive.
    let checked = checked
        .into_iter()
        .filter(|p| set.parts.get(&p.lock.id).is_some_and(|part| part.enabled))
        .collect();
    let blobs = store
        .blobs()
        .clone()
        .with_max_bytes(atoll_part::BUNDLE_LIMIT);
    ActiveSet::from_checked(set.generation, checked, &grants, move |hash| {
        let digest = hash.parse().ok()?;
        pending
            .get(&digest)
            .cloned()
            .or_else(|| blobs.get(digest).ok())
    })
    .map_err(problems)
}

pub(super) fn permitted(
    ctx: &Context,
    part: &InstalledPart,
    right: &str,
    tx: Option<&WriteTx>,
) -> bool {
    // A part always holds the rights that it defines. The check has made
    // sure that these are no names of Atoll or of another part.
    auth::delegable(right)
        && (part.defines.contains(right)
            || (right == "players.read"
                && matches!(
                    ctx.principal.kind(),
                    PrincipalKind::Agent | PrincipalKind::Api
                ))
            || ctx.principal.authorize(right, tx).is_ok())
}

/// The account that answers for a part does not hold this right, or no
/// longer. Only an install or an update can put another account in its place.
fn denied(right: &str) -> ApiError {
    let message = if auth::delegable(right) {
        format!(
            "Whoever approves this part needs the right {right} in this network. An owner can install or update it"
        )
    } else {
        format!("No part can have the right {right}")
    };
    ApiError::new(ErrorCode::Forbidden, message)
}

/// The approved rights that still count, now that this account answers for
/// them.
fn held(
    ctx: &Context,
    tx: &WriteTx,
    network: NetworkId,
    part: &InstalledPart,
    account: &str,
) -> Result<BTreeSet<String>, ApiError> {
    let grants = ctx
        .service::<Arc<dyn PartAuthority>>()?
        .grants(tx, account, network)?;
    let mut rights = part.grants.clone();
    rights.retain(|right| {
        auth::delegable(right) && (grants.contains(right) || part.defines.contains(right))
    });
    Ok(rights)
}

/// Rights that this part can use at this moment. None are left once the
/// person who approved it has lost the account.
pub(super) fn usable(
    ctx: &Context,
    tx: &WriteTx,
    network: NetworkId,
    part: &InstalledPart,
) -> Result<BTreeSet<String>, ApiError> {
    match held(ctx, tx, network, part, &part.issuer) {
        Err(error) if matches!(error.code, ErrorCode::Forbidden | ErrorCode::Unauthorized) => {
            Ok(BTreeSet::new())
        }
        other => other,
    }
}

fn live<'a>(
    ctx: &Context,
    tx: &WriteTx,
    network: NetworkId,
    part: &InstalledPart,
    account: &str,
    rights: impl IntoIterator<Item = &'a str>,
) -> Result<(), ApiError> {
    let held = held(ctx, tx, network, part, account)?;
    match rights.into_iter().find(|right| !held.contains(*right)) {
        Some(right) => Err(denied(right)),
        None => Ok(()),
    }
}

/// Only a newly reviewed release can change the issuer. Switching a part
/// back on or editing one recipe cannot revive a revoked installation.
pub(super) fn approve(
    ctx: &Context,
    tx: &WriteTx,
    network: NetworkId,
    part: &InstalledPart,
    reviewer: &str,
) -> Result<(), ApiError> {
    for right in &part.grants {
        if !permitted(ctx, part, right, Some(tx)) {
            return Err(denied(right));
        }
    }
    let rights = || part.grants.iter().map(String::as_str);
    live(ctx, tx, network, part, reviewer, rights())?;
    if reviewer != part.issuer {
        live(ctx, tx, network, part, &part.issuer, rights())?;
    }
    Ok(())
}

/// Check the active generation, approved rights and live authority of the
/// approving staff member in the effect's own writer. A caller-facing action
/// must additionally authorize its caller. No dependency conveys rights.
pub fn authorize(
    ctx: &Context,
    tx: &WriteTx,
    network: NetworkId,
    generation: u64,
    part: &str,
    right: &str,
) -> Result<(), ApiError> {
    let (_, set) = load(tx, network)?;
    if set.generation != generation {
        return Err(changed());
    }
    let part = set
        .parts
        .get(part)
        .filter(|p| p.enabled)
        .ok_or_else(changed)?;
    live(ctx, tx, network, part, &part.issuer, [right])
}
