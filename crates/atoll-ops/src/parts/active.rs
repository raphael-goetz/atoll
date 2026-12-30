//! Rebuild a checked network snapshot solely from immutable local objects.
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
};

use atoll_part::{ActiveSet, Checked, Manifest, Problem, Replacement};
use atoll_store::{
    BlobId, ReadTransaction, Storage, Store, WriteTx,
    parts::{FILES, InstalledPart, InstalledSet, SETS},
};
use atoll_types::{ApiError, ErrorCode, NetworkId};
use serde::Serialize;

use super::invalid;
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

/// Rebuild every edge in dependency order. Only explicitly uploaded folders
/// and consumers included in the review may change their lock.
pub(super) fn check(
    store: &Store,
    tx: &impl ReadTransaction,
    network: NetworkId,
    set: &InstalledSet,
    incoming: &BTreeMap<String, Files>,
    relock: &BTreeSet<String>,
    deadline: Option<std::time::Instant>,
) -> Result<Vec<Checked>, ApiError> {
    let mut headers = Vec::new();
    let mut stored = BTreeMap::new();
    for (id, part) in &set.parts {
        let manifest = if let Some(files) = incoming.get(id) {
            header(files.get("part.toml").ok_or_else(damaged)?)?
        } else if part.enabled {
            let pins = tx
                .get(FILES, &(network, part.release))?
                .ok_or_else(damaged)?
                .value;
            let bytes = get(store, *pins.get("part.toml").ok_or_else(damaged)?)?;
            stored.insert(id.clone(), pins);
            header(&bytes)?
        } else {
            continue;
        };
        if manifest.id != *id || manifest.version.to_string() != part.version {
            return Err(damaged());
        }
        headers.push(manifest);
    }
    let resolution = atoll_part::resolve(&headers).map_err(problems)?;
    for (id, git) in &resolution.sources {
        if set.parts.get(id).and_then(|p| p.git.as_ref())
            != Some(&(git.url.clone(), git.commit.clone()))
        {
            return Err(invalid(format!(
                "Fetch {id} from the exact Git commit required by its dependent part"
            )));
        }
    }
    let mut checked = Vec::new();
    for id in resolution.order {
        if deadline.is_some_and(|end| std::time::Instant::now() >= end) {
            return Err(ApiError::new(
                ErrorCode::Unavailable,
                "Checking the parts took too long. Try a smaller set",
            ));
        }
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
            atoll_part::check_files(files, &checked, &choices(installed)).map_err(problems)?;
        if !incoming.contains_key(&id)
            && !relock.contains(&id)
            && digest(&part.lock)? != installed.release
        {
            return Err(invalid(format!(
                "{id} needs the previous version of a dependency. Update its lock first"
            )));
        }
        checked.push(part);
    }
    Ok(checked)
}

/// Load one coherent generation for this network. Bytes are checked at
/// assembly and again on demand. No Git, checkout or guest is needed.
pub fn active(store: &Store, network: NetworkId) -> Result<ActiveSet, ApiError> {
    let (set, checked) = store.read(|tx| {
        let (_, set) = load(tx, network)?;
        let checked = check(
            store,
            tx,
            network,
            &set,
            &BTreeMap::new(),
            &BTreeSet::new(),
            None,
        )?;
        Ok((set, checked))
    })?;
    assemble(store, &set, checked, HashMap::new())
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

// A part may read its own state and its own public events. This cannot
// shadow a host capability or grant access to another provider's records.
fn own_read(part: &InstalledPart, right: &str) -> bool {
    right
        .strip_suffix(".read")
        .and_then(|name| part.exports.get(name))
        .is_some_and(|(kind, _)| matches!(kind.as_str(), "state" | "event"))
        && atoll_part::catalogue().is_ok_and(|catalogue| {
            !catalogue
                .values()
                .any(|entry| entry.right.as_deref() == Some(right))
        })
}

pub(super) fn permitted(
    ctx: &Context,
    part: &InstalledPart,
    right: &str,
    tx: Option<&WriteTx>,
) -> bool {
    auth::delegable(right)
        && (own_read(part, right)
            || (right == "players.read"
                && matches!(
                    ctx.principal.kind(),
                    PrincipalKind::Agent | PrincipalKind::Api
                ))
            || ctx.principal.authorize(right, tx).is_ok())
}

pub(super) fn denied(right: &str) -> ApiError {
    ApiError::new(
        ErrorCode::Forbidden,
        format!("The installer cannot grant {right} in this network"),
    )
}

fn live<'a>(
    ctx: &Context,
    tx: &WriteTx,
    network: NetworkId,
    part: &InstalledPart,
    account: &str,
    rights: impl IntoIterator<Item = &'a str>,
) -> Result<(), ApiError> {
    let grants = ctx
        .service::<Arc<dyn PartAuthority>>()?
        .grants(tx, account, network)?;
    for right in rights {
        if !part.grants.contains(right)
            || !auth::delegable(right)
            || !(grants.contains(right) || own_read(part, right))
        {
            return Err(denied(right));
        }
    }
    Ok(())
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
