//! Per-connection pack offers for both Java configuration and play.
//!
//! Keep one [`PackSession`] for the lifetime of the authenticated connection.
//! Register the entire ordered delivery before sending any packets. Run the
//! returned [`Action`]s in order, serializing transitions on that connection.
//! Feed application results through [`PackSession::respond`] and call
//! [`PackSession::expire`] even when the client sends nothing. All times are
//! monotonic durations measured from the same caller-chosen origin.
//!
//! Only [`Action::Activate`] advances the release. Render optional content
//! using its vanilla fallback until the corresponding [`PackState::usable`]
//! flag is set. A transport failure while executing actions must leave the
//! viewer on hold or close the connection.

use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

use atoll_types::ReleaseId;
use uuid::Uuid;

use crate::host::{DeliveryPack, push_id};

/// The protocol phase in which the stack was offered.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase {
    /// Before entry into play.
    Configuration,
    /// While playing, including a live replacement.
    Play,
}

/// Normalized client reports and the locally generated deadline outcome.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Response {
    /// The player agreed to download the pack.
    Accepted,
    /// Download complete, application still outstanding.
    Downloaded,
    /// The client successfully applied the pack, possibly from cache.
    Loaded,
    /// The player refused the offer.
    Declined,
    /// The client rejected the address.
    InvalidUrl,
    /// Transfer failed.
    FailedDownload,
    /// The client could not apply the downloaded pack.
    FailedReload,
    /// The client discarded the offer.
    Discarded,
    /// An unrecognized protocol response, retained for diagnostics.
    Unknown(i32),
    /// The local deadline elapsed.
    Timeout,
}

/// Common registration data for every pack in a single offer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Offer {
    /// Connection identity, unique across reconnects.
    pub session: Uuid,
    /// Immutable target release.
    pub release: ReleaseId,
    /// Phase at push time. Replies can arrive after a phase change.
    pub phase: Phase,
    /// Exclusive deadline shared by the outstanding UUIDs.
    pub deadline: Duration,
}

/// Current state of a single layer, in delivery order.
#[derive(Debug)]
pub struct PackState {
    /// Actual client UUID, required flag, dependencies, URL and hashes.
    pub pack: DeliveryPack,
    /// Last effective response, preserving progress across reordered replies.
    pub response: Option<Response>,
    /// The layer has been withdrawn, including cancellation by another failure.
    pub removed: bool,
    /// This layer and all its dependencies are applied and the release is ready.
    pub usable: bool,
}

impl PackState {
    /// Still awaiting a terminal response from the client.
    pub fn pending(&self) -> bool {
        !self.removed
            && matches!(
                self.response,
                None | Some(Response::Accepted | Response::Downloaded)
            )
    }

    fn failed(&self) -> bool {
        !self.pending() && self.response != Some(Response::Loaded)
    }
}

/// Visibility and admission state for the target release.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Gate {
    /// No offer has been made.
    Idle,
    /// At least one required application is still pending.
    Waiting,
    /// All required applications have succeeded.
    Ready,
    /// A required offer failed. Stay suspended until a fresh offer or disconnect.
    Held {
        /// First failed required layer in delivery order.
        uuid: Uuid,
    },
}

/// Ordered effects for the connection owner. Packet encoding and prompts
/// belong to the adapter. Look up push metadata in [`PackSession::packs`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    /// Suspend dependent content and admission before changing the stack.
    Hold,
    /// Remove this UUID to avoid leaving deleted or unconfirmed assets visible.
    Pop(Uuid),
    /// Push the registered UUID with its URL, SHA-1, required flag and prompt.
    Push(Uuid),
    /// Switch the viewer's registry and refresh all usable representations once.
    Activate(ReleaseId),
    /// Refresh an optional layer that became usable after activation.
    Refresh(Uuid),
    /// Keep the optional layer's vanilla representation.
    Fallback(Uuid),
}

/// Invalid registrations leave the existing gate and stack untouched.
#[derive(Debug, Eq, PartialEq, thiserror::Error)]
pub enum OfferError {
    /// No time remains to process replies.
    #[error("pack offer deadline must be in the future")]
    Expired,
    /// A UUID is ambiguous on this connection.
    #[error("pack push UUID must be non-nil and fresh on the connection")]
    InvalidUuid,
    /// The stack does not follow the manifest's dependency order.
    #[error("invalid pack order, duplicate name or unsatisfied dependency")]
    InvalidStack,
    /// An immutable release cannot change its layers in place.
    #[error("pack stack conflicts with the registered release")]
    ConflictingRelease,
}

/// An IO-free application gate for a single authenticated connection.
pub struct PackSession {
    session: Uuid,
    offer: Option<Offer>,
    gate: Gate,
    packs: Vec<PackState>,
    // Java responses carry only the UUID. Even a delayed reply from a
    // superseded or interrupted offer must never match a retry or rollback.
    pushed: HashSet<Uuid>,
    // Bottom layers that the current offer did not push.
    kept: usize,
    // Applied layers of the previous offer, still on the client below an
    // optional replacement that nobody has accepted yet.
    previous: Vec<Uuid>,
}

impl PackSession {
    /// Create an idle gate. Use a fresh session identity for each connection.
    pub fn new(session: Uuid) -> Self {
        Self {
            session,
            offer: None,
            gate: Gate::Idle,
            packs: Vec::new(),
            pushed: HashSet::new(),
            kept: 0,
            previous: Vec::new(),
        }
    }

    /// Give every layer whose ID this connection has seen the next stable ID of
    /// the same content. A late reply to the earlier push then matches nothing,
    /// while other connections keep offering the ID that clients have cached.
    pub fn renew(&self, packs: &mut [DeliveryPack]) {
        for pack in packs {
            let mut repeat = 0;
            while self.pushed.contains(&pack.uuid) {
                repeat += 1;
                pack.uuid = push_id(&pack.name, pack.digest, repeat);
            }
        }
    }

    /// Target metadata, including the deadline for all pending packs.
    pub fn offer(&self) -> Option<Offer> {
        self.offer
    }

    /// Current admission decision.
    pub fn gate(&self) -> Gate {
        self.gate
    }

    /// The only release whose pack-dependent content may currently be shown.
    pub fn active(&self) -> Option<ReleaseId> {
        self.offer
            .filter(|_| self.gate == Gate::Ready)
            .map(|offer| offer.release)
    }

    /// Whether the client has applied the entire stack. A ready release can
    /// still have optional layers loading or using their vanilla fallback.
    pub fn fully_applied(&self) -> bool {
        self.gate == Gate::Ready && self.packs.iter().all(|layer| layer.usable)
    }

    /// The base holds custom blockstates and item models. An optional base
    /// can still be pending or declined after the release itself becomes active.
    pub fn base_usable(&self, release: ReleaseId) -> bool {
        self.active() == Some(release) && self.packs.first().is_some_and(|base| base.usable)
    }

    /// Only present items after [Self::active] selects their registry.
    pub fn item_models_usable(&self, release: ReleaseId) -> bool {
        self.base_usable(release)
    }

    /// Complete offer in stacking order, including failed and cancelled layers.
    pub fn packs(&self) -> &[PackState] {
        &self.packs
    }

    /// Register the entire target atomically before handing back any pushes.
    ///
    /// Repeating a current offer is idempotent and never extends its deadline.
    /// Retry a held offer after [Self::renew]. A replacement keeps only the
    /// confirmed, byte-identical bottom prefix in place with its actual UUIDs.
    /// Pop the rest top-down before pushing new layers in manifest order.
    ///
    /// During play the player can refuse a replacement that has no required
    /// layer. The applied layers it replaces therefore stay on the client
    /// until the first new one is applied, and for good if none is.
    pub fn register(
        &mut self,
        release: ReleaseId,
        packs: &[DeliveryPack],
        phase: Phase,
        now: Duration,
        deadline: Duration,
    ) -> Result<Vec<Action>, OfferError> {
        if deadline <= now {
            return Err(OfferError::Expired);
        }
        validate(packs)?;
        let common = self
            .packs
            .iter()
            .zip(packs)
            .take_while(|(old, new)| same_layer(&old.pack, new))
            .count();
        if self.offer.is_some_and(|offer| offer.release == release) {
            if common != self.packs.len() || common != packs.len() {
                return Err(OfferError::ConflictingRelease);
            }
            if !matches!(self.gate, Gate::Held { .. }) {
                return Ok(self.expire(now));
            }
        }
        let kept = self.packs[..common]
            .iter()
            .take_while(|old| old.usable)
            .count();
        if packs[kept..]
            .iter()
            .any(|pack| self.pushed.contains(&pack.uuid))
        {
            return Err(OfferError::InvalidUuid);
        }

        let mut actions = Vec::new();
        if self.gate == Gate::Ready && (kept != self.packs.len() || kept != packs.len()) {
            actions.push(Action::Hold);
        }
        let refusable = phase == Phase::Play
            && packs.len() > kept
            && packs[kept..].iter().all(|pack| !pack.required);
        let mut applied = Vec::new();
        for old in self.packs.drain(kept..).rev().filter(|old| !old.removed) {
            if refusable && old.usable {
                applied.push(old.pack.uuid);
            } else {
                actions.push(Action::Pop(old.pack.uuid));
            }
        }
        if refusable {
            self.previous.extend(applied.into_iter().rev());
        } else {
            actions.extend(self.previous.drain(..).rev().map(Action::Pop));
        }
        self.kept = kept;
        self.offer = Some(Offer {
            session: self.session,
            release,
            phase,
            deadline,
        });
        self.gate = Gate::Waiting;
        for state in &mut self.packs {
            state.usable = false;
        }
        for pack in &packs[kept..] {
            self.pushed.insert(pack.uuid);
            self.packs.push(PackState {
                pack: pack.clone(),
                response: None,
                removed: false,
                usable: false,
            });
            actions.push(Action::Push(pack.uuid));
        }
        self.reconcile(release, &mut actions);
        Ok(actions)
    }

    /// Process one response. Stale, duplicate and regressive reports have no
    /// effect. A success at or beyond the deadline cannot beat a delayed timer.
    #[must_use = "execute the resulting connection actions in order"]
    pub fn respond(
        &mut self,
        session: Uuid,
        release: ReleaseId,
        uuid: Uuid,
        response: Response,
        now: Duration,
    ) -> Vec<Action> {
        let Some(offer) = self.offer else {
            return Vec::new();
        };
        if session != offer.session || release != offer.release {
            return Vec::new();
        }
        let Some(state) = self
            .packs
            .iter_mut()
            .find(|state| state.pack.uuid == uuid && state.pending())
        else {
            return Vec::new();
        };
        if now >= offer.deadline {
            return self.expire(now);
        }
        if response == Response::Timeout
            || response == Response::Accepted && state.response.is_some()
        {
            return Vec::new();
        }
        state.response = Some(response);
        let mut actions = Vec::new();
        if !state.pending() {
            self.reconcile(release, &mut actions);
        }
        actions
    }

    /// Expire all pending offers at their deadline, including optional packs
    /// still loading after activation. Safe to call repeatedly.
    #[must_use = "execute the resulting connection actions in order"]
    pub fn expire(&mut self, now: Duration) -> Vec<Action> {
        let Some(offer) = self.offer else {
            return Vec::new();
        };
        let mut actions = Vec::new();
        if now >= offer.deadline {
            for state in self.packs.iter_mut().filter(|state| state.pending()) {
                state.response = Some(Response::Timeout);
            }
            self.reconcile(offer.release, &mut actions);
        }
        actions
    }

    fn reconcile(&mut self, release: ReleaseId, actions: &mut Vec<Action>) {
        if matches!(self.gate, Gate::Held { .. }) {
            return;
        }
        if let Some(failed) = self
            .packs
            .iter()
            .find(|state| state.pack.required && state.failed())
        {
            self.gate = Gate::Held {
                uuid: failed.pack.uuid,
            };
            actions.push(Action::Hold);
            for state in self.packs.iter_mut().rev().filter(|state| !state.removed) {
                state.removed = true;
                state.usable = false;
                actions.push(Action::Pop(state.pack.uuid));
            }
            return;
        }

        let ready = self.packs.iter().all(|state| {
            !state.pack.required || state.response == Some(Response::Loaded) && !state.removed
        });
        let mut available = HashSet::new();
        let mut withdrawn = HashSet::new();
        let mut pops = Vec::new();
        for state in &mut self.packs {
            let pack = &state.pack;
            if state.removed
                || state.failed()
                || pack
                    .dependencies
                    .iter()
                    .any(|name| withdrawn.contains(name))
            {
                withdrawn.insert(&pack.name);
                if !state.removed {
                    state.removed = true;
                    pops.push(pack.uuid);
                }
            } else if ready
                && state.response == Some(Response::Loaded)
                && pack
                    .dependencies
                    .iter()
                    .all(|name| available.contains(name))
            {
                available.insert(&pack.name);
                if !state.usable && self.gate == Gate::Ready {
                    actions.push(Action::Refresh(pack.uuid));
                }
                state.usable = true;
            }
        }
        if self.packs[self.kept..].iter().any(|state| state.usable) {
            actions.extend(self.previous.drain(..).rev().map(Action::Pop));
        }
        for uuid in pops.into_iter().rev() {
            actions.push(Action::Pop(uuid));
            // While waiting, Activate will select the fallback with the
            // rest of the target registry. Never refresh it ahead of the gate.
            if self.gate == Gate::Ready {
                actions.push(Action::Fallback(uuid));
            }
        }
        if ready && self.gate == Gate::Waiting {
            self.gate = Gate::Ready;
            actions.push(Action::Activate(release));
        }
    }
}

// Dependencies must point backwards, so one pass suffices for both success
// and withdrawal. A required layer cannot rely on a declinable optional one.
fn validate(packs: &[DeliveryPack]) -> Result<(), OfferError> {
    let mut names = HashMap::<&str, bool>::new();
    let mut ids = HashSet::new();
    for (index, pack) in packs.iter().enumerate() {
        if pack.uuid.is_nil() || !ids.insert(pack.uuid) {
            return Err(OfferError::InvalidUuid);
        }
        let mut dependencies = HashSet::new();
        for name in &pack.dependencies {
            let Some(&required) = names.get(name.as_str()) else {
                return Err(OfferError::InvalidStack);
            };
            if pack.required && !required || !dependencies.insert(name) {
                return Err(OfferError::InvalidStack);
            }
        }
        if pack.order as usize != index
            || pack.name.is_empty()
            || names.insert(&pack.name, pack.required).is_some()
        {
            return Err(OfferError::InvalidStack);
        }
    }
    Ok(())
}

// URLs and suggested push UUIDs may change without changing the client bytes.
fn same_layer(old: &DeliveryPack, new: &DeliveryPack) -> bool {
    old.digest == new.digest
        && old.name == new.name
        && old.required == new.required
        && old.dependencies == new.dependencies
}
