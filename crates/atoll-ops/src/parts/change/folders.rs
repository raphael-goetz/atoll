//! Plan a replacement against the old dependency graph. A new manifest
//! cannot opt an unrelated installation into this review.

use atoll_store::parts::{Offer, PlayerList};

use super::*;
use crate::parts::active::{Broken, Fault};

pub(super) type Pins = BTreeMap<String, BTreeMap<String, BlobId>>;
pub(super) type Handles = BTreeMap<String, (FileUploadId, u64)>;

#[derive(Default)]
pub(super) struct Folders {
    pub(super) handles: Handles,
    pub(super) files: BTreeMap<String, active::Files>,
    pub(super) pins: Pins,
    /// Own versions of a recipe that the new folder leaves no room for.
    pub(super) conflicts: Vec<String>,
    /// Parts that do not run and stay out of this change.
    pub(super) broken: BTreeMap<String, Broken>,
    /// The part only goes back to its original recipes.
    pub(super) resets: bool,
    consumers: BTreeSet<String>,
    bytes: u64,
}

/// What this release adds for players, for readers without its files.
fn offers(found: &atoll_part::Checked) -> Offer {
    let mut offers = Offer::default();
    for (_, word) in &found.manifest.words {
        let words = offers.words.entry(word.entry.clone()).or_default();
        words.insert(word.name.clone(), word.label.clone());
    }
    for (_, item) in &found.manifest.provide {
        if let atoll_part::Kind::List { command } = &item.kind
            && let Some(list) = found.documents.lists.get(&item.id)
        {
            let title = found.documents.titles.get(&item.id);
            offers.lists.insert(
                item.id.clone(),
                PlayerList {
                    title: title.unwrap_or(&item.id).clone(),
                    entry: list.entry.clone(),
                    command: command.clone(),
                    words: list.looks.iter().filter_map(|l| l.click.clone()).collect(),
                },
            );
        }
    }
    let mut events = found
        .documents
        .recipes
        .values()
        .filter_map(|r| r.on.as_ref());
    offers.figures = events.any(|on| on.event == atoll_part::FIGURE);
    offers
}

fn consumers(set: &InstalledSet, root: &str) -> BTreeSet<String> {
    let mut group = BTreeSet::from([root.to_owned()]);
    loop {
        let start = group.len();
        for (name, part) in &set.parts {
            if part.requires.keys().any(|id| group.contains(id)) {
                group.insert(name.clone());
            }
        }
        if group.len() == start {
            group.remove(root);
            return group;
        }
    }
}

impl Folders {
    pub(super) fn stage(
        &mut self,
        ctx: &Context,
        tx: &impl ReadTransaction,
        next: &mut InstalledSet,
        action: &Action<'_>,
    ) -> Result<String, ApiError> {
        let Some(handle) = action.upload() else {
            return Ok(action.target().ok_or_else(missing)?.to_owned());
        };
        if let Action::Update(input) = action {
            self.consumers = consumers(next, &input.id);
        }
        let id = self.add(ctx, tx, next, handle)?;
        if action.target().is_some_and(|target| id != target) {
            return Err(invalid(format!(
                "This folder belongs to {id}. Choose the installed part's folder"
            )));
        }
        if let Action::Update(input) = action {
            for handle in &input.together {
                let name = self.add(ctx, tx, next, *handle)?;
                if !self.consumers.contains(&name) {
                    return Err(invalid(format!(
                        "Choose an installed part that uses {id}. Update {name} separately"
                    )));
                }
            }
        }
        Ok(id)
    }

    fn add(
        &mut self,
        ctx: &Context,
        tx: &impl ReadTransaction,
        next: &mut InstalledSet,
        handle: FileUploadId,
    ) -> Result<String, ApiError> {
        ctx.check_deadline()?;
        let (version, bytes, git) = uploads::parts::folder(ctx, tx, handle)?;
        self.bytes = self.bytes.saturating_add(bytes.len() as u64);
        if self.bytes > 128 * 1024 * 1024 {
            return Err(invalid("Keep the combined uploads within 128 MiB"));
        }
        let files = atoll_part::decode_folder(&bytes).map_err(|e| invalid(e.to_string()))?;
        let manifest = header(files.get("part.toml").ok_or_else(damaged)?)?;
        let id = manifest.id.clone();
        if self.handles.insert(id.clone(), (handle, version)).is_some() {
            return Err(invalid(format!("Choose only one folder for {id}")));
        }
        let before = next.parts.get(&id);
        let mut exports = BTreeMap::new();
        for (_, item) in &manifest.provide {
            let file = files
                .get(&item.file)
                .ok_or_else(|| invalid(format!("Add the missing file {}", item.file)))?;
            let fingerprint = digest(&(item, BlobId::digest(file)))?;
            exports.insert(
                item.id.clone(),
                (view::kind(&item.kind).into(), fingerprint),
            );
        }
        let recipes = match before {
            Some(old) => {
                let store = &ctx.service::<WriteServices>()?.store;
                let network = network(ctx)?;
                let (kept, conflicts) = recipe::carry(store, tx, network, old, &manifest, &files)?;
                self.conflicts.extend(conflicts);
                kept
            }
            None => BTreeMap::new(),
        };
        let pins = files
            .iter()
            .filter(|(name, _)| name.as_str() != "part.lock")
            .map(|(name, bytes)| (name.clone(), BlobId::digest(bytes)))
            .collect();
        let part = InstalledPart {
            version: manifest.version.to_string(),
            enabled: before.is_none_or(|p| p.enabled),
            release: BlobId::digest(&[]),
            git: git.map(|g| (g.url, g.commit)),
            issuer: String::new(),
            grants: manifest.rights.clone(),
            // Known once the set is checked. A dependency may own a name.
            defines: BTreeSet::new(),
            listens: BTreeMap::new(),
            exports,
            offers: Offer::default(),
            muted: before.map(|p| p.muted.clone()).unwrap_or_default(),
            requires: manifest
                .require
                .iter()
                .map(|(_, dep)| (dep.id.clone(), None))
                .collect(),
            choices: before.map(|p| p.choices.clone()).unwrap_or_default(),
            recipes,
        };
        next.parts.insert(id.clone(), part);
        self.pins.insert(id.clone(), pins);
        self.files.insert(id.clone(), files);
        Ok(id)
    }

    /// Check a set in which something is added or replaced. A part that did
    /// not run before is in the way of every such change but its own repair.
    fn fit(
        &self,
        ctx: &Context,
        tx: &impl ReadTransaction,
        network: NetworkId,
        previous: &InstalledSet,
        next: &InstalledSet,
        target: &str,
    ) -> Result<(Vec<atoll_part::Checked>, BTreeMap<String, Broken>), ApiError> {
        let store = &ctx.service::<WriteServices>()?.store;
        let deadline = Some(ctx.deadline);
        let check = |set: &InstalledSet| {
            active::check(
                store,
                tx,
                network,
                set,
                &self.files,
                &self.consumers,
                deadline,
            )
        };
        let relocks = self
            .consumers
            .iter()
            .any(|id| previous.parts[id].enabled && !self.files.contains_key(id));
        let first = match check(next) {
            Ok(checked) if !relocks => return Ok((checked, BTreeMap::new())),
            first => first,
        };
        // Verify the stored locks before deriving new ones from the same
        // immutable bytes. Never turn a broken installation into a fresh pin.
        let (_, was) = active::healthy(store, tx, network, previous, deadline)?;
        let own = |id: &str| id == target || self.files.contains_key(id);
        let mut faults = was.iter().filter_map(|(id, why)| match why {
            Broken::Fault(reason) if !own(id) => Some((id, reason)),
            _ => None,
        });
        let refuse = |id: &str, reason: &str| {
            invalid(format!(
                "{id} does not run and is in the way. {reason}. Update exactly this part or switch it off first"
            ))
        };
        if !was.contains_key(target) {
            return match faults.next() {
                Some((id, reason)) => Err(refuse(id, reason)),
                None => first
                    .map(|checked| (checked, BTreeMap::new()))
                    .map_err(|fault| self.explain(fault, target)),
            };
        }
        // This change repairs a part. Others that did not run before either
        // stay out until it is their turn, except for what the part needs.
        let mut rest = next.clone();
        let mut broken = BTreeMap::new();
        for (id, reason) in faults {
            active::leave_out(&mut rest, &mut broken, id, reason);
        }
        loop {
            let needed = broken.iter().find_map(|(id, why)| match why {
                Broken::Needs(root) if own(id) => Some(root),
                _ => None,
            });
            if let Some(root) = needed
                && let Some(Broken::Fault(reason)) = broken.get(root)
            {
                return Err(refuse(root, reason));
            }
            let fault = match check(&rest) {
                Ok(checked) => return Ok((checked, broken)),
                Err(fault) => fault,
            };
            match &fault.part {
                Some(id) if !own(id) && was.contains_key(id) && !broken.contains_key(id) => {
                    active::leave_out(&mut rest, &mut broken, id, &fault.error.message);
                }
                _ => return Err(self.explain(fault, target)),
            }
        }
    }

    // The reasons speak of a folder without its name. Add it if this is not
    // the one that the change is about.
    fn explain(&self, Fault { part, error }: Fault, target: &str) -> ApiError {
        let reason = &error.message;
        match part.filter(|id| !self.files.contains_key(id) && !reason.contains(id.as_str())) {
            Some(id) if id != target => invalid(format!(
                "{id} would not run any more with this change. {reason}"
            )),
            Some(_) if error.code == ErrorCode::Unavailable => {
                invalid(format!("{reason}, or update exactly this part"))
            }
            _ => *error,
        }
    }

    /// `gains` names the part for which something is added or replaced. There
    /// is none if one is switched off or removed.
    pub(super) fn resolve(
        &mut self,
        ctx: &Context,
        tx: &impl ReadTransaction,
        network: NetworkId,
        previous: &InstalledSet,
        next: &mut InstalledSet,
        gains: Option<&str>,
    ) -> Result<Vec<atoll_part::Checked>, ApiError> {
        let store = &ctx.service::<WriteServices>()?.store;
        let healthy =
            |set: &InstalledSet| active::healthy(store, tx, network, set, Some(ctx.deadline));
        let (checked, broken) = match gains {
            Some(target) => match self.fit(ctx, tx, network, previous, next, target) {
                // The part has another problem too. An update solves that, but
                // only once the own recipes are no longer in its way.
                Err(_) if self.resets && healthy(previous)?.1.contains_key(target) => {
                    healthy(next)?
                }
                found => found?,
            },
            // The way out of a broken part is to switch off what needs it and
            // then the part itself. Its own state cannot be in the way.
            None => healthy(next)?,
        };
        self.broken = broken;
        for found in &checked {
            let id = &found.lock.id;
            let part = next.parts.get_mut(id).ok_or_else(damaged)?;
            part.defines.clone_from(&found.documents.rights);
            part.offers = offers(found);
            let lists = &part.offers.lists;
            part.muted
                .retain(|id| lists.get(id).is_some_and(|list| list.command.is_some()));
            let recipes = found.documents.recipes.values();
            part.listens = recipes
                .filter_map(|recipe| Some((recipe.on.as_ref()?.event.clone(), 0)))
                .collect();
            let release = digest(&found.lock)?;
            if !self.handles.contains_key(id) {
                if part.release == release {
                    continue;
                }
                if !self.consumers.contains(id) {
                    return Err(damaged());
                }
                // A compatible consumer keeps its original source, issuer,
                // version and files. Only its transitive lock changes.
                let pins = tx
                    .get(FILES, &(network, part.release))?
                    .ok_or_else(damaged)?
                    .value;
                self.pins.insert(id.clone(), pins);
            } else if let Some(old) = previous.parts.get(id)
                && old.version == part.version
                && old.release != release
                && (old.git != part.git
                    || tx
                        .get(FILES, &(network, old.release))?
                        .ok_or_else(damaged)?
                        .value
                        != self.pins[id])
            {
                return Err(invalid(format!(
                    "Give the changed folder a new version for {id}"
                )));
            }
            part.release = release;
            part.requires = found
                .lock
                .dependencies
                .values()
                .map(|pin| {
                    let selection = parts::DependencyPin {
                        version: pin.version.to_string(),
                        release: pin.digest.parse().map_err(|_| damaged())?,
                    };
                    Ok((pin.provider.clone(), Some(selection)))
                })
                .collect::<Result<_, ApiError>>()?;
        }
        Ok(checked)
    }

    /// Why the code of a new folder cannot run here, if it cannot. The host
    /// tries it now, so that no click has to find out.
    pub(super) fn compile(
        &self,
        ctx: &Context,
        checked: &[atoll_part::Checked],
    ) -> Result<Option<String>, ApiError> {
        let Ok(host) = ctx.service::<Arc<dyn Service>>() else {
            return Ok(None);
        };
        for found in checked {
            let Some(files) = self.files.get(&found.lock.id) else {
                continue;
            };
            for (_, item) in &found.manifest.provide {
                if !matches!(item.kind, Kind::Service { .. }) {
                    continue;
                }
                ctx.check_deadline()?;
                if let Err(error) = host.compile(files.get(&item.file).ok_or_else(damaged)?) {
                    let reason = error.message.trim_end_matches('.');
                    return Ok(Some(format!("{} cannot run here. {reason}", item.id)));
                }
            }
        }
        Ok(None)
    }

    pub(super) fn publish(&self, ctx: &Context) -> Result<BlobHold, ApiError> {
        let blobs = ctx.service::<WriteServices>()?.store.blobs();
        let hold = blobs
            .hold(self.pins.values().flat_map(|pins| pins.values().copied()))
            .map_err(atoll_store::Error::from)?;
        for (id, files) in &self.files {
            for (name, pin) in &self.pins[id] {
                ctx.check_deadline()?;
                let bytes = files.get(name).ok_or_else(damaged)?;
                let saved = blobs.put(bytes).map_err(|_| {
                    ApiError::new(
                        ErrorCode::Unavailable,
                        "Could not save the checked files. Check free disk space and the blob store",
                    )
                })?;
                if saved != *pin {
                    return Err(damaged());
                }
            }
        }
        Ok(hold)
    }
}
