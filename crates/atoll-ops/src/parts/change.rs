//! Preview and apply share one decision. Only the generation, upload handle,
//! content references and live grants need checking in the exclusive writer.
mod folders;
mod recipe;

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use atoll_control::settlement::{
    Service, clock, failures, ledger,
    records::{self, State},
};
use atoll_kraken::{
    Kraken,
    history::{Attribution, Reason},
    operations::{Query, Search},
};
use atoll_part::Kind;
use atoll_store::{
    BlobHold, BlobId, ReadTransaction, Storage, WriteTransaction, WriteTx,
    parts::{self, FILES, InstalledPart, InstalledSet},
};
use atoll_types::{ApiError, ErrorCode, NetworkId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    active::{self, changed, damaged, digest, header, load},
    dependents, invalid, network,
    view::{self, Target, missing},
};
use crate::{
    Context, Impact, Mutation, Operation, PartContent, Preview, RegistrationError, Registry,
    ReviewRules, Risk, WriteServices,
    auth::{self, PartAuthority},
    mutation::VerifiedReview,
    uploads::{self, FileUploadId},
};

pub(super) use recipe::fill;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct InstallInput {
    /// Completed part folder upload or handle from part.fetch.
    upload: FileUploadId,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct UpdateInput {
    /// Installed part ID. The new folder must have the same ID.
    id: String,
    /// Completed part folder upload or handle from part.fetch.
    upload: FileUploadId,
    /// Optional uploads for installed consumers that need new folders in this switch.
    #[serde(default)]
    together: Vec<FileUploadId>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Data {
    /// Keep entries and progress. Erasing records is a separate privacy decision.
    Keep,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RemoveInput {
    id: String,
    data: Data,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReplaceInput {
    /// Part that owns the outer recipe.
    id: String,
    recipe: String,
    step: String,
    /// Inner recipe ID. Omit to reset this step to the folder's choice.
    with: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CommandInput {
    /// Part that owns the list.
    id: String,
    /// List that the command opens.
    list: String,
    /// Whether players can use the command. Menus open the list either way.
    on: bool,
}

#[derive(Serialize, JsonSchema)]
struct Switched {
    id: String,
    generation: u64,
    installed: bool,
    enabled: bool,
    /// Development draft awaiting review, if any.
    draft_id: Option<String>,
    /// What still needs to be published.
    publication: String,
}

enum Action<'a> {
    Install(FileUploadId),
    Update(&'a UpdateInput),
    Disable(&'a str),
    Enable(&'a str),
    Remove(&'a RemoveInput),
    Replace(&'a ReplaceInput),
    Command(&'a CommandInput),
    Save(&'a recipe::SaveInput),
    Reset(&'a str),
}

impl Action<'_> {
    fn upload(&self) -> Option<FileUploadId> {
        match self {
            Self::Install(id) => Some(*id),
            Self::Update(i) => Some(i.upload),
            _ => None,
        }
    }

    fn target(&self) -> Option<&str> {
        match self {
            Self::Install(_) => None,
            Self::Update(i) => Some(&i.id),
            Self::Disable(id) | Self::Enable(id) | Self::Reset(id) => Some(id),
            Self::Remove(i) => Some(&i.id),
            Self::Replace(i) => Some(&i.id),
            Self::Command(i) => Some(&i.id),
            Self::Save(i) => Some(&i.id),
        }
    }

    fn checks_entries(&self) -> bool {
        !matches!(
            self,
            Self::Replace(_) | Self::Command(_) | Self::Save(_) | Self::Reset(_)
        )
    }
}

macro_rules! change {
    ($ty:ident, $name:literal, $label:literal, $risk:ident, $input:ident : $kind:ty => $action:expr) => {
        struct $ty;
        impl Operation for $ty {
            type Input = $kind;
            type Output = Switched;
            const NAME: &'static str = $name;
            const SUMMARY: &'static str = $label;
            const DESCRIPTION: &'static str = concat!(
                $label,
                " in the selected network. Review contributions, rights and dependencies. ",
                "A staff member must confirm this exact plan."
            );
            const CAPABILITY: &'static str = "parts.manage";
            const RISK: Risk = Risk::$risk;
            const IDEMPOTENT: bool = false;
        }
        impl Mutation for $ty {
            const HUMAN_CONFIRMATION: bool = true;
            const CHECK_BEFORE_PREPARE: bool = true;

            fn review_rules(
                ctx: &Context,
                $input: &$kind,
                _: &impl ReadTransaction,
            ) -> Result<ReviewRules, ApiError> {
                // A stored plan that can name entries needs the same protection
                // on later reads, approval and retry as the original preview.
                let mut rules = ReviewRules::default();
                if ($action).checks_entries() {
                    rules
                        .related_grants
                        .extend(ctx.principal.review_grant("content.read"));
                }
                Ok(rules)
            }

            fn prepare(&self, ctx: &Context, $input: &$kind) -> Result<Context, ApiError> {
                let store = &ctx.service::<WriteServices>()?.store;
                let prepared = store.read(|tx| Ok(Proposal::stage(ctx, tx, $action, true)?))?;
                Ok(ctx.clone().with_service(prepared))
            }

            fn preview(
                &self,
                ctx: &Context,
                $input: &$kind,
                tx: &impl ReadTransaction,
            ) -> Result<Preview, ApiError> {
                if tx.is_writer() {
                    ctx.service::<Proposal>()?.review(ctx, tx)
                } else {
                    Proposal::stage(ctx, tx, $action, false)?.review(ctx, tx)
                }
            }

            fn apply(
                &self,
                ctx: &Context,
                _: $kind,
                tx: &mut WriteTx,
            ) -> Result<Switched, ApiError> {
                ctx.service::<Proposal>()?.apply(ctx, tx)
            }
        }
    };
}

change!(Install, "part.install", "Install a checked part", Write,
    input: InstallInput => Action::Install(input.upload));
change!(Update, "part.update", "Update a part and keep local recipe choices", Write,
    input: UpdateInput => Action::Update(input));
change!(Disable, "part.disable", "Switch off a part and keep its data", Write,
    input: Target => Action::Disable(&input.id));
change!(Enable, "part.enable", "Switch on an installed part", Write,
    input: Target => Action::Enable(&input.id));
change!(Remove, "part.remove", "Remove a part and retain its data", Destructive,
    input: RemoveInput => Action::Remove(input));
change!(Replace, "part.replace", "Replace or reset one recipe step", Write,
    input: ReplaceInput => Action::Replace(input));
change!(Command, "part.command.set", "Switch the chat command of a list on or off", Write,
    input: CommandInput => Action::Command(input));
change!(Save, "part.recipe.save", "Save your own version of a recipe", Write,
    input: recipe::SaveInput => Action::Save(input));
change!(Reset, "part.recipe.reset", "Bring back the recipes that a part came with", Write,
    input: Target => Action::Reset(&input.id));

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_mutation(Install)?;
    registry.register_mutation(Update)?;
    registry.register_mutation(Disable)?;
    registry.register_mutation(Enable)?;
    registry.register_mutation(Remove)?;
    registry.register_mutation(Replace)?;
    registry.register_mutation(Command)?;
    registry.register_mutation(Save)?;
    registry.register_mutation(Reset)
}

#[derive(Default, Serialize, Clone)]
struct Changes {
    added: Vec<String>,
    changed: Vec<String>,
    removed: Vec<String>,
    /// Asked for, by all parts in this change.
    rights: BTreeSet<String>,
    /// Introduced by these parts. Owners and administrators hold them.
    defines: BTreeSet<String>,
    denied: Vec<String>,
    /// Why the first of them is missing, and what helps.
    #[serde(skip)]
    refusal: Option<String>,
    affected: Vec<String>,
    /// What else to know before agreeing, each in full sentences.
    notices: Vec<String>,
    blocked: Vec<String>,
    coordinated: Vec<String>,
    /// The lists name every changed step already.
    #[serde(skip)]
    saves_recipe: bool,
}

struct DisabledUpdate {
    types: atoll_kraken::parts::PartTypes,
    texts: atoll_kraken::part_texts::PartTexts,
}

struct Proposal {
    network: NetworkId,
    expected: u64,
    next: InstalledSet,
    id: String,
    before: Option<InstalledPart>,
    uploads: folders::Handles,
    pins: folders::Pins,
    members: BTreeSet<String>,
    _hold: Option<BlobHold>,
    content: Option<PartContent>,
    disabled_updates: Vec<DisabledUpdate>,
    /// Records that the uploaded folders declare.
    states: Vec<State>,
    changes: Changes,
    grant: bool,
    removed_types: Vec<String>,
    releases: Option<BlobId>,
    can_read: bool,
}

fn origin(display: &InstalledPart) -> String {
    match &display.git {
        Some((url, commit)) => format!("Verified Git repository {url} at {commit}"),
        None if display.release == BlobId::digest(&[]) => {
            "Uploaded folder awaiting checks".to_owned()
        }
        None => format!("Verified folder with lock digest {}", display.release),
    }
}

/// Say which right this person cannot give to a part, and what helps.
fn refusal(name: &str, right: &str, previous: &InstalledSet, next: &InstalledSet) -> String {
    if !auth::delegable(right) {
        return format!("{name} asks for the right {right}, which no part can have");
    }
    let provider = |set: &InstalledSet| {
        set.parts
            .iter()
            .find(|(_, part)| part.defines.contains(right))
            .map(|(id, _)| id.clone())
    };
    match provider(next) {
        // Even an owner holds the right of a part only once it is installed.
        Some(owner) if provider(previous).is_none() => format!(
            "{name} asks for the right {right}, which {owner} introduces in this same change. Update {owner} on its own first"
        ),
        _ => format!(
            "{name} needs the right {right}, which you do not have in this network. An owner can make this change"
        ),
    }
}

/// A removal keeps the data of a part, and the next part with its ID gets it.
fn inheritance(
    tx: &impl ReadTransaction,
    network: NetworkId,
    id: &str,
) -> Result<Option<String>, ApiError> {
    let left = [
        (records::saved(tx, network, id)?, "record"),
        (clock::pending(tx, network, id)?.into(), "alarm"),
        (
            failures::positions(tx, network, id)?.len() as u64,
            "failed event",
        ),
        (ledger::payments(tx, network, id)?, "payment"),
    ];
    let left: Vec<_> = left
        .iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, name)| format!("{count} {name}{}", if *count == 1 { "" } else { "s" }))
        .collect();
    Ok((!left.is_empty()).then(|| {
        format!(
            "An earlier part with the ID {id} left {} in this network. The new one takes them over.",
            left.join(", ")
        )
    }))
}

/// An API server on its own manages parts, but no recipe runs in it.
fn idle(ctx: &Context, id: &str, part: &InstalledPart) -> Option<String> {
    let code =
        |(kind, _): &(String, _)| matches!(kind.as_str(), "service" | "recipe" | "operation");
    let runs = ctx
        .service::<Arc<dyn Service>>()
        .is_ok_and(|service| service.runs());
    (!runs && part.exports.values().any(code)).then(|| {
        format!("The code of {id} does not run on this server. Start the network with atoll up.")
    })
}

fn dependencies(display: &InstalledPart, next: &InstalledSet) -> Vec<String> {
    display
        .requires
        .iter()
        .map(|(name, pin)| {
            let Some(pin) = pin else {
                return format!("{name} (unresolved)");
            };
            let selected = format!("{name} {} ({})", pin.version, pin.release);
            match next.parts.get(name) {
                Some(part) if part.release == pin.release => selected,
                Some(part) => format!(
                    "{selected} pinned. Installed version {} ({})",
                    part.version, part.release
                ),
                None => format!("{selected} pinned. Provider missing"),
            }
        })
        .collect()
}

fn companion(
    name: &str,
    old: &InstalledPart,
    part: &InstalledPart,
    next: &InstalledSet,
    uploaded: bool,
) -> String {
    let mut line = if uploaded {
        format!("Update {name} from {} to {}", old.version, part.version)
    } else {
        format!(
            "Update the lock of {name} {} using its installed files",
            part.version
        )
    };
    if !part.enabled {
        line.push_str(" (stays off)");
    }
    line.push_str(&format!(". {}.", origin(part)));
    if part.git.is_some() && part.release != BlobId::digest(&[]) {
        line.push_str(&format!(" Lock {}.", part.release));
    }
    if !part.requires.is_empty() {
        line.push_str(&format!(" Needs {}.", dependencies(part, next).join(", ")));
    }
    for (verb, rights) in [("Requests", &part.grants), ("Defines", &part.defines)] {
        if !rights.is_empty() {
            line.push_str(&format!(
                " {verb} {}.",
                rights.iter().cloned().collect::<Vec<_>>().join(", ")
            ));
        }
    }
    line
}

fn owns(part: &InstalledPart, recipe: &str) -> Result<(), ApiError> {
    if !part.enabled {
        return Err(invalid("Switch this part on before changing a recipe"));
    }
    if part
        .exports
        .get(recipe)
        .is_none_or(|(kind, _)| kind != "recipe")
    {
        return Err(invalid("Choose a recipe owned by this part"));
    }
    Ok(())
}

fn replace(part: &mut InstalledPart, input: &ReplaceInput) -> Result<(), ApiError> {
    owns(part, &input.recipe)?;
    if input.step.len() > 96 || input.with.as_ref().is_some_and(|id| id.len() > 96) {
        return Err(invalid("Use step and recipe IDs of at most 96 bytes"));
    }
    let steps = part.choices.entry(input.recipe.clone()).or_default();
    if let Some(inner) = &input.with {
        steps.insert(input.step.clone(), inner.clone());
    } else {
        if steps.remove(&input.step).is_none() {
            return Err(invalid("There is no local choice for this step"));
        }
        if steps.is_empty() {
            part.choices.remove(&input.recipe);
        }
    }
    Ok(())
}

fn command(part: &mut InstalledPart, input: &CommandInput) -> Result<(), ApiError> {
    if !part.enabled {
        return Err(invalid("Switch this part on before changing a command"));
    }
    let list = part.offers.lists.get(&input.list);
    if list.is_none_or(|list| list.command.is_none()) {
        return Err(invalid("Choose a list of this part that has a command"));
    }
    let changed = if input.on {
        part.muted.remove(&input.list)
    } else {
        part.muted.insert(input.list.clone())
    };
    if !changed {
        return Err(invalid("This command is already in that state"));
    }
    Ok(())
}

impl Proposal {
    fn stage(
        ctx: &Context,
        tx: &impl ReadTransaction,
        action: Action<'_>,
        publish: bool,
    ) -> Result<Self, ApiError> {
        let network = network(ctx)?;
        let store = &ctx.service::<WriteServices>()?.store;
        let (expected, previous) = load(tx, network)?;
        let mut next = previous.clone();
        let mut folders = folders::Folders::default();
        let id = folders.stage(ctx, tx, &mut next, &action)?;
        let before = previous.parts.get(&id).cloned();
        if action.target().is_some() && before.is_none() {
            return Err(missing());
        }
        if matches!(action, Action::Install(_)) && before.is_some() {
            return Err(invalid(format!("{id} is already installed. Choose Update")));
        }
        let mut changes = Changes::default();
        let grant = !matches!(action, Action::Remove(_) | Action::Disable(_));
        if folders.files.is_empty() {
            let part = next.parts.get_mut(&id).ok_or_else(missing)?;
            match &action {
                Action::Enable(_) | Action::Disable(_) => {
                    let enable = matches!(action, Action::Enable(_));
                    if part.enabled == enable {
                        return Err(invalid("This part is already in that state"));
                    }
                    part.enabled = enable;
                }
                Action::Remove(i) => {
                    let Data::Keep = i.data;
                    next.parts.remove(&id);
                }
                Action::Replace(i) => replace(part, i)?,
                Action::Command(i) => command(part, i)?,
                Action::Save(i) => {
                    recipe::save(store, tx, network, &previous, part, i, &mut changes)?;
                    recipe::check_size(&next)?;
                }
                Action::Reset(_) => {
                    recipe::reset(store, tx, network, part, &mut changes)?;
                    folders.resets = true;
                }
                _ => return Err(invalid("Choose a part folder")),
            }
        }
        changes.blocked.append(&mut folders.conflicts);
        if next.parts.len() > 256 {
            return Err(invalid("Install at most 256 parts in this network"));
        }
        next.generation = next
            .generation
            .checked_add(1)
            .ok_or(atoll_store::Error::Exhausted)?;

        let mut providers = None;
        if !grant || matches!(action, Action::Update(_)) {
            for (name, part) in &next.parts {
                if !part.requires.contains_key(&id) {
                    continue;
                }
                if !grant && (part.enabled || matches!(action, Action::Remove(_))) {
                    changes.blocked.push(format!("{name} needs {id}"));
                }
                changes.affected.push(format!("{name} depends on {id}"));
                changes.affected.extend(
                    part.exports
                        .iter()
                        .filter(|(_, (kind, _))| kind == "game")
                        .map(|(game, _)| format!("Game {game} comes from {name}")),
                );
            }
        }
        if changes.blocked.is_empty() {
            let gains = grant.then_some(id.as_str());
            match folders.resolve(ctx, tx, network, &previous, &mut next, gains) {
                Ok(checked) => {
                    changes.blocked.extend(folders.compile(ctx, &checked)?);
                    providers = Some(checked);
                    let out = folders.broken.iter();
                    changes.notices.extend(out.map(|(id, why)| why.line(id)));
                }
                Err(error) if error.code == ErrorCode::InvalidInput => {
                    changes.blocked.push(error.message)
                }
                Err(error) => return Err(error),
            }
        }
        let mut states = Vec::new();
        for found in providers.iter().flatten() {
            let id = &found.lock.id;
            if !folders.handles.contains_key(id) {
                continue;
            }
            for (_, item) in &found.manifest.provide {
                if let Kind::State { .. } = item.kind {
                    let definition = found
                        .documents
                        .definitions
                        .get(&item.id)
                        .ok_or_else(damaged)?;
                    states.push(State::new(network, id, item, definition)?);
                }
            }
        }
        // The check has compared the parts that are switched on. A part that
        // is off keeps its rights as well.
        let mut defined = BTreeMap::new();
        for (name, part) in &next.parts {
            for right in &part.defines {
                if let Some(owner) = defined.insert(right, name) {
                    changes.blocked.push(format!(
                        "{owner} and {name} both define the right {right}. Remove one of them first"
                    ));
                }
            }
        }
        let mut members = BTreeSet::from([id.clone()]);
        members.extend(folders.pins.keys().cloned());
        let owners = atoll_kraken::parts::type_owners(tx, network)?;
        let mut removed_types = Vec::new();
        for name in &members {
            let old = previous.parts.get(name);
            let new = next.parts.get(name);
            let display = new.or(old).ok_or_else(missing)?;
            for right in old.iter().flat_map(|part| &part.defines) {
                if new.is_none_or(|part| !part.defines.contains(right)) {
                    changes
                        .affected
                        .push(format!("Roles and tokens lose the right {right}"));
                    for (other, part) in &next.parts {
                        if part.grants.contains(right) && !part.defines.contains(right) {
                            changes
                                .affected
                                .push(format!("{other} loses the right {right}"));
                        }
                    }
                }
            }
            if grant {
                changes.rights.extend(display.grants.iter().cloned());
                changes.defines.extend(display.defines.iter().cloned());
                for right in &display.grants {
                    // Only a complete check tells which rights a part defines.
                    if providers.is_none() && !auth::builtin(right) {
                        continue;
                    }
                    if !active::permitted(ctx, display, right, None) {
                        let reason = refusal(name, right, &previous, &next);
                        changes.refusal.get_or_insert_with(|| reason.clone());
                        changes.denied.push(right.clone());
                        changes.blocked.push(reason);
                    }
                }
            }
            removed_types.extend(changes.compare(old, new).into_iter().filter(|family| {
                old.is_some_and(|part| part.enabled) || owners.get(family) == Some(name)
            }));
            if name != &id {
                changes.coordinated.push(companion(
                    name,
                    old.ok_or_else(missing)?,
                    display,
                    &next,
                    folders.handles.contains_key(name),
                ));
            }
        }
        if grant && action.checks_entries() {
            let part = next.parts.get(&id).ok_or_else(missing)?;
            changes.notices.extend(idle(ctx, &id, part));
        }
        let can_read = action.checks_entries() && ctx.principal.allows("content.read");
        let mut releases = None;
        if !removed_types.is_empty() {
            let cms = Kraken::new(store.clone(), network);
            let (heads, affected) = dependents::released(ctx, tx, &cms, &removed_types, can_read)?;
            releases = Some(heads);
            if !matches!(action, Action::Disable(_)) && !affected.is_empty() {
                changes.blocked.push(format!(
                    "{}. Publish a release without this dependency first",
                    affected[0]
                ));
            }
            changes.affected.extend(affected);
        }
        let hold = if publish && !folders.files.is_empty() && changes.blocked.is_empty() {
            Some(folders.publish(ctx)?)
        } else {
            None
        };
        // Disabled updates must go through the same migration checks even
        // though their exports will not appear in the enabled set.
        let mut disabled_updates = Vec::new();
        if changes.blocked.is_empty() {
            for (name, files) in &folders.files {
                if next.parts[name].enabled {
                    continue;
                }
                let incoming = providers
                    .as_ref()
                    .and_then(|parts| parts.iter().find(|p| p.lock.id == *name))
                    .ok_or_else(damaged)?;
                let read = |_: &str, path: &str| files.get(path).cloned().ok_or_else(damaged);
                let folder = [(&incoming.manifest, &incoming.lock)];
                atoll_pack::parts::PartAssets::planned(folder, read)?;
                disabled_updates.push(DisabledUpdate {
                    types: atoll_kraken::parts::PartTypes::prepare([(
                        &incoming.manifest,
                        &incoming.documents,
                    )])?,
                    texts: atoll_kraken::part_texts::PartTexts::prepare(
                        network, name, folder, read,
                    )?,
                });
            }
        }
        let content = if changes.blocked.is_empty() {
            // A plan reads the checked upload directly. The applying call has
            // already pinned these bytes in the blob store.
            let pending = folders
                .files
                .into_values()
                .filter(|_| !publish)
                .flat_map(|files| files.into_values())
                .map(|bytes| (BlobId::digest(&bytes), bytes))
                .collect();
            let active = active::assemble(store, &next, providers.ok_or_else(damaged)?, pending)?;
            // Lock-only changes keep their drafts intact, and so does a part
            // that still does not run.
            let others = folders.handles.keys().filter(|name| *name != &id);
            let origins = std::iter::once(&id)
                .chain(others)
                .filter(|name| !folders.broken.contains_key(*name))
                .map(String::as_str);
            let blobs = publish.then(|| store.blobs());
            let mut content = PartContent::prepare_many(network, origins, blobs, &active)?;
            content.keep(tx, &folders.broken.into_keys().collect())?;
            Some(content)
        } else {
            None
        };
        Ok(Self {
            network,
            expected,
            next,
            id,
            before,
            uploads: folders.handles,
            pins: folders.pins,
            members,
            _hold: hold,
            content,
            disabled_updates,
            states,
            changes,
            grant,
            removed_types,
            releases,
            can_read,
        })
    }

    fn review(&self, ctx: &Context, tx: &impl ReadTransaction) -> Result<Preview, ApiError> {
        let (version, current) = load(tx, self.network)?;
        if version != self.expected
            || current.generation.checked_add(1) != Some(self.next.generation)
        {
            return Err(changed());
        }
        for &(upload, revision) in self.uploads.values() {
            if uploads::observe(tx, &ctx.principal, upload)? != revision {
                return Err(changed());
            }
        }
        let after = self.next.parts.get(&self.id);
        let display = after.or(self.before.as_ref()).ok_or_else(missing)?;
        let mut changes = self.changes.clone();
        let cms = Kraken::new(ctx.service::<WriteServices>()?.store.clone(), self.network);
        if let Some(heads) = self.releases {
            dependents::check(tx, &cms, heads)?;
        }
        let turning_off = after.is_some_and(|p| !p.enabled && self.uploads.is_empty());
        if !self.removed_types.is_empty() {
            changes.open_drafts(
                tx,
                self.network,
                &self.removed_types,
                self.can_read,
                turning_off,
            )?;
        }
        for family in &self.removed_types {
            changes.dependents(tx, &cms, family, self.can_read, turning_off)?;
        }
        if let Some(content) = &self.content {
            content.types.check_recovery(tx, self.network)?;
            content
                .types
                .check_install(tx, self.network, self.can_read)?;
        }
        for disabled in &self.disabled_updates {
            disabled
                .types
                .check_install(tx, self.network, self.can_read)?;
            disabled.texts.check_install(tx, &cms, false)?;
        }
        for state in &self.states {
            if let Some(version) = state.outdated(tx)? {
                changes.blocked.push(format!(
                    "There are saved records of {} in version {version}, and converting them is not available yet. Keep that version and its key, or give the new record another name",
                    state.id()
                ));
            }
        }
        if self.before.is_none() {
            let left = inheritance(tx, self.network, &self.id)?;
            changes.notices.extend(left);
        }
        let mut text_review = BTreeMap::new();
        if let Some(content) = &self.content {
            let changed_files = content.file_changes(tx)?;
            for (origin, texts) in &content.texts {
                let files_changed = changed_files.contains(origin);
                texts.check_install(tx, &cms, files_changed)?;
                let Some(row) = texts.superseded(tx, files_changed)? else {
                    continue;
                };
                let draft = row.value;
                text_review.insert(origin, (draft.id, row.version));
                if draft.candidate.is_some() || !draft.reviews.is_empty() {
                    if self.can_read {
                        let mut notice = format!(
                            "Replacing content draft {} by {} for {origin} closes its review",
                            draft.id, draft.author
                        );
                        let reviewers = draft
                            .reviews
                            .iter()
                            .map(|r| r.reviewer.to_string())
                            .collect::<BTreeSet<_>>();
                        if !reviewers.is_empty() {
                            notice.push_str(" by ");
                            notice.push_str(&reviewers.into_iter().collect::<Vec<_>>().join(", "));
                        }
                        changes.affected.insert(0, notice);
                    } else {
                        changes.blocked.push(
                            "Ask someone who can read content to confirm replacing the content review".into(),
                        );
                    }
                }
            }
        }
        let mut fields = serde_json::to_value(&changes).map_err(atoll_store::Error::from)?;
        fields["part"] = json!(view::detail(&self.id, display));
        fields["network"] = json!(self.network);
        // Only a resolved folder has a verified lock. A blocked plan can
        // still explain a missing dependency without inventing a digest.
        fields["origin"] = json!(origin(display));
        fields["dependencies"] = json!(dependencies(display, &self.next));
        fields["previous_version"] = json!(self.before.as_ref().map(|p| &p.version));
        fields["generation"] = json!(current.generation);
        if !self.grant {
            fields["data"] = json!("Keep entries and saved progress");
        }
        let recovery = if changes.saves_recipe {
            vec![
                "The part keeps its original recipe. Save that one again to undo your changes."
                    .to_owned(),
            ]
        } else {
            vec![]
        };
        if self.grant
            && changes.rights.contains("players.read")
            && ctx.principal.kind() != crate::PrincipalKind::Staff
        {
            fields["staff_confirmation"] = json!(
                "The person confirming must be allowed to read player results. The requesting credential gains no player access."
            );
        }
        Ok(Preview {
            observed: json!({
                "revision":version,"uploads":self.uploads,"release":display.release,
                "coordinated":changes.coordinated,
                "source":display.git,"publications":self.releases,"text_review":text_review
            }),
            impact: Impact {
                changes: fields,
                resources: self.members.iter().cloned().collect(),
                warnings: changes.blocked,
                recovery,
                ..Default::default()
            },
        })
    }

    fn apply(&self, ctx: &Context, tx: &mut WriteTx) -> Result<Switched, ApiError> {
        if let Some(reason) = &self.changes.refusal {
            return Err(ApiError::new(ErrorCode::Forbidden, reason.clone()));
        }
        let preview = self.review(ctx, tx)?;
        if let Some(reason) = preview.impact.warnings.first() {
            return Err(invalid(reason.clone()));
        }
        let mut next = self.next.clone();
        if self.grant {
            let reviewer = &ctx.service::<VerifiedReview>()?.reviewer;
            for name in &self.members {
                let part = next.parts.get_mut(name).ok_or_else(missing)?;
                if self.uploads.contains_key(name) {
                    part.issuer.clone_from(reviewer);
                }
                active::approve(ctx, tx, self.network, part, reviewer)?;
            }
        }
        let part = next.parts.get(&self.id);
        for (name, pins) in &self.pins {
            let release = next.parts.get(name).ok_or_else(missing)?.release;
            let key = (self.network, release);
            match tx.get(FILES, &key)? {
                Some(row) if row.value != *pins => return Err(damaged()),
                Some(_) => (),
                None => {
                    tx.put(FILES, &key, pins, Some(0))?;
                }
            }
        }
        for &(upload, _) in self.uploads.values() {
            uploads::consume(tx, &ctx.principal, upload)?;
        }
        let reviewer = ctx
            .service::<VerifiedReview>()?
            .reviewer
            .parse()
            .map_err(|_| changed())?;
        let mut who = Attribution::account(reviewer);
        who.correlation = Some(ctx.request_id);
        who.reason = Reason::Plan(ctx.committing.as_ref().ok_or_else(changed)?.0);
        who.approvals.insert(reviewer);
        let cms = Kraken::new(ctx.service::<WriteServices>()?.store.clone(), self.network);
        let content = self.content.as_ref().ok_or_else(changed)?;
        // The confirming staff member manages the draft. The requester
        // supplied the content and cannot give it an independent approval.
        let requester = ctx.principal.id.parse().map_err(|_| changed())?;
        let mut drafts = content.install_many(tx, &cms, who, Some(requester))?;
        if self.can_read {
            for (origin, texts) in &content.texts {
                if !drafts.contains_key(origin)
                    && let Some(draft) = texts.open_import(tx)?
                {
                    drafts.insert(origin.clone(), draft);
                }
            }
        }
        let draft_id = drafts
            .get(&self.id)
            .or_else(|| drafts.values().next())
            .map(|draft| draft.id.to_string());
        let provides_types = self.members.iter().any(|id| {
            next.parts
                .get(id)
                .is_some_and(|p| p.enabled && p.exports.values().any(|(kind, _)| kind == "type"))
        });
        let publication = match &draft_id {
            _ if !drafts.is_empty() && self.uploads.len() > 1 => {
                let imports = drafts
                    .iter()
                    .map(|(name, draft)| format!("{name} ({})", draft.id))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!(
                    "Review and publish the Content imports for {imports} in development to release the pending changes."
                )
            }
            Some(id) => format!(
                "Review and publish the Content import draft {id} in development to release the pending changes."
            ),
            None if provides_types => {
                "Publish entries that use these types through Content when they are ready."
                    .to_owned()
            }
            None => "This change created no content draft and leaves published releases unchanged."
                .to_owned(),
        };
        // What an earlier version lost is no problem of this one.
        for name in self.uploads.keys() {
            failures::updated(tx, self.network, name)?;
        }
        let ended = parts::save(tx, self.network, &next, self.expected)?;
        if !ended.is_empty() {
            ctx.service::<Arc<dyn PartAuthority>>()?
                .withdraw(tx, self.network, &ended)?;
        }
        Ok(Switched {
            id: self.id.clone(),
            generation: next.generation,
            installed: part.is_some(),
            enabled: part.is_some_and(|p| p.enabled),
            draft_id,
            publication,
        })
    }
}

impl Changes {
    fn compare(
        &mut self,
        before: Option<&InstalledPart>,
        after: Option<&InstalledPart>,
    ) -> Vec<String> {
        let mut removed_types = Vec::new();
        if let Some(old) = before {
            for (id, (kind, pin)) in &old.exports {
                let current = after.and_then(|p| p.exports.get(id));
                let lost = after.is_none_or(|p| !p.enabled && old.enabled)
                    || current.is_none_or(|(new, _)| new != kind);
                if lost {
                    self.removed.push(format!("{kind} {id}"));
                } else if current.is_some_and(|(_, new)| new != pin) {
                    self.changed.push(format!("{kind} {id}"));
                }
                // A version upgrade keeps the family. Kraken checks every
                // inherited pin against its migration before publication.
                if kind == "type" && lost {
                    removed_types.push(id.clone());
                }
                if kind == "game" && lost {
                    self.affected.push(format!("game {id}"));
                }
            }
            if let Some(part) = after {
                self.removed.extend(
                    old.grants
                        .difference(&part.grants)
                        .map(|name| format!("right {name}")),
                );
                self.added.extend(
                    part.grants
                        .difference(&old.grants)
                        .map(|name| format!("right {name}")),
                );
                if old.version != part.version {
                    for recipe in old.recipes.keys() {
                        self.changed.push(if part.recipes.contains_key(recipe) {
                            format!("{recipe} keeps your changes")
                        } else {
                            format!("{recipe} now contains your changes itself")
                        });
                    }
                }
                if old.choices != part.choices && !self.saves_recipe {
                    for (recipe, steps) in &old.choices {
                        for step in steps.keys() {
                            if !part
                                .choices
                                .get(recipe)
                                .is_some_and(|map| map.contains_key(step))
                            {
                                self.changed.push(format!("Reset {recipe} step {step}"));
                            }
                        }
                    }
                    for choice in active::choices(part) {
                        if old
                            .choices
                            .get(&choice.recipe)
                            .and_then(|s| s.get(&choice.step))
                            != Some(&choice.with)
                        {
                            self.changed.push(format!(
                                "{} step {} uses {}",
                                choice.recipe, choice.step, choice.with
                            ));
                        }
                    }
                }
            }
        }
        for (id, list) in after.into_iter().flat_map(|part| &part.offers.lists) {
            let Some(command) = &list.command else {
                continue;
            };
            let muted = |part: &InstalledPart| part.muted.contains(id);
            let off = after.is_some_and(muted);
            if before.is_some_and(|part| muted(part) != off) {
                let state = if off { "off" } else { "on" };
                self.changed
                    .push(format!("the command /{command} to {state}"));
            }
        }
        if let Some(new) = after {
            for (id, (kind, _)) in &new.exports {
                if before.is_none_or(|p| {
                    (!p.enabled && new.enabled)
                        || p.exports.get(id).is_none_or(|(old, _)| old != kind)
                }) {
                    self.added.push(format!("{kind} {id}"));
                    if let Some(command) = new.offers.lists.get(id).and_then(|l| l.command.as_ref())
                    {
                        self.added.push(format!("command /{command}"));
                    }
                }
            }
        }
        removed_types
    }

    fn open_drafts(
        &mut self,
        tx: &impl ReadTransaction,
        network: NetworkId,
        removed: &[String],
        visible: bool,
        turning_off: bool,
    ) -> Result<(), ApiError> {
        let families = removed.iter().collect::<BTreeSet<_>>();
        let mut uses = BTreeSet::new();
        atoll_kraken::parts::visit_open_entries(tx, network, |draft, row| {
            if uses.len() >= 32 {
                return;
            }
            for family in
                std::iter::once(&row.schema).chain(row.dependencies.iter().map(|edge| &edge.schema))
            {
                if families.contains(family) {
                    let name = if visible {
                        format!("{} in draft {}", row.key, draft.id)
                    } else {
                        "An open draft outside your view".into()
                    };
                    uses.insert(format!("{name} needs {family}"));
                    if uses.len() >= 32 {
                        break;
                    }
                }
            }
        })?;
        for entry in uses {
            if !turning_off {
                self.blocked.push(format!(
                    "{entry}. Finish the draft or remove the dependency first"
                ));
            }
            self.affected.push(entry);
        }
        Ok(())
    }

    // Query the same scoped Kraken index inside the final writer. A new
    // entry created after planning cannot slip past the removal check.
    fn dependents(
        &mut self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        family: &str,
        visible: bool,
        turning_off: bool,
    ) -> Result<(), ApiError> {
        let mut cursor = None;
        loop {
            let query: Search =
                serde_json::from_value(json!({"schema":family,"cursor":cursor,"limit":32}))
                    .map_err(atoll_store::Error::from)?;
            let page = query.query(tx, cms, None)?;
            for item in page.items {
                let entry = serde_json::to_value(item).map_err(atoll_store::Error::from)?;
                if entry["tombstone"] == true {
                    continue;
                }
                let name = if visible {
                    entry["key"]
                        .as_str()
                        .or_else(|| entry["id"].as_str())
                        .unwrap_or("an entry")
                } else {
                    "An entry outside your view"
                };
                self.affected.push(format!("{name} uses {family}"));
                if !turning_off {
                    self.blocked.push(format!(
                        "{name} still needs {family}. Move it or retire it first"
                    ));
                }
                if !visible || self.affected.len() >= 32 {
                    self.affected
                        .push(format!("Check all entries of {family} before continuing"));
                    return Ok(());
                }
            }
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use atoll_store::Store;

    use super::*;
    use crate::Principal;

    #[test]
    fn only_a_review_that_can_name_entries_carries_their_read_grant() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let target = Target {
            id: "demo.part".into(),
        };
        store
            .read(|tx| {
                let staff = Context::new(Principal::new(
                    "installer",
                    ["parts.manage", "content.read"],
                ));
                let limited = Context::new(Principal::new("installer", ["parts.manage"]));
                assert_eq!(
                    Disable::review_rules(&staff, &target, tx)?.related_grants,
                    ["content.read"]
                );
                assert!(
                    Disable::review_rules(&limited, &target, tx)?
                        .related_grants
                        .is_empty()
                );
                // Re-enabling can replace a retirement under review.
                assert_eq!(
                    Enable::review_rules(&staff, &target, tx)?.related_grants,
                    ["content.read"]
                );
                Ok(())
            })
            .unwrap();
    }
}
