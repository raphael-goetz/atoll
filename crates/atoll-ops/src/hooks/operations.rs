//! Scope and revision checks live here, shared by every registry transport.

use std::collections::{BTreeMap, BTreeSet};

use atoll_store::{ReadTransaction, Storage, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    CURSOR, DELIVERIES, DESTINATIONS, Delivery, DeliveryKey, Destination, Id, PENDING, State,
    Status, View, conflict, destination, endpoint, events, internal, invalid, secrets::Key,
    transport,
};
use crate::{
    Context, Impact, Mutation, Operation, Preview, PrincipalKind, ReadOperation, RegistrationError,
    Registry, Risk, WriteServices, encode,
};

const MANAGE: &str = "webhooks.manage";
const PRIVATE: &str = "webhooks.private";
const REPLAY: &str = "webhooks.replay";

macro_rules! operation {
    ($op:ident, $name:literal, $input:ty, $output:ty, $grant:expr, $risk:ident, $summary:literal) => {
        struct $op;
        impl Operation for $op {
            type Input = $input;
            type Output = $output;
            const NAME: &'static str = concat!("webhook.", $name);
            const SUMMARY: &'static str = $summary;
            const DESCRIPTION: &'static str = $summary;
            const CAPABILITY: &'static str = $grant;
            const RISK: Risk = Risk::$risk;
            const IDEMPOTENT: bool = matches!(Risk::$risk, Risk::Read);
        }
    };
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Empty {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Target {
    id: Id,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct HistoryInput {
    id: Id,
    /// Exclusive upper sequence bound. Continue with the last sequence returned.
    before: Option<u64>,
    /// Return only unresolved failures.
    #[serde(default)]
    failed_only: bool,
    /// Page size, from 1 to 100. Defaults to 25.
    #[schemars(range(min = 1, max = 100))]
    limit: Option<u16>,
}

macro_rules! query {
    ($op:ident, $name:literal, $input:ty, $output:ty, $summary:literal, |$tx:ident, $scope:ident, $arg:ident| $body:block $(, $check:ident)?) => {
        operation!($op, $name, $input, $output, "webhooks.read", Read, $summary);
        impl ReadOperation for $op {
            $(fn read_check(output: &Self::Output) -> Option<crate::ReadCheck> { $check(output) })?
            async fn execute(&self, ctx: &Context, $arg: $input) -> Result<$output, ApiError> {
                let $scope = ctx.principal.scope.clone();
                let store = ctx.service::<WriteServices>()?.store.clone();
                tokio::task::spawn_blocking(move || store.read(|$tx| $body).map_err(ApiError::from))
                    .await
                    .map_err(|_| internal())?
            }
        }
    };
}

query!(
    List,
    "list",
    Empty,
    Vec<View>,
    "List webhook destinations and failure counts in this scope",
    |tx, scope, _input| {
        let mut views = Vec::new();
        tx.visit(DESTINATIONS, |_, row| {
            if row.value.scope == scope {
                views.push(endpoint::shown(row.value.view));
            }
            Ok(())
        })?;
        Ok(views)
    }
);

query!(
    Get,
    "get",
    Target,
    View,
    "Inspect a webhook subscription and its delivery health",
    |tx, scope, input| {
        Ok(endpoint::shown(
            destination(tx, &scope, input.id)?.value.view,
        ))
    }
);

// The export pin is worker metadata. Keep it until the final access check,
// but never put it in the serialized history or its schema.
#[derive(Serialize, JsonSchema)]
#[serde(transparent)]
struct HistoryRow {
    delivery: Delivery,
    #[serde(skip)]
    pin: Option<events::EventPin>,
}

fn history_check(rows: &[HistoryRow]) -> Option<crate::ReadCheck> {
    let checks: BTreeMap<_, _> = rows
        .iter()
        .filter_map(|row| {
            row.pin.clone().map(|pin| {
                (
                    (row.delivery.event.kind.clone(), row.delivery.sequence),
                    pin,
                )
            })
        })
        .collect();
    if checks.is_empty() {
        return None;
    }
    Some(std::sync::Arc::new(move |ctx, view| {
        let tx = view.writer().ok_or_else(internal)?;
        for ((name, _), pin) in &checks {
            pin.check(ctx, tx, name)?;
        }
        Ok(())
    }))
}

query!(
    History,
    "history",
    HistoryInput,
    Vec<HistoryRow>,
    "Read deliveries and attempts in descending outbox order",
    |tx, scope, input| {
        destination(tx, &scope, input.id)?;
        let limit = usize::from(input.limit.unwrap_or(25));
        if !(1..=100).contains(&limit) {
            return Err(invalid("Invalid history page size").into());
        }
        let mut history = BTreeMap::new();
        tx.visit(DELIVERIES, |(id, _), row| {
            let item = row.value;
            if id == input.id
                && (!input.failed_only || item.status == Status::Failed)
                && input.before.is_none_or(|n| item.sequence < n)
            {
                history.insert(item.sequence, item);
                if history.len() > limit {
                    history.pop_first();
                }
            }
            Ok(())
        })?;
        Ok(history
            .into_values()
            .rev()
            .map(|mut delivery| HistoryRow {
                pin: delivery.pin.take(),
                delivery,
            })
            .collect())
    },
    history_check
);

#[derive(Deserialize, Serialize, JsonSchema)]
struct Config {
    /// Full address without user information or query parameters. It is stored
    /// sealed; reads and plans show only its scheme and host.
    url: String,
    /// Shown to readers. Only the description tells two destinations on one
    /// host apart, so name the receiver or channel. Never put a secret here.
    description: String,
    events: BTreeSet<String>,
    /// Empty selects all environments. Use "network" for maps and sanctions.
    #[serde(default)]
    environments: BTreeSet<String>,
    /// Body format: the signed Atoll envelope or a Discord message.
    #[serde(default)]
    format: super::redact::Format,
    /// HTTPS address of Studio for links in moderation notifications.
    #[serde(default)]
    studio_url: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Subscribe {
    #[serde(flatten)]
    config: Config,
    /// Immutable exception available only to an installation owner.
    #[serde(default)]
    allow_private: bool,
    /// Explicit loopback development mode. Also requires allow_private.
    #[serde(default)]
    development_http: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Edit {
    id: Id,
    /// Full new address. Omit it to keep the stored one: reads show only
    /// scheme and host, so an address copied from a read is refused.
    #[serde(default)]
    url: Option<String>,
    /// Shown to readers. Only the description tells two destinations on one
    /// host apart, so name the receiver or channel. Never put a secret here.
    description: String,
    events: BTreeSet<String>,
    /// Omit it to keep the stored set; an empty list selects all environments.
    /// Use "network" for maps and sanctions.
    #[serde(default)]
    environments: Option<BTreeSet<String>>,
    /// Body format. Omit it to keep the stored one.
    #[serde(default)]
    format: Option<super::redact::Format>,
    /// HTTPS address of Studio for links in moderation notifications. Omit it
    /// to keep the stored one; an empty text removes it.
    #[serde(default)]
    studio_url: Option<String>,
}

impl Edit {
    /// The complete configuration after this edit, and whether deliveries
    /// would go to another address or change their format.
    fn merge(&self, ctx: &Context, dest: &Destination) -> Result<(Config, bool), ApiError> {
        let stored = endpoint::target(ctx.service::<WriteServices>()?.store.data_dir(), dest)?;
        let url = self.url.clone().unwrap_or_else(|| stored.clone());
        let format = self.format.unwrap_or(dest.view.format);
        let moved = url != stored || format != dest.view.format;
        let studio_url = match self.studio_url.as_deref() {
            None => dest.view.studio_url.clone(),
            Some("") => None,
            Some(link) => Some(link.to_owned()),
        };
        let config = Config {
            url,
            description: self.description.clone(),
            events: self.events.clone(),
            environments: self
                .environments
                .clone()
                .unwrap_or_else(|| dest.view.environments.clone()),
            format,
            studio_url,
        };
        Ok((config, moved))
    }
}

#[derive(Serialize, JsonSchema)]
struct Issued {
    id: Id,
    /// Shown only in this successful apply response. Save it immediately.
    secret: String,
    overlap_until: Option<Timestamp>,
}

fn denied() -> ApiError {
    ApiError::new(ErrorCode::Forbidden, "Webhook authority required")
        .with_guidance("Use a staff session or an API token with the webhook capability and, for private events, the owner role.")
}

fn credential(ctx: &Context) -> Result<(), ApiError> {
    if !matches!(
        ctx.principal.kind(),
        PrincipalKind::Staff | PrincipalKind::Api
    ) {
        return Err(denied());
    }
    Ok(())
}

fn prepare_key(ctx: &Context) -> Result<Context, ApiError> {
    credential(ctx)?;
    let store = &ctx.service::<WriteServices>()?.store;
    let empty = store.read(|tx| Ok(tx.scan(DESTINATIONS)?.is_empty()))?;
    let key = if empty {
        Key::open(store.data_dir())?
    } else {
        Key::existing(store.data_dir())?
    };
    Ok(ctx.clone().with_service(key))
}

fn private_grant(private: bool) -> Vec<String> {
    if private {
        vec![PRIVATE.into()]
    } else {
        Vec::new()
    }
}

impl Config {
    /// The config as plans, previews and review copies may show it.
    fn public(&self) -> Result<Value, ApiError> {
        let mut value = encode(self)?;
        value["url"] = json!(endpoint::masked(&self.url));
        Ok(value)
    }

    fn validate(&self, ctx: &Context, private: bool, development: bool) -> Result<(), ApiError> {
        if private
            && (ctx.principal.kind() != PrincipalKind::Staff || !ctx.principal.allows(PRIVATE))
        {
            return Err(denied());
        }
        // URL libraries percent-encode the mask of an address they re-serialize.
        if self.url.contains('…') || self.url.to_ascii_lowercase().contains("%e2%80%a6") {
            return Err(invalid(
                "url: … stands for the hidden part of an address. Give the full address; webhook.update keeps the stored one if you leave url out",
            ));
        }
        if development && !private
            || self.url.contains('?')
            || !transport::validate_url(&self.url, private, development)
        {
            return Err(invalid("Webhook endpoint or network policy rejected"));
        }
        if self.description.trim().is_empty()
            || self.description.len() > 512
            || self.events.is_empty()
            || self.environments.len() > 64
            || self
                .environments
                .iter()
                .any(|e| e.is_empty() || e.len() > 128 || e.chars().any(char::is_control))
        {
            return Err(invalid(
                "Provide a description, at least one event and valid environments",
            ));
        }
        if let Some(link) = &self.studio_url
            && (link.len() > 512
                || !link.starts_with("https://") && !(development && link.starts_with("http://"))
                || link.contains(['?', '#', '@'])
                || link.chars().any(|c| c.is_whitespace() || c.is_control()))
        {
            return Err(invalid(
                "Use an HTTPS Studio address without query or credentials",
            ));
        }
        Ok(())
    }
}

fn preview(id: Id, observed: impl Serialize, changes: Value) -> Result<Preview, ApiError> {
    Ok(Preview {
        observed: encode(observed)?,
        impact: Impact {
            resources: vec![id.to_string()],
            changes,
            ..Impact::default()
        },
    })
}

operation!(
    Create,
    "create",
    Subscribe,
    Issued,
    MANAGE,
    Write,
    "Create a scoped webhook destination and issue its signing secret once"
);

impl Mutation for Create {
    const ONE_TIME_OUTPUT: bool = true;

    fn normalized_input(input: &Subscribe, wire: &Value) -> Result<Value, ApiError> {
        Ok(endpoint::hide(wire, Some(&input.config.url)))
    }

    fn prepare(&self, ctx: &Context, _: &Subscribe) -> Result<Context, ApiError> {
        prepare_key(ctx)
    }

    fn review_rules(
        ctx: &Context,
        input: &Subscribe,
        _: &impl ReadTransaction,
    ) -> Result<crate::ReviewRules, ApiError> {
        let subscriptions = events::Subscriptions::select(ctx, &input.config.events)?;
        let mut related_grants = private_grant(input.allow_private);
        related_grants.extend(subscriptions.grants());
        Ok(crate::ReviewRules {
            related_grants,
            ..Default::default()
        })
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &Subscribe,
        _: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        credential(ctx)?;
        input
            .config
            .validate(ctx, input.allow_private, input.development_http)?;
        Ok(Preview {
            observed: Value::Null,
            impact: Impact {
                changes: json!({"subscribe":input.config.public()?, "allow_private":input.allow_private, "development_http":input.development_http}),
                warnings: vec![
                    "The signing secret is shown only once.".into(),
                    "The address is never shown again, only its scheme and host. Tell destinations on one host apart by their description.".into(),
                ],
                ..Impact::default()
            },
        })
    }

    fn apply(&self, ctx: &Context, input: Subscribe, tx: &mut WriteTx) -> Result<Issued, ApiError> {
        let id = Id::generate();
        let (secrets, secret) = ctx.service::<Key>()?.generate(&id.to_string())?;
        let after = tx.outbox_tail()?;
        if tx.get(CURSOR, &())?.is_none() {
            tx.put(CURSOR, &(), &after, Some(0))?;
        }
        let subscriptions = events::Subscriptions::select(ctx, &input.config.events)?;
        subscriptions.check(ctx, tx)?;
        let url = input.config.url;
        let view = View {
            id,
            owner: ctx.principal.id.clone(),
            url: String::new(),
            description: input.config.description,
            events: input.config.events,
            environments: input.config.environments,
            allow_private: input.allow_private,
            development_http: input.development_http,
            overlap_until: None,
            state: State::Active,
            pause_reason: None,
            failed: 0,
            consecutive_failures: 0,
            last_failure_at: None,
            format: input.config.format,
            studio_url: input.config.studio_url,
        };
        let mut dest = Destination {
            subscriptions,
            scope: ctx.principal.scope.clone(),
            after,
            previous: Vec::new(),
            secrets,
            view,
            sealed_url: None,
        };
        let data_dir = ctx.service::<WriteServices>()?.store.data_dir().to_owned();
        endpoint::store(tx, &data_dir, &mut dest, &url)?;
        tx.put(DESTINATIONS, &id, &dest, Some(0))?;
        Ok(Issued {
            id,
            secret,
            overlap_until: None,
        })
    }

    fn audit_target(output: &Issued, _: &Impact) -> String {
        output.id.to_string()
    }
}

operation!(
    Rotate,
    "rotate",
    Target,
    Issued,
    MANAGE,
    Write,
    "Issue a new signing secret once and dual-sign for 15 minutes"
);

impl Mutation for Rotate {
    const ONE_TIME_OUTPUT: bool = true;

    fn prepare(&self, ctx: &Context, _: &Target) -> Result<Context, ApiError> {
        prepare_key(ctx)
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &Target,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        credential(ctx)?;
        let row = destination(tx, &ctx.principal.scope, input.id)?;
        if row
            .value
            .secrets
            .overlap_until()
            .is_some_and(|end| end > Timestamp::now())
        {
            return Err(conflict("Wait for the current signing key overlap to end"));
        }
        preview(
            input.id,
            row.version,
            json!({"rotate":true, "overlap_minutes":15}),
        )
    }

    fn apply(&self, ctx: &Context, input: Target, tx: &mut WriteTx) -> Result<Issued, ApiError> {
        let id = input.id;
        let mut dest = destination(tx, &ctx.principal.scope, id)?.value;
        let secret =
            ctx.service::<Key>()?
                .rotate(&id.to_string(), &mut dest.secrets, Timestamp::now())?;
        let overlap_until = dest.secrets.overlap_until();
        dest.view.overlap_until = overlap_until;
        tx.put(DESTINATIONS, &id, &dest, None)?;
        Ok(Issued {
            id,
            secret,
            overlap_until,
        })
    }

    fn audit_target(output: &Issued, _: &Impact) -> String {
        output.id.to_string()
    }
}

#[derive(Serialize, JsonSchema)]
struct Receipt {
    id: Id,
    event_id: Option<String>,
    queued: usize,
}

impl Receipt {
    fn changed(id: Id) -> Self {
        Self {
            id,
            event_id: None,
            queued: 0,
        }
    }
}

fn pending(tx: &impl ReadTransaction, id: Id) -> Result<Vec<DeliveryKey>, ApiError> {
    let mut keys = Vec::new();
    tx.visit(PENDING, |key, _| {
        if key.0 == id {
            keys.push(key);
        }
        Ok(())
    })?;
    Ok(keys)
}

operation!(
    Update,
    "update",
    Edit,
    Receipt,
    MANAGE,
    Write,
    "Replace the description and filters, and the address or format if given, without changing the owner or network allowance"
);

impl Mutation for Update {
    fn normalized_input(input: &Edit, wire: &Value) -> Result<Value, ApiError> {
        Ok(endpoint::hide(wire, input.url.as_deref()))
    }

    fn review_rules(
        ctx: &Context,
        input: &Edit,
        tx: &impl ReadTransaction,
    ) -> Result<crate::ReviewRules, ApiError> {
        // A destination of another scope must look like an unknown one.
        let row = destination(tx, &ctx.principal.scope, input.id)?;
        let subscriptions = events::Subscriptions::select(ctx, &input.events)?;
        let mut related_grants = private_grant(row.value.view.allow_private);
        related_grants.extend(subscriptions.grants());
        Ok(crate::ReviewRules {
            related_grants,
            ..Default::default()
        })
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &Edit,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let row = destination(tx, &ctx.principal.scope, input.id)?;
        let (config, moved) = input.merge(ctx, &row.value)?;
        let view = row.value.view;
        config.validate(ctx, view.allow_private, view.development_http)?;
        let mut changes = config.public()?;
        changes["address_or_format_changed"] = json!(moved);
        let mut result = preview(input.id, row.version, changes)?;
        result.impact.warnings.push("A new address or format cancels outstanding deliveries. Narrowing filters cancels deliveries outside the new subscription.".into());
        Ok(result)
    }

    fn apply(&self, ctx: &Context, input: Edit, tx: &mut WriteTx) -> Result<Receipt, ApiError> {
        let mut dest = destination(tx, &ctx.principal.scope, input.id)?.value;
        let data_dir = ctx.service::<WriteServices>()?.store.data_dir().to_owned();
        let (config, moved) = input.merge(ctx, &dest)?;
        let subscriptions = events::Subscriptions::select(ctx, &config.events)?;
        subscriptions.check(ctx, tx)?;
        let view = &mut dest.view;
        super::worker::require_idle(input.id)?;
        if moved {
            dest.after = tx.outbox_tail()?;
            dest.previous.clear();
        } else if view.events != config.events
            || view.environments != config.environments
            || dest.subscriptions.pins != subscriptions.pins
        {
            let cursor = tx.get(CURSOR, &())?.ok_or_else(internal)?.value;
            dest.previous.retain(|f| f.through > cursor);
            let through = tx.outbox_tail()?;
            if through > cursor {
                dest.previous.push(super::PreviousFilter {
                    through,
                    pins: dest.subscriptions.pins,
                    events: view.events.clone(),
                    environments: view.environments.clone(),
                });
            }
        }
        dest.subscriptions = subscriptions;
        view.description = config.description;
        view.events = config.events;
        view.environments = config.environments;
        view.format = config.format;
        view.studio_url = config.studio_url;
        for key in pending(tx, input.id)? {
            let mut item = tx.get(DELIVERIES, &key)?.ok_or_else(internal)?.value;
            if moved
                || !view.accepts(&item.event)
                || !dest
                    .subscriptions
                    .accepts(&item.event.kind, item.pin.as_ref())
            {
                if item.status == Status::InFlight {
                    item.attempts.last_mut().ok_or_else(internal)?.error =
                        Some("interrupted".into());
                }
                item.status = Status::Cancelled;
                item.next_attempt_at = None;
                item.updated_at = Timestamp::now();
                tx.put(DELIVERIES, &key, &item, None)?;
                tx.delete(PENDING, &key, None)?;
            }
        }
        endpoint::store(tx, &data_dir, &mut dest, &config.url)?;
        tx.put(DESTINATIONS, &input.id, &dest, None)?;
        Ok(Receipt::changed(input.id))
    }
}

fn ensure_active(view: &View) -> Result<(), ApiError> {
    if view.state != State::Active {
        return Err(conflict("Resume this webhook destination first"));
    }
    Ok(())
}

macro_rules! action {
    ($op:ident, $name:literal, $risk:ident, $summary:literal, |$tx:ident, $dest:ident, $id:ident| $body:block) => {
        operation!($op, $name, Target, Receipt, MANAGE, $risk, $summary);
        impl Mutation for $op {
            fn preview(&self, ctx: &Context, input: &Target, tx: &impl ReadTransaction) -> Result<Preview, ApiError> {
                let row = destination(tx, &ctx.principal.scope, input.id)?;
                if Self::NAME == Test::NAME {
                    ensure_active(&row.value.view)?;
                }
                preview(input.id, row.version, json!({"action":Self::NAME, "state":row.value.view.state}))
            }

            fn apply(&self, ctx: &Context, input: Target, $tx: &mut WriteTx) -> Result<Receipt, ApiError> {
                let $id = input.id;
                let $dest = destination($tx, &ctx.principal.scope, $id)?.value;
                $body
            }

            fn audit_target(output: &Receipt, _: &Impact) -> String {
                output.id.to_string()
            }
        }
    };
}

action!(
    Disable,
    "disable",
    Write,
    "Stop delivery and stop accepting new events",
    |tx, dest, id| {
        super::worker::require_idle(id)?;
        let mut dest = dest;
        dest.view.state = State::Disabled;
        dest.view.pause_reason = Some("Disabled by an operator".into());
        tx.put(DESTINATIONS, &id, &dest, None)?;
        Ok(Receipt::changed(id))
    }
);

action!(
    Resume,
    "resume",
    Write,
    "Resume a paused or disabled webhook and reset its failure streak",
    |tx, dest, id| {
        let mut dest = dest;
        if dest.view.state == State::Disabled {
            dest.after = tx.outbox_tail()?;
            dest.previous.clear();
        }
        dest.view.state = State::Active;
        dest.view.pause_reason = None;
        dest.view.consecutive_failures = 0;
        tx.put(DESTINATIONS, &id, &dest, None)?;
        Ok(Receipt::changed(id))
    }
);

action!(
    Test,
    "test",
    Write,
    "Queue a signed test event only for this destination",
    |tx, dest, id| {
        let event_id = events::test(tx, &dest.scope, id, Timestamp::now())?;
        Ok(Receipt {
            id,
            event_id: Some(event_id),
            queued: 1,
        })
    }
);

action!(
    Delete,
    "delete",
    Destructive,
    "Delete a webhook, encrypted keys, pending work and history",
    |tx, _dest, id| {
        super::worker::require_idle(id)?;
        let mut keys = Vec::new();
        tx.visit(DELIVERIES, |key, _| {
            if key.0 == id {
                keys.push(key);
            }
            Ok(())
        })?;
        for key in keys {
            tx.delete(PENDING, &key, None)?;
            tx.delete(DELIVERIES, &key, None)?;
        }
        tx.delete(DESTINATIONS, &id, None)?;
        if tx.scan(DESTINATIONS)?.is_empty() {
            tx.delete(CURSOR, &(), None)?;
        }
        Ok(Receipt::changed(id))
    }
);

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Single {
    id: Id,
    event_id: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Window {
    id: Id,
    /// Inclusive failure time.
    from: Timestamp,
    /// Exclusive failure time.
    until: Timestamp,
}

type Selected = Vec<(DeliveryKey, u64)>;

trait Selection {
    fn id(&self) -> Id;
    fn select(&self, tx: &impl ReadTransaction, view: &View) -> Result<Selected, ApiError>;
}

impl Selection for Single {
    fn id(&self) -> Id {
        self.id
    }

    fn select(&self, tx: &impl ReadTransaction, view: &View) -> Result<Selected, ApiError> {
        let key = (self.id, self.event_id.clone());
        let row = tx
            .get(DELIVERIES, &key)?
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "Delivery not found"))?;
        if !matches!(row.value.status, Status::Failed | Status::Delivered)
            || !view.accepts(&row.value.event)
        {
            return Err(conflict(
                "Only a terminal delivery in the current subscription can be replayed",
            ));
        }
        Ok(vec![(key, row.version)])
    }
}

impl Selection for Window {
    fn id(&self) -> Id {
        self.id
    }

    fn select(&self, tx: &impl ReadTransaction, view: &View) -> Result<Selected, ApiError> {
        if self.from >= self.until {
            return Err(invalid("Invalid replay window"));
        }
        let mut selected = Vec::new();
        tx.visit(DELIVERIES, |key, row| {
            if key.0 == self.id
                && row.value.status == Status::Failed
                && row.value.updated_at >= self.from
                && row.value.updated_at < self.until
                && view.accepts(&row.value.event)
            {
                selected.push((key, row.version));
            }
            Ok(())
        })?;
        Ok(selected)
    }
}

fn select(
    tx: &impl ReadTransaction,
    ctx: &Context,
    input: &impl Selection,
) -> Result<(Destination, u64, Selected), ApiError> {
    let row = destination(tx, &ctx.principal.scope, input.id())?;
    ensure_active(&row.value.view)?;
    let selected = input.select(tx, &row.value.view)?;
    Ok((row.value, row.version, selected))
}

fn replay(tx: &mut WriteTx, ctx: &Context, input: &impl Selection) -> Result<Receipt, ApiError> {
    let (mut dest, _, selected) = select(tx, ctx, input)?;
    let now = Timestamp::now();
    for (key, version) in &selected {
        let mut delivery = tx.get(DELIVERIES, key)?.ok_or_else(internal)?.value;
        if !dest
            .subscriptions
            .accepts(&delivery.event.kind, delivery.pin.as_ref())
        {
            return Err(conflict(
                "The event declaration changed. Choose a current delivery",
            ));
        }
        if let Some(pin) = &delivery.pin {
            pin.check(ctx, tx, &delivery.event.kind)?;
        }
        if delivery.status == Status::Failed {
            dest.view.failed = dest.view.failed.saturating_sub(1);
        }
        delivery.replays = delivery.replays.checked_add(1).ok_or_else(internal)?;
        delivery.status = Status::Queued;
        delivery.updated_at = now;
        delivery.cycle_started_at = now;
        delivery.cycle_attempts = 0;
        delivery.failure = None;
        delivery.next_attempt_at = Some(now);
        tx.put(DELIVERIES, key, &delivery, Some(*version))?;
        tx.put(PENDING, key, &now, Some(0))?;
    }
    tx.put(DESTINATIONS, &input.id(), &dest, None)?;
    Ok(Receipt {
        id: input.id(),
        event_id: (selected.len() == 1).then(|| selected[0].0.1.clone()),
        queued: selected.len(),
    })
}

macro_rules! replay_operation {
    ($op:ident, $name:literal, $input:ty, $confirm:literal, $summary:literal) => {
        operation!($op, $name, $input, Receipt, REPLAY, Write, $summary);
        impl Mutation for $op {
            const HUMAN_CONFIRMATION: bool = $confirm;

            fn review_rules(ctx: &Context, input: &$input, tx: &impl ReadTransaction) -> Result<crate::ReviewRules, ApiError> {
                let row = destination(tx, &ctx.principal.scope, input.id)?;
                Ok(crate::ReviewRules {
                    related_grants: row.value.subscriptions.grants().collect(),
                    ..Default::default()
                })
            }

            fn preview(&self, ctx: &Context, input: &$input, tx: &impl ReadTransaction) -> Result<Preview, ApiError> {
                let (_, revision, selected) = select(tx, ctx, input)?;
                preview(input.id, (revision, &selected), json!({"selection":input, "replay_count":selected.len(), "retain_event_ids":true}))
            }

            fn apply(&self, ctx: &Context, input: $input, tx: &mut WriteTx) -> Result<Receipt, ApiError> {
                replay(tx, ctx, &input)
            }

            fn audit_target(output: &Receipt, _: &Impact) -> String {
                output.id.to_string()
            }
        }
    };
}

replay_operation!(
    Replay,
    "replay",
    Single,
    false,
    "Retry one completed delivery with the original event ID"
);
replay_operation!(
    ReplayFailed,
    "replay_failed",
    Window,
    true,
    "Confirm and replay failures in a half-open failure-time window"
);

pub(crate) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(List)?;
    registry.register_read(Get)?;
    registry.register_read(History)?;
    registry.register_mutation(Create)?;
    registry.register_mutation(Rotate)?;
    registry.register_mutation(Update)?;
    registry.register_mutation(Disable)?;
    registry.register_mutation(Resume)?;
    registry.register_mutation(Delete)?;
    registry.register_mutation(Test)?;
    registry.register_mutation(Replay)?;
    registry.register_mutation(ReplayFailed)
}
