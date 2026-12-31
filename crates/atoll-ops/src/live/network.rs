//! Answer the operations of parts through the network's service host. The
//! host freezes the reads, runs the component and settles its proposal. This
//! side names the caller and tells a plan what it has to pin.

use std::sync::{Arc, Mutex};

use atoll_control::settlement::{Caller, DeliveryRequest, PreparedDelivery, Service, Trigger};
use atoll_part::Operation;
use atoll_store::{BlobId, View, WriteTx};
use atoll_types::{ApiError, OperationId, Timestamp, players::PlayerRef};
use serde_json::{Value, json};

use super::{PartCall, PartRuntime, unavailable};
use crate::{Context, Impact, Preview, Principal, PrincipalKind};

/// Reaches the service host which the authenticator put into the request. A
/// control plane without one lists the operations and refuses to run them.
pub struct NetworkParts;

// The host opens its own transactions, so the component has to be finished
// before the registry's writer begins. That writer then reviews and consumes
// this one answer. A second run could see other records.
type Staged = Mutex<Work>;

enum Work {
    Prepared(Box<dyn PreparedDelivery>),
    /// Who reads which messages once the writer has saved everything.
    Settled(Option<PlayerRef>, Vec<String>),
}

fn host(ctx: &Context) -> Result<&dyn Service, ApiError> {
    Ok(ctx.service::<Arc<dyn Service>>()?.as_ref())
}

// Staff and delegated credentials carry an account ID. Only the session of a
// linked player is local with a credential and a generation of its own.
fn player(principal: &Principal) -> Option<PlayerRef> {
    if principal.kind() != PrincipalKind::Local {
        return None;
    }
    principal.credential()?;
    principal.generation()?;
    principal.id.parse().ok()
}

/// The player that an operation is about, as its description says.
pub(super) fn affected(operation: &Operation, input: &Value) -> Option<PlayerRef> {
    let name = operation.about.as_ref()?.player.as_ref()?;
    input.get(name)?.as_str()?.parse().ok()
}

fn prepare(
    ctx: &Context,
    call: PartCall<'_>,
    input: &Value,
    id: String,
) -> Result<Box<dyn PreparedDelivery>, ApiError> {
    let now = Timestamp::now().into_jiff().as_millisecond();
    host(ctx)?.prepare(&DeliveryRequest {
        network: call.network,
        generation: call.active.generation(),
        consumer: call.name.to_owned(),
        trigger: Trigger {
            id,
            kind: call.name.to_owned(),
            version: call.operation.version,
            source: "atoll.operations".into(),
            occurred_at: u64::try_from(now).map_err(|_| unavailable())?,
            body: json!({}),
            proof: None,
        },
        caller: player(&ctx.principal)
            .map_or_else(|| Caller::Staff(ctx.principal.id.clone()), Caller::Player),
        // The host finds the player and the entry that the arguments name,
        // in the same snapshot as the records.
        subject: None,
        pins: None,
        arguments: input.clone(),
    })
}

fn review(job: &dyn PreparedDelivery, call: PartCall<'_>, input: &Value) -> Preview {
    let player = affected(call.operation, input);
    Preview {
        observed: job.observed(),
        impact: Impact {
            // The audit log finds everything about one person by this name.
            resources: player.iter().map(PlayerRef::to_string).collect(),
            changes: json!({"effects": job.effects(), "result": job.output()}),
            ..Impact::default()
        },
    }
}

impl PartRuntime for NetworkParts {
    fn read(
        &self,
        ctx: &Context,
        call: PartCall<'_>,
        input: &Value,
        _: View<'_>,
    ) -> Result<Value, ApiError> {
        let job = prepare(ctx, call, input, OperationId::generate().to_string())?;
        Ok(job.output().clone())
    }

    fn prepare(
        &self,
        ctx: &Context,
        call: PartCall<'_>,
        input: &Value,
    ) -> Result<Context, ApiError> {
        // Clients choose their retry IDs. One caller's choice must not meet
        // the receipt of another.
        let caller = (&ctx.principal.id, &ctx.principal.scope, ctx.request_id);
        let id = BlobId::digest(&serde_json::to_vec(&caller).map_err(atoll_store::Error::from)?);
        let job = prepare(ctx, call, input, id.to_string())?;
        let work = Mutex::new(Work::Prepared(job));
        Ok(ctx.clone().with_service::<Staged>(work))
    }

    fn preview(
        &self,
        ctx: &Context,
        call: PartCall<'_>,
        input: &Value,
        tx: View<'_>,
    ) -> Result<Preview, ApiError> {
        if tx.writer().is_none() {
            let job = prepare(ctx, call, input, OperationId::generate().to_string())?;
            return Ok(review(job.as_ref(), call, input));
        }
        let staged = ctx.service::<Staged>()?.lock().map_err(|_| unavailable())?;
        match &*staged {
            Work::Prepared(job) => Ok(review(job.as_ref(), call, input)),
            Work::Settled(..) => Err(unavailable()),
        }
    }

    fn apply(
        &self,
        ctx: &Context,
        call: PartCall<'_>,
        input: &Value,
        tx: &mut WriteTx,
    ) -> Result<Value, ApiError> {
        let mut staged = ctx.service::<Staged>()?.lock().map_err(|_| unavailable())?;
        let done = Work::Settled(None, vec![]);
        let Work::Prepared(job) = std::mem::replace(&mut *staged, done) else {
            return Err(unavailable());
        };
        let answer = job.commit(tx)?;
        *staged = Work::Settled(affected(call.operation, input), answer.messages);
        Ok(answer.output)
    }

    fn committed(&self, ctx: &Context) {
        if let Ok(host) = host(ctx)
            && let Ok(staged) = ctx.service::<Staged>()
            && let Ok(staged) = staged.lock()
            && let Work::Settled(Some(player), messages) = &*staged
        {
            host.tell(*player, messages);
        }
    }
}

#[cfg(test)]
mod tests;
