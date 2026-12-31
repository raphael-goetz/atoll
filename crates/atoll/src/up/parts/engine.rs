//! Preparation owns no writer. The read transaction remains open across
//! nested calls so even keys selected by an earlier result are frozen.
use atoll_auth::AuditLog;
use atoll_control::settlement::ledger::Approval;
use atoll_control::settlement::publication::History;
use atoll_control::settlement::{Answer, DeliveryRequest, Pins, PreparedDelivery, receipts};
use atoll_ops::{
    AuditSink, Context, PrincipalKind, Risk,
    audit::{AuditMetadata, AuditRow, Outcome},
};
use atoll_part::{ActiveSet, Kind};
use atoll_store::{Result, Storage, Store, WriteTx};
use atoll_types::{ApiError, ErrorCode, OperationId, Timestamp};
use serde_json::{Value, json};

use super::{
    Access, Host, Reads, Turn, about, access, denied,
    effects::{self, Effects, Settling},
    guest_error, invalid,
    reads::{Inputs, Releases},
    recipe, unavailable,
};

struct Prepared {
    store: Store,
    context: Context,
    active: ActiveSet,
    access: Access,
    request: DeliveryRequest,
    reads: Reads,
    effects: Effects,
    output: Value,
    operation: bool,
    read_only: bool,
    replay: bool,
}

impl Prepared {
    fn check(&self, tx: &WriteTx) -> Result<()> {
        self.access.check(
            &self.context,
            tx,
            self.request.network,
            self.request.generation,
        )?;
        // The player can be erased, and a new version can be published or
        // started by a click, while the component runs.
        if self.operation {
            let now = about::resolve(&self.store, tx, &self.active, &self.request)?;
            if now.subject != self.request.subject || now.pins != self.request.pins {
                return Err(ApiError::new(
                    ErrorCode::Conflict,
                    "This entry has another version for the player now. Look at it again",
                )
                .into());
            }
        }
        Ok(())
    }

    fn evaluate(&mut self, inputs: &Inputs<'_>, host: &Host, turn: Turn) -> Result<Value> {
        let active = inputs.active;
        let request = inputs.request;
        let (owner, item) = active.contribution(&request.consumer).ok_or_else(invalid)?;
        let operation = owner.documents.operations.get(&item.id);
        let mut budget = None;
        let mut invoke = |uses: &str, args: Value| -> Result<Value> {
            if uses == "atoll.notify" {
                if request.subject.is_none() {
                    return Err(denied());
                }
                self.effects.notify(
                    owner,
                    args["message"].as_str().ok_or_else(invalid)?,
                    &json!({}),
                )?;
                return Ok(json!({}));
            }
            if active
                .contribution(uses)
                .is_some_and(|(_, item)| matches!(item.kind, Kind::Fact {}))
            {
                let value = self
                    .reads
                    .fact(inputs.tx, active, request.network, uses, &args)?;
                return Ok(json!({"value":value}));
            }
            let (provider, service, _) = access::function(active, uses)?;
            // A shared dependency must not evade its own admission limit by
            // being called from recipes belonging to several other parts.
            let _dependency = (provider.manifest.id != owner.manifest.id)
                .then(|| host.gate.step(&provider.manifest.id, turn))
                .transpose()?;
            let (delivery, handles) = inputs.load(&mut self.reads, uses, &args)?;
            let bytes = provider.file(&service.file).map_err(|_| unavailable())?;
            let sandbox = host.sandbox()?;
            let proposal = budget
                .get_or_insert_with(|| sandbox.recipe())
                .handle(&bytes, &delivery)
                .map_err(guest_error)?;
            self.effects
                .accept(inputs, &self.reads, uses, &delivery, handles, proposal)
        };
        if let Some(op) = operation {
            let output = invoke(&op.uses, request.arguments.clone())?;
            effects::validate(&op.output, &output)?;
            Ok(output)
        } else {
            recipe::run(
                active,
                &request.consumer,
                recipe::arguments(active, request)?,
                invoke,
            )
        }
    }
}

impl Host {
    pub(super) fn prepare_in(
        &self,
        active: &ActiveSet,
        request: &DeliveryRequest,
    ) -> Result<Box<dyn PreparedDelivery>> {
        let turn = Turn::of(&request.caller);
        self.prepare_after(active, request, &History::default(), turn)
    }

    pub(super) fn prepare_after(
        &self,
        active: &ActiveSet,
        request: &DeliveryRequest,
        history: &History,
        turn: Turn,
    ) -> Result<Box<dyn PreparedDelivery>> {
        if request.network != self.network
            || request.generation != active.generation()
            || request.trigger.id.is_empty()
            || request.trigger.id.len() > 256
            || !request.arguments.is_object()
        {
            return Err(denied());
        }
        let (owner, _) = active.contribution(&request.consumer).ok_or_else(invalid)?;
        let _permit = self.gate.enter(&owner.manifest.id, turn)?;
        let mut kept = None;
        let prepared = self.prepare_version(active, request, history, turn, &mut kept);
        let Some(pins) = kept else {
            return prepared;
        };
        // A saved record comes before the version that the player started and
        // the one of today, as it does for an operation. Otherwise a record
        // of the entry alone, such as the stock of a shop, would be out of
        // reach after the next publication. Start again, so that every step
        // sees this version. Records of two versions still do not go together.
        let request = DeliveryRequest {
            pins: Some(pins),
            ..request.clone()
        };
        self.prepare_version(active, &request, history, turn, &mut None)
    }

    fn prepare_version(
        &self,
        active: &ActiveSet,
        request: &DeliveryRequest,
        history: &History,
        turn: Turn,
        kept: &mut Option<Pins>,
    ) -> Result<Box<dyn PreparedDelivery>> {
        let (owner, item) = active.contribution(&request.consumer).ok_or_else(invalid)?;
        let operation = owner.documents.operations.get(&item.id);
        let read_only = operation.is_some_and(|op| op.risk == Risk::Read);
        let mut plan = Prepared {
            store: self.store.clone(),
            context: self.context.clone(),
            active: active.clone(),
            access: Access::resolve(active, request)?,
            request: request.clone(),
            reads: Reads::default(),
            effects: Effects::after(history),
            output: Value::Null,
            operation: matches!(item.kind, Kind::Operation {}),
            read_only,
            replay: false,
        };
        // Installer authority can change without a new parts generation.
        // Check before disclosing private state and again at acceptance.
        self.store.preview_write(|tx| plan.check(tx))?;
        if let Some(op) = operation {
            effects::validate(&op.input, &request.arguments)?;
        }
        let evaluated = self.store.read(|tx| {
            let inputs = Inputs {
                store: &self.store,
                tx,
                request,
                active,
                releases: &Releases::default(),
            };
            if !read_only && let Some(answer) = receipts::replay(tx, request)? {
                plan.output = answer.output;
                plan.replay = true;
            } else {
                plan.output = plan.evaluate(&inputs, self, turn)?;
            }
            Ok(())
        });
        *kept = plan.reads.kept.take();
        evaluated?;
        if read_only && !plan.effects.empty() {
            return Err(denied());
        }
        // The registry can display a write preview without committing it.
        // Recheck before releasing that output too. Erasure may have
        // removed the saved answer while this snapshot was open.
        if plan.operation {
            self.store.preview_write(|tx| {
                plan.check(tx)?;
                if plan.replay && receipts::replay(tx, request)?.is_none() {
                    return Err(denied());
                }
                plan.reads.check(tx, self.network)
            })?;
        }
        Ok(Box::new(plan))
    }
}

impl PreparedDelivery for Prepared {
    fn output(&self) -> &Value {
        &self.output
    }

    fn effects(&self) -> Value {
        self.effects.describe()
    }

    fn observed(&self) -> Value {
        json!([self.request.pins, self.reads.observed()])
    }

    fn commit(self: Box<Self>, tx: &mut WriteTx) -> Result<Answer> {
        self.accept(tx, None)
    }

    fn commit_confirmed(self: Box<Self>, tx: &mut WriteTx, approval: &Approval) -> Result<Answer> {
        if self.read_only || !approval.belongs_to(self.request.network, &self.request.caller) {
            return Err(denied());
        }
        self.accept(tx, Some(approval))
    }
}

impl Prepared {
    fn accept(self, tx: &mut WriteTx, approval: Option<&Approval>) -> Result<Answer> {
        self.check(tx)?;
        let request = &self.request;
        if !self.read_only
            && let Some(answer) = receipts::replay(tx, request)?
        {
            return Ok(answer);
        }
        if self.replay {
            return Err(denied());
        }
        self.reads.check(tx, request.network)?;
        if self.read_only {
            return Ok(Answer {
                output: self.output,
                messages: vec![],
                movements: vec![],
            });
        }
        let now = Timestamp::now();
        let settling = Settling {
            context: &self.context,
            active: &self.active,
            request,
            reads: &self.reads,
            approval,
        };
        let answer = self.effects.apply(tx, &settling, self.output, now)?;
        receipts::save(tx, request, &answer, now)?;
        // The registry records an operation itself, with its real caller.
        if self.operation {
            return Ok(answer);
        }
        AuditLog.access(
            tx,
            AuditRow {
                actor: "local".into(),
                kind: PrincipalKind::Local,
                delegation: None,
                operation: "part.deliver".into(),
                scope: format!("network:{}", request.network),
                target: request.consumer.clone(),
                request_id: OperationId::generate(),
                timestamp: now,
                outcome: Outcome::Success,
                metadata: AuditMetadata {
                    risk: Some(Risk::Write),
                    ..Default::default()
                },
            },
        )?;
        Ok(answer)
    }
}
