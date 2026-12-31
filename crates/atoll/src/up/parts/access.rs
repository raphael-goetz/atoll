//! Resolve rights from the checked installation before opening a guest.
use super::{denied, invalid, recipe};
use atoll_control::settlement::{Caller, DeliveryRequest};
use atoll_ops::Context;
use atoll_part::{ActivePart, ActiveSet, Contribution, Function, Kind, catalogue};
use atoll_store::{ReadTransaction, Result, WriteTx, parts::SETS};
use atoll_types::{ApiError, ErrorCode, NetworkId};
use std::collections::BTreeSet;

pub(super) fn function<'a>(
    active: &'a ActiveSet,
    uses: &str,
) -> Result<(&'a ActivePart, &'a Contribution, &'a Function)> {
    let (id, name) = uses.rsplit_once('.').ok_or_else(invalid)?;
    let (owner, service) = active.contribution(id).ok_or_else(invalid)?;
    let Kind::Service { functions, .. } = &service.kind else {
        return Err(invalid());
    };
    Ok((owner, service, functions.get(name).ok_or_else(invalid)?))
}

#[derive(Default)]
pub(super) struct Access(BTreeSet<(String, String)>);

impl Access {
    pub(super) fn require(&mut self, owner: &ActivePart, right: &str) -> Result<()> {
        if !owner.grants.contains(right) {
            return Err(denied());
        }
        self.0.insert((owner.manifest.id.clone(), right.to_owned()));
        Ok(())
    }

    pub(super) fn check(
        &self,
        context: &Context,
        tx: &WriteTx,
        network: NetworkId,
        generation: u64,
    ) -> Result<()> {
        if tx
            .get(SETS, &network)?
            .is_none_or(|r| r.value.generation != generation)
        {
            return Err(ApiError::new(ErrorCode::Conflict, "The installed parts changed").into());
        }
        for (part, right) in &self.0 {
            atoll_ops::parts::authorize(context, tx, network, generation, part, right)?;
        }
        Ok(())
    }

    fn fact(&mut self, active: &ActiveSet, owner: &ActivePart, id: &str) -> Result<()> {
        let (provider, _) = active.contribution(id).ok_or_else(invalid)?;
        let fact = provider.documents.facts.get(id).ok_or_else(invalid)?;
        self.require(owner, &fact.right)?;
        self.require(provider, &fact.right)
    }

    pub(super) fn resolve(active: &ActiveSet, request: &DeliveryRequest) -> Result<Self> {
        let (owner, item) = active.contribution(&request.consumer).ok_or_else(invalid)?;
        let mut access = Self::default();
        let host = catalogue().map_err(|_| invalid())?;
        let steps = match &item.kind {
            Kind::Recipe {} => {
                let on = owner
                    .documents
                    .recipes
                    .get(&item.id)
                    .and_then(|r| r.on.as_ref())
                    .ok_or_else(invalid)?;
                if on.event != request.trigger.kind || on.version != request.trigger.version {
                    return Err(denied());
                }
                if let Some(event) = host.get(&on.event) {
                    if event.version != on.version {
                        return Err(invalid());
                    }
                    access.require(owner, event.right.as_deref().ok_or_else(denied)?)?;
                } else {
                    let (provider, event) = active.contribution(&on.event).ok_or_else(invalid)?;
                    let Kind::Event { right } = &event.kind else {
                        return Err(invalid());
                    };
                    if provider.manifest.id != request.trigger.source {
                        return Err(denied());
                    }
                    access.require(owner, right)?;
                }
                recipe::steps(active, &item.id)?
            }
            Kind::Operation {} => {
                let op = owner
                    .documents
                    .operations
                    .get(&item.id)
                    .ok_or_else(invalid)?;
                if request.trigger.kind != item.id
                    || request.trigger.version != op.version
                    || request.trigger.proof.is_some()
                {
                    return Err(denied());
                }
                access.require(owner, &op.right)?;
                vec![op.uses.clone()]
            }
            Kind::List { .. } => {
                let list = owner.documents.lists.get(&item.id).ok_or_else(invalid)?;
                if request.trigger.kind != item.id
                    || request.trigger.proof.is_some()
                    || !matches!(request.caller, Caller::Player(_))
                {
                    return Err(denied());
                }
                vec![list.uses.clone()]
            }
            _ => return Err(invalid()),
        };
        for step in steps {
            if step == "atoll.notify" {
                access.require(owner, "messages.send")?;
            } else if active
                .contribution(&step)
                .is_some_and(|(_, item)| matches!(item.kind, Kind::Fact {}))
            {
                access.fact(active, owner, &step)?;
            } else {
                let (provider, service, f) = function(active, &step)?;
                if request.pins.is_some()
                    && matches!(&service.kind, Kind::Service { definitions, .. } if !definitions.is_empty())
                {
                    access.require(provider, "content.read")?;
                }
                for usage in f.facts.values() {
                    access.fact(active, provider, &usage.fact)?;
                }
                for effect in &f.effects {
                    if let Some(right) = &host.get(effect).ok_or_else(invalid)?.right {
                        access.require(provider, right)?;
                    }
                }
                if !f.accounts.is_empty() {
                    access.require(provider, "money.move")?;
                }
            }
        }
        Ok(access)
    }
}
