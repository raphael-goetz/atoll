//! Preview and apply share one decision. Only the generation, upload handle,
//! content references and live grants need checking in the exclusive writer.
use std::collections::{BTreeMap, BTreeSet};

use atoll_kraken::{
    Kraken,
    history::{Attribution, Reason},
    operations::{Query, Search},
};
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
    mutation::VerifiedReview,
    uploads::{self, FileUploadId},
};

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
            Self::Disable(id) | Self::Enable(id) => Some(id),
            Self::Remove(i) => Some(&i.id),
            Self::Replace(i) => Some(&i.id),
        }
    }

    fn checks_entries(&self) -> bool {
        !matches!(self, Self::Replace(_))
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

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_mutation(Install)?;
    registry.register_mutation(Update)?;
    registry.register_mutation(Disable)?;
    registry.register_mutation(Enable)?;
    registry.register_mutation(Remove)?;
    registry.register_mutation(Replace)
}

#[derive(Default, Serialize, Clone)]
struct Changes {
    added: Vec<String>,
    changed: Vec<String>,
    removed: Vec<String>,
    rights: BTreeSet<String>,
    denied: Vec<String>,
    affected: Vec<String>,
    blocked: Vec<String>,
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
    upload: Option<(FileUploadId, u64)>,
    pins: BTreeMap<String, BlobId>,
    _hold: Option<BlobHold>,
    content: Option<PartContent>,
    disabled_update: Option<DisabledUpdate>,
    changes: Changes,
    grant: bool,
    removed_types: Vec<String>,
    releases: Option<BlobId>,
    can_read: bool,
}

fn replace(part: &mut InstalledPart, input: &ReplaceInput) -> Result<(), ApiError> {
    if !part.enabled {
        return Err(invalid("Switch this part on before changing a recipe"));
    }
    if part
        .exports
        .get(&input.recipe)
        .is_none_or(|(kind, _)| kind != "recipe")
    {
        return Err(invalid("Choose a recipe owned by this part"));
    }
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

impl Proposal {
    fn stage(
        ctx: &Context,
        tx: &impl ReadTransaction,
        action: Action<'_>,
        publish: bool,
    ) -> Result<Self, ApiError> {
        let network = network(ctx)?;
        let store = &ctx.service::<WriteServices>()?.store;
        let (expected, mut next) = load(tx, network)?;
        let mut upload = None;
        let mut incoming = None;
        let mut pins = BTreeMap::new();
        let mut source = None;
        let id = if let Some(handle) = action.upload() {
            let (version, bytes, git) = uploads::parts::folder(ctx, tx, handle)?;
            let files = atoll_part::decode_folder(&bytes).map_err(|e| invalid(e.to_string()))?;
            let manifest = header(files.get("part.toml").ok_or_else(damaged)?)?;
            if action.target().is_some_and(|id| manifest.id != id) {
                return Err(invalid(format!(
                    "This folder belongs to {}. Choose the installed part's folder",
                    manifest.id
                )));
            }
            upload = Some((handle, version));
            source = git.map(|g| (g.url, g.commit));
            let id = manifest.id.clone();
            incoming = Some((manifest, files));
            id
        } else {
            action.target().ok_or_else(missing)?.to_owned()
        };
        let before = next.parts.get(&id).cloned();
        if action.target().is_some() && before.is_none() {
            return Err(missing());
        }
        if matches!(action, Action::Install(_)) && before.is_some() {
            return Err(invalid(format!("{id} is already installed. Choose Update")));
        }
        let mut changes = Changes::default();
        let grant = !matches!(action, Action::Remove(_) | Action::Disable(_));
        if let Some((manifest, files)) = &incoming {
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
            pins = files
                .iter()
                .filter(|(name, _)| name.as_str() != "part.lock")
                .map(|(name, bytes)| (name.clone(), BlobId::digest(bytes)))
                .collect();
            let part = InstalledPart {
                version: manifest.version.to_string(),
                enabled: before.as_ref().is_none_or(|p| p.enabled),
                release: BlobId::digest(&[]),
                git: source,
                issuer: String::new(),
                grants: manifest.rights.clone(),
                exports,
                requires: manifest
                    .require
                    .iter()
                    .map(|(_, dep)| dep.id.clone())
                    .collect(),
                choices: before
                    .as_ref()
                    .map(|p| p.choices.clone())
                    .unwrap_or_default(),
            };
            next.parts.insert(id.clone(), part);
        } else {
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
                _ => return Err(invalid("Choose a part folder")),
            }
        }
        if next.parts.len() > 256 {
            return Err(invalid("Install at most 256 parts in this network"));
        }
        next.generation = next
            .generation
            .checked_add(1)
            .ok_or(atoll_store::Error::Exhausted)?;

        let mut hold = None;
        let mut providers = None;
        let files = incoming.map(|(_, files)| files);
        let stage = files.clone();
        if !grant || matches!(action, Action::Update(_)) {
            for (name, part) in &next.parts {
                if !part.requires.contains(&id) {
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
            let result = active::check(
                store,
                tx,
                network,
                &next,
                files.map(|f| (id.as_str(), f)),
                Some(ctx.deadline),
            );
            match result {
                Ok(checked) => {
                    if upload.is_some() {
                        let found = checked
                            .iter()
                            .find(|p| p.lock.id == id)
                            .ok_or_else(damaged)?;
                        let part = next.parts.get_mut(&id).ok_or_else(missing)?;
                        part.release = digest(&found.lock)?;
                        part.requires = found
                            .lock
                            .dependencies
                            .values()
                            .map(|pin| pin.provider.clone())
                            .collect();
                        if before
                            .as_ref()
                            .is_some_and(|p| p.version == part.version && p.release != part.release)
                        {
                            changes
                                .blocked
                                .push("Give the changed folder a new version".into());
                        }
                    }
                    providers = Some(checked);
                }
                Err(error) if error.code == ErrorCode::InvalidInput => {
                    changes.blocked.push(error.message)
                }
                Err(error) => return Err(error),
            }
        }
        let after = next.parts.get(&id);
        let display = after.or(before.as_ref()).ok_or_else(missing)?;
        if grant {
            changes.rights.clone_from(&display.grants);
            for right in &display.grants {
                if !active::permitted(ctx, display, right, None) {
                    changes.denied.push(right.clone());
                    changes.blocked.push(format!("You cannot grant {right}"));
                }
            }
        }
        let removed_types = changes.compare(before.as_ref(), after);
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
        if publish && let Some(files) = stage.as_ref().filter(|_| changes.blocked.is_empty()) {
            let blobs = store.blobs();
            hold = Some(
                blobs
                    .hold(pins.values().copied())
                    .map_err(atoll_store::Error::from)?,
            );
            for (name, pin) in &pins {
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
        // Updating a disabled folder must not bypass migration checks just
        // because the resolver omits it from the enabled set.
        let disabled_update = if upload.is_some() && !display.enabled && changes.blocked.is_empty()
        {
            let incoming = providers
                .as_ref()
                .and_then(|parts| parts.iter().find(|p| p.lock.id == id))
                .ok_or_else(damaged)?;
            let files = stage.as_ref().ok_or_else(damaged)?;
            let read = |_: &str, path: &str| files.get(path).cloned().ok_or_else(damaged);
            let folder = [(&incoming.manifest, &incoming.lock)];
            atoll_pack::parts::PartAssets::planned(folder, read)?;
            Some(DisabledUpdate {
                types: atoll_kraken::parts::PartTypes::prepare([(
                    &incoming.manifest,
                    &incoming.documents,
                )])?,
                texts: atoll_kraken::part_texts::PartTexts::prepare(network, &id, folder, read)?,
            })
        } else {
            None
        };
        let content = if changes.blocked.is_empty() {
            // A plan reads the checked upload directly. The applying call has
            // already pinned these bytes in the blob store.
            let pending = stage
                .filter(|_| !publish)
                .into_iter()
                .flat_map(|files| files.into_values())
                .map(|bytes| (BlobId::digest(&bytes), bytes))
                .collect();
            let active = active::assemble(store, &next, providers.ok_or_else(damaged)?, pending)?;
            Some(PartContent::prepare(
                network,
                &id,
                publish.then(|| store.blobs()),
                &active,
            )?)
        } else {
            None
        };
        Ok(Self {
            network,
            expected,
            next,
            id,
            before,
            upload,
            pins,
            _hold: hold,
            content,
            disabled_update,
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
        if let Some((upload, version)) = self.upload
            && uploads::observe(tx, &ctx.principal, upload)? != version
        {
            return Err(changed());
        }
        let after = self.next.parts.get(&self.id);
        let display = after.or(self.before.as_ref()).ok_or_else(missing)?;
        let mut changes = self.changes.clone();
        let cms = Kraken::new(ctx.service::<WriteServices>()?.store.clone(), self.network);
        if let Some(heads) = self.releases {
            dependents::check(tx, &cms, heads)?;
        }
        let turning_off = after.is_some_and(|p| !p.enabled && self.upload.is_none());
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
            content
                .types
                .check_install(tx, self.network, self.can_read)?;
            content
                .texts
                .check_install(tx, &cms, content.files_changed(tx)?)?;
        }
        if let Some(disabled) = &self.disabled_update {
            disabled
                .types
                .check_install(tx, self.network, self.can_read)?;
            disabled.texts.check_install(tx, &cms, false)?;
        }
        let mut text_review = None;
        if let Some(content) = &self.content
            && let Some(row) = content.texts.superseded(tx, content.files_changed(tx)?)?
        {
            let draft = row.value;
            text_review = Some((draft.id, row.version));
            if draft.candidate.is_some() || !draft.reviews.is_empty() {
                if self.can_read {
                    let mut notice = format!(
                        "Replacing content draft {} by {} closes its review",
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
                        "Ask someone who can read content to confirm replacing the content review"
                            .into(),
                    );
                }
            }
        }
        let mut fields = serde_json::to_value(&changes).map_err(atoll_store::Error::from)?;
        fields["part"] = json!(view::detail(&self.id, display));
        fields["network"] = json!(self.network);
        // Only a resolved folder has a verified lock. A blocked plan can
        // still explain a missing dependency without inventing a digest.
        fields["origin"] = json!(match &display.git {
            Some((url, commit)) => format!("Verified Git repository {url} at {commit}"),
            None if display.release == BlobId::digest(&[]) =>
                "Uploaded folder awaiting checks".to_owned(),
            None => format!("Verified folder with lock digest {}", display.release),
        });
        fields["dependencies"] = json!(
            display
                .requires
                .iter()
                .map(|name| {
                    match self.next.parts.get(name) {
                        Some(part) if display.enabled && part.enabled => {
                            format!("{name} {} ({})", part.version, part.release)
                        }
                        Some(part) => format!(
                            "{name} (installed version {}, {})",
                            part.version, part.release
                        ),
                        None => format!("{name} (missing)"),
                    }
                })
                .collect::<Vec<_>>()
        );
        fields["previous_version"] = json!(self.before.as_ref().map(|p| &p.version));
        fields["generation"] = json!(current.generation);
        if !self.grant {
            fields["data"] = json!("Keep entries and saved progress");
        }
        if self.grant
            && display.grants.contains("players.read")
            && ctx.principal.kind() != crate::PrincipalKind::Staff
        {
            fields["staff_confirmation"] = json!(
                "The person confirming must be allowed to read player results. The requesting credential gains no player access."
            );
        }
        Ok(Preview {
            observed: json!({
                "revision":version,"upload":self.upload,"release":display.release,
                "source":display.git,"publications":self.releases,"text_review":text_review
            }),
            impact: Impact {
                changes: fields,
                resources: vec![self.id.clone()],
                warnings: changes.blocked,
                ..Default::default()
            },
        })
    }

    fn apply(&self, ctx: &Context, tx: &mut WriteTx) -> Result<Switched, ApiError> {
        if let Some(right) = self.changes.denied.first() {
            return Err(active::denied(right));
        }
        let preview = self.review(ctx, tx)?;
        if let Some(reason) = preview.impact.warnings.first() {
            return Err(invalid(reason.clone()));
        }
        let mut next = self.next.clone();
        if self.grant {
            let part = next.parts.get_mut(&self.id).ok_or_else(missing)?;
            let reviewer = &ctx.service::<VerifiedReview>()?.reviewer;
            if self.upload.is_some() {
                part.issuer.clone_from(reviewer);
            }
            active::approve(ctx, tx, self.network, part, reviewer)?;
        }
        let part = next.parts.get(&self.id);
        if let Some((upload, _)) = self.upload {
            let release = part.ok_or_else(missing)?.release;
            let key = (self.network, release);
            match tx.get(FILES, &key)? {
                Some(row) if row.value != self.pins => return Err(damaged()),
                Some(_) => (),
                None => {
                    tx.put(FILES, &key, &self.pins, Some(0))?;
                }
            }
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
        let draft = match content.install(tx, &cms, who)? {
            Some(draft) => Some(draft),
            None if self.can_read => content.texts.open_import(tx)?,
            None => None,
        };
        let draft_id = draft.map(|draft| draft.id.to_string());
        let provides_types =
            part.is_some_and(|p| p.enabled && p.exports.values().any(|(kind, _)| kind == "type"));
        let publication = match &draft_id {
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
        parts::save(tx, self.network, &next, self.expected)?;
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
                if old.choices != part.choices {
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
        if let Some(new) = after {
            for (id, (kind, _)) in &new.exports {
                if before.is_none_or(|p| {
                    (!p.enabled && new.enabled)
                        || p.exports.get(id).is_none_or(|(old, _)| old != kind)
                }) {
                    self.added.push(format!("{kind} {id}"));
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
