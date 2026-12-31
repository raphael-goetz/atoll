//! A public event is a versioned projection, never a raw outbox topic.
//! Saved subscriptions and queued deliveries bind the exact checked export.

use std::collections::{BTreeMap, BTreeSet};

use atoll_part::{ActivePart, ActiveSet, Contribution, Kind, PublicEvent};
use atoll_store::{BlobId, Event, ReadTransaction, WriteTransaction, WriteTx, parts::SETS};
use atoll_types::{ApiError, ErrorCode, EventEnvelope, NetworkId, OperationId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{DECLARED, Envelope, Source, TEST, native, project};
use crate::{
    Context, PrincipalKind, Registry, WriteServices,
    hooks::{conflict, internal, redact},
    jobs::JobOwner,
    kraken, live, parts,
};

fn denied() -> ApiError {
    ApiError::new(
        ErrorCode::Forbidden,
        "Choose a public event you may receive in this network",
    )
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct EventPin {
    network: NetworkId,
    owner: String,
    right: String,
    export: BlobId,
}

impl EventPin {
    fn provider(&self, tx: &WriteTx, name: &str) -> Result<u64, ApiError> {
        let set = tx.get(SETS, &self.network)?.ok_or_else(denied)?.value;
        let installed = set
            .parts
            .get(&self.owner)
            .filter(|p| p.enabled)
            .ok_or_else(denied)?;
        if !installed
            .exports
            .get(name)
            .is_some_and(|(kind, digest)| kind == "event" && *digest == self.export)
        {
            return Err(conflict(
                "The event declaration changed. Choose the event again",
            ));
        }
        Ok(set.generation)
    }

    pub(crate) fn check(&self, ctx: &Context, tx: &WriteTx, name: &str) -> Result<(), ApiError> {
        if kraken::network(ctx)? != self.network {
            return Err(denied());
        }
        kraken::unrestricted(ctx)?;
        ctx.principal.authorize_related(&self.right, Some(tx))?;
        let generation = self.provider(tx, name)?;
        parts::authorize(ctx, tx, self.network, generation, &self.owner, &self.right)
    }
}

/// A reviewed event visible to the requesting principal.
#[derive(Clone, Serialize)]
pub struct EventDescriptor {
    /// Public subscription name.
    name: String,
    /// Version of the recipient-safe body.
    version: u32,
    /// Capability required to listen.
    right: String,
    /// Schema of the public body only.
    schema: Value,
    #[serde(skip)]
    pin: Option<EventPin>,
}

impl EventDescriptor {
    /// Public subscription name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The capability required for discovery and delivery.
    pub fn right(&self) -> &str {
        &self.right
    }

    /// Version of the public schema.
    pub fn version(&self) -> u32 {
        self.version
    }

    /// Closed schema of the fields released to listeners.
    pub fn schema(&self) -> &Value {
        &self.schema
    }

    pub(super) fn native<T: JsonSchema>(name: &str) -> Self {
        Self {
            name: name.into(),
            version: 1,
            right: "webhooks.manage".into(),
            schema: schemars::generate::SchemaSettings::default()
                .for_serialize()
                .into_generator()
                .into_root_schema_for::<T>()
                .into(),
            pin: None,
        }
    }

    fn from_part(
        network: NetworkId,
        part: &ActivePart,
        item: &Contribution,
    ) -> Result<Self, ApiError> {
        let Kind::Event { right } = &item.kind else {
            return Err(denied());
        };
        let definition = part
            .documents
            .definitions
            .get(&item.id)
            .ok_or_else(internal)?;
        let file: BlobId = part
            .lock
            .files
            .get(&item.file)
            .ok_or_else(internal)?
            .parse()
            .map_err(|_| internal())?;
        let export =
            BlobId::digest(&serde_json::to_vec(&(item, file)).map_err(atoll_store::Error::from)?);
        Ok(Self {
            name: item.id.clone(),
            version: definition.version,
            right: right.clone(),
            schema: definition.json_schema.clone(),
            pin: Some(EventPin {
                network,
                owner: part.manifest.id.clone(),
                right: right.clone(),
                export,
            }),
        })
    }

    fn check_in(&self, ctx: &Context, tx: Option<&WriteTx>) -> Result<(), ApiError> {
        match &self.pin {
            None => ctx.principal.authorize(&self.right, tx),
            Some(pin) => pin.check(ctx, tx.ok_or_else(internal)?, &self.name),
        }
    }

    /// Check the live credential, provider and approving account again.
    /// Every listener asks several times a second, so leave the disk alone.
    pub fn check(&self, ctx: &Context) -> Result<(), ApiError> {
        if self.pin.is_none() {
            return self.check_in(ctx, None);
        }
        ctx.service::<WriteServices>()?
            .store
            .preview_write(|tx| Ok(self.check_in(ctx, Some(tx))?))?;
        Ok(())
    }

    /// Project one committed record. The exclusive cursor is the store's
    /// sequence, so filtering unrelated records cannot renumber a replay.
    pub fn delivery(&self, ctx: &Context, event: &Event) -> Result<Option<PublicEvent>, ApiError> {
        if self.pin.is_some() != (event.topic == DECLARED) {
            return Ok(None);
        }
        let store = &ctx.service::<WriteServices>()?.store;
        let Some(source) = project(store, event)? else {
            return Ok(None);
        };
        let envelope = source.envelope;
        if source.target.is_some()
            || source.scope != ctx.principal.scope
            || envelope.kind != self.name
        {
            return Ok(None);
        }
        if source.pin != self.pin || envelope.version != self.version {
            return Err(conflict(
                "The saved cursor includes an earlier event contract. Refresh before resuming",
            ));
        }
        self.check(ctx)?;
        let mut body = envelope.payload;
        if self.pin.is_none() {
            redact::scrub_value(&mut body);
        }
        let id = envelope
            .id
            .parse()
            .unwrap_or_else(|_| OperationId::from_ulid(u128::from(event.seq).into()));
        Ok(Some(PublicEvent {
            envelope: EventEnvelope {
                id,
                cursor: event.seq,
                operation: self.name.clone(),
                topic: self.name.clone(),
            },
            version: self.version,
            body,
        }))
    }
}

type Catalog = BTreeMap<String, EventDescriptor>;

impl Registry {
    /// Built-in public contracts for the offline checker. Use
    /// [Self::public_events] for discovery in a caller's scope.
    pub fn builtin_events(&self) -> impl Iterator<Item = &'static EventDescriptor> {
        native()
    }

    /// Public projections in this caller's current scope. Test sends are
    /// private to one webhook and can never be subscribed to.
    pub fn public_events(&self, ctx: &Context) -> Result<Catalog, ApiError> {
        let mut catalog: Catalog = self
            .builtin_events()
            .map(|d| (d.name.clone(), d.clone()))
            .collect();
        if let Some(index) = self.index(ctx)? {
            let network = kraken::network(ctx)?;
            for part in index.loaded.active.parts() {
                for (_, item) in &part.manifest.provide {
                    // A name of this host stays with the host, and the other
                    // events stay available.
                    if !matches!(item.kind, Kind::Event { .. })
                        || item.id == TEST
                        || self.descriptor(&item.id).is_some()
                        || catalog.contains_key(&item.id)
                    {
                        continue;
                    }
                    catalog.insert(
                        item.id.clone(),
                        EventDescriptor::from_part(network, part, item)?,
                    );
                }
            }
        }
        // A single snapshot of the listener's rights and the issuers'
        // authority covers all the declarations in one response.
        let has_parts = catalog.values().any(|d| d.pin.is_some());
        let filter = |tx: Option<&WriteTx>| {
            let mut allowed = BTreeMap::new();
            for (name, descriptor) in catalog {
                match descriptor.check_in(ctx, tx) {
                    Ok(()) => {
                        allowed.insert(name, descriptor);
                    }
                    Err(e) if matches!(e.code, ErrorCode::Forbidden | ErrorCode::Unauthorized) => {}
                    Err(e) => return Err(e),
                }
            }
            Ok(allowed)
        };
        if !has_parts {
            return filter(None);
        }
        ctx.service::<WriteServices>()?
            .store
            .preview_write(|tx| Ok(filter(Some(tx))?))
            .map_err(Into::into)
    }
}

/// Stage a service's public effect alongside its state and receipt. Derive
/// the version and identity from the checked provider and the host. A failed
/// validation must abort the enclosing transaction.
pub fn publish_event(
    ctx: &Context,
    tx: &mut WriteTx,
    network: NetworkId,
    active: &ActiveSet,
    owner: &str,
    name: &str,
    mut body: Value,
) -> Result<PublicEvent, ApiError> {
    let (part, item) = active.contribution(name).ok_or_else(denied)?;
    if ctx.principal.scope != format!("network:{network}")
        || part.manifest.id != owner
        || name == TEST
        || native().any(|d| d.name == name)
    {
        return Err(denied());
    }
    let descriptor = EventDescriptor::from_part(network, part, item)?;
    let pin = descriptor.pin.ok_or_else(internal)?;
    if pin.provider(tx, name)? != active.generation() {
        return Err(conflict("The active parts changed. Retry this delivery"));
    }
    for right in ["events.publish", pin.right.as_str()] {
        parts::authorize(ctx, tx, network, active.generation(), owner, right)?;
    }
    let validator = live::validator(&descriptor.schema)?;
    if !validator.is_valid(&body) {
        return Err(super::super::invalid(
            "Supply only the declared public event fields",
        ));
    }
    redact::scrub_value(&mut body);
    if !validator.is_valid(&body) {
        return Err(super::super::invalid(
            "The event contains private data in a required field",
        ));
    }
    let id = OperationId::generate();
    let cursor = tx.append(
        DECLARED,
        Source {
            scope: format!("network:{network}"),
            target: None,
            pin: Some(pin),
            envelope: Envelope {
                id: id.to_string(),
                kind: name.into(),
                version: descriptor.version,
                occurred_at: Timestamp::now(),
                environment: "network".into(),
                payload: body.clone(),
            },
        },
    )?;
    Ok(PublicEvent {
        envelope: EventEnvelope {
            id,
            cursor,
            operation: name.into(),
            topic: name.into(),
        },
        version: descriptor.version,
        body,
    })
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Subscriptions {
    pub(crate) listener: Option<JobOwner>,
    pub(crate) pins: BTreeMap<String, EventPin>,
}

impl Subscriptions {
    pub(crate) fn select(ctx: &Context, names: &BTreeSet<String>) -> Result<Self, ApiError> {
        let events = ctx.service::<Catalog>()?;
        let mut subscriptions = Self::default();
        for name in names {
            // Valid in a filter since the first webhooks. A test goes to the
            // one destination it was sent for, so this subscribes to nothing.
            if name == TEST {
                continue;
            }
            let descriptor = events.get(name).ok_or_else(denied)?;
            if let Some(pin) = &descriptor.pin {
                subscriptions.pins.insert(name.clone(), pin.clone());
            }
        }
        if !subscriptions.pins.is_empty() {
            subscriptions.listener = Some(JobOwner {
                outlives_session: ctx.principal.kind() == PrincipalKind::Staff,
                ..JobOwner::from(&ctx.principal)
            });
        }
        Ok(subscriptions)
    }

    pub(crate) fn grants(&self) -> impl Iterator<Item = String> + '_ {
        self.pins.values().map(|pin| pin.right.clone())
    }

    pub(crate) fn accepts(&self, name: &str, pin: Option<&EventPin>) -> bool {
        self.pins.get(name) == pin
    }

    pub(crate) fn check_delivery(
        &self,
        ctx: Option<&Context>,
        tx: &WriteTx,
        name: &str,
        pin: &EventPin,
    ) -> Result<(), ApiError> {
        let ctx = ctx.ok_or_else(denied)?;
        if !self
            .listener
            .as_ref()
            .is_some_and(|owner| owner.matches(&ctx.principal))
            || !self.accepts(name, Some(pin))
        {
            return Err(denied());
        }
        ctx.principal.authorize("webhooks.manage", Some(tx))?;
        pin.check(ctx, tx, name)
    }

    pub(crate) fn check(&self, ctx: &Context, tx: &WriteTx) -> Result<(), ApiError> {
        for (name, pin) in &self.pins {
            pin.check(ctx, tx, name)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hooks::PreviousFilter;

    #[test]
    fn reusing_a_name_cannot_widen_a_saved_webhook_filter() {
        let name = "trail.completed".to_owned();
        let pin = EventPin {
            network: NetworkId::generate(),
            owner: "trail.beacon_quests".into(),
            right: "trail.completed.read".into(),
            export: BlobId::digest(b"original"),
        };
        let filter = PreviousFilter {
            through: 18,
            pins: BTreeMap::from([(name.clone(), pin.clone())]),
            events: BTreeSet::from([name.clone()]),
            environments: BTreeSet::new(),
        };
        let mut source = Source {
            scope: format!("network:{}", pin.network),
            target: None,
            pin: Some(pin.clone()),
            envelope: Envelope {
                id: OperationId::generate().to_string(),
                kind: name,
                version: 1,
                occurred_at: Timestamp::now(),
                environment: "network".into(),
                payload: serde_json::json!({"outcome":"completed"}),
            },
        };
        assert!(filter.accepts(&source));
        source.pin = Some(EventPin {
            export: BlobId::digest(b"replacement"),
            ..pin
        });
        assert!(!filter.accepts(&source));
    }
}
