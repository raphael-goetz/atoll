//! Convert guest proposals into host-owned changes. Resolve handles here,
//! while they still belong to exactly one invocation, never in the writer.
use std::collections::{BTreeMap, BTreeSet};

use atoll_control::settlement::publication::History;
pub(super) use atoll_control::settlement::publication::{PUBLISHED, Published};
use atoll_control::settlement::{Answer, DeliveryRequest, clock, ledger, records::State};
use atoll_game_host::service as wit;
use atoll_kraken::{
    Kraken, Schema,
    builtin::{REWARD, Reward},
};
use atoll_ops::Context;
use atoll_part::{ActivePart, ActiveSet, Kind, list::placeholders};
use atoll_proxy::Words;
use atoll_store::{Result, WriteTransaction, WriteTx};
use atoll_types::Timestamp;
use serde_json::{Value, json};

use super::{
    access, denied, invalid, list,
    reads::{Handles, Inputs, Reads},
};

// One budget per actual provider, even across nested and replaced steps.
const MONEY_LIMIT: u64 = 10_000;
/// Longest message to a player, in characters.
const LONGEST: usize = 400;

struct Edit {
    state: State,
    index: usize,
    value: Option<Value>,
}

enum Action {
    Pay {
        enrolment: String,
        slot: String,
        player: String,
        reward: Reward,
    },
    Transfer {
        name: String,
        from: ledger::Account,
        to: ledger::Account,
        amount: u64,
    },
    Reverse(wit::Reversal),
    Wake(wit::Wake),
    Publish {
        history: History,
        kind: String,
        body: Value,
    },
}

/// What the writer needs besides the proposal itself.
pub(super) struct Settling<'a> {
    pub context: &'a Context,
    pub active: &'a ActiveSet,
    pub request: &'a DeliveryRequest,
    pub reads: &'a Reads,
    pub approval: Option<&'a ledger::Approval>,
}

#[derive(Default)]
pub(super) struct Effects {
    history: History,
    edited: BTreeSet<String>,
    edits: Vec<Edit>,
    actions: Vec<(String, Action)>,
    messages: Vec<String>,
}

pub(super) fn validate(schema: &Value, value: &Value) -> Result<()> {
    Schema::new("service.value", 1, schema.clone())
        .validate_shape(value)
        .map_err(|_| invalid())
}

/// Read a message of [Effects::notify] in every language of the part. Never
/// render a player key, a command or a component supplied as a notification.
/// What the guest said comes only where the message has a place for it.
pub(super) fn message(owner: &ActivePart, saved: &str) -> Result<Words> {
    let (id, values) = saved.split_once(' ').unwrap_or((saved, "null"));
    let values: Value = serde_json::from_str(values)?;
    let mut sentences = BTreeMap::new();
    for (language, texts) in list::messages(owner)? {
        if let Some(text) = texts.get(id) {
            let text = list::clean(&list::fill(text, &values)?, LONGEST);
            sentences.insert(language, text);
        }
    }
    if sentences.is_empty() {
        return Err(denied());
    }
    Ok(sentences.into())
}

/// The numbers and texts of an answer that a declared message has a place
/// for, and nothing else of it.
fn wanted(owner: &ActivePart, id: &str, answer: &Value) -> Result<Value> {
    let mut wanted = json!({});
    let mut known = false;
    for (_, texts) in list::messages(owner)? {
        let Some(text) = texts.get(id) else { continue };
        known = true;
        for name in placeholders(text).ok_or_else(invalid)? {
            wanted[name] = match &answer[name] {
                Value::String(text) => json!(list::clean(text, list::LINE)),
                Value::Number(number) => json!(number),
                _ => return Err(invalid()),
            };
        }
    }
    known.then_some(wanted).ok_or_else(denied)
}

impl Effects {
    pub(super) fn after(history: &History) -> Self {
        Self {
            history: history.clone(),
            ..Default::default()
        }
    }

    pub(super) fn empty(&self) -> bool {
        self.edits.is_empty() && self.actions.is_empty() && self.messages.is_empty()
    }

    /// Say what the proposal does in the words of the manifest, with its
    /// amounts and the part behind each effect. Leave out every name, key and
    /// text of the guest. A player is only called that.
    pub(super) fn describe(&self) -> Value {
        let holder = |account: &ledger::Account| match account.owner {
            ledger::Owner::Player(_) => "player",
            ledger::Owner::Record(_) => "part",
        };
        let records = self.edits.iter().map(|edit| {
            json!({
                "effect": "atoll.change",
                "state": edit.state.id(),
                "removed": edit.value.is_none(),
            })
        });
        let actions = self.actions.iter().map(|(part, action)| match action {
            Action::Pay { slot, reward, .. } => json!({
                "effect": "atoll.pay", "part": part, "to": "player",
                "slot": slot, "reward": reward,
            }),
            Action::Transfer {
                from, to, amount, ..
            } => json!({
                "effect": "atoll.transfer", "part": part,
                "from": holder(from), "to": holder(to),
                "currency": from.currency, "amount": amount,
            }),
            Action::Reverse(_) => json!({"effect": "atoll.reverse", "part": part}),
            Action::Wake(_) => json!({"effect": "atoll.wake", "part": part}),
            Action::Publish { kind, .. } => {
                json!({"effect": "atoll.publish", "part": part, "event": kind})
            }
        });
        let messages = self
            .messages
            .iter()
            // Without the values, which can be a text of the guest.
            .filter_map(|key| key.split(' ').next())
            .map(|key| json!({"effect": "atoll.notify", "message": key}));
        records.chain(actions).chain(messages).collect()
    }

    /// Keep a message with the values that it shows. The language is only
    /// known where the player is.
    pub(super) fn notify(&mut self, owner: &ActivePart, id: &str, values: &Value) -> Result<()> {
        if self.messages.len() >= 64 {
            return Err(invalid());
        }
        let values = wanted(owner, id, values)?;
        let mut message = format!("{}:{id}", owner.manifest.id);
        if values != json!({}) {
            message = format!("{message} {values}");
        }
        self.messages.push(message);
        Ok(())
    }

    pub(super) fn accept(
        &mut self,
        inputs: &Inputs<'_>,
        reads: &Reads,
        uses: &str,
        delivery: &wit::Delivery,
        handles: Handles,
        proposal: wit::Proposal,
    ) -> Result<Value> {
        let (owner, _, function) = access::function(inputs.active, uses)?;
        let output: Value = serde_json::from_str(&proposal.output)?;
        let permitted = |name: &str| {
            if function.effects.contains(name) {
                Ok(())
            } else {
                Err(denied())
            }
        };
        for change in proposal.changes {
            permitted("atoll.change")?;
            let (decl, index) = handles.exact.get(&change.handle).ok_or_else(denied)?;
            let row = &reads.rows[*index];
            if row.version != change.expected || !self.edited.insert(row.identity()) {
                return Err(invalid());
            }
            let read = function.reads.get(&change.handle).ok_or_else(denied)?;
            let schema = owner
                .documents
                .definitions
                .get(&read.state)
                .ok_or_else(invalid)?;
            let value = change
                .value
                .as_deref()
                .map(serde_json::from_str::<Value>)
                .transpose()?;
            let mut state = decl.clone();
            if let Some(value) = &value {
                validate(&schema.json_schema, value)?;
                if row.value.is_none() {
                    state = state.paced(inputs.pace()?);
                }
            }
            self.edits.push(Edit {
                state,
                index: *index,
                value,
            });
        }
        for effect in proposal.effects {
            let action = match effect {
                wit::Effect::Notify(key) => {
                    permitted("atoll.notify")?;
                    if inputs.request.subject.is_none() {
                        return Err(denied());
                    }
                    self.notify(owner, &key, &output)?;
                    continue;
                }
                wit::Effect::Pay(payment) => {
                    permitted("atoll.pay")?;
                    payment_action(inputs, reads, &handles, delivery, payment)?
                }
                wit::Effect::Transfer(order) => {
                    permitted("atoll.transfer")?;
                    let account =
                        |name: &str| handles.accounts.get(name).cloned().ok_or_else(denied);
                    Action::Transfer {
                        name: order.name,
                        from: account(&order.from)?,
                        to: account(&order.to)?,
                        amount: order.amount,
                    }
                }
                wit::Effect::Reverse(reversal) => {
                    permitted("atoll.reverse")?;
                    Action::Reverse(reversal)
                }
                wit::Effect::Wake(wake) => {
                    permitted("atoll.wake")?;
                    Action::Wake(wake)
                }
                wit::Effect::Publish(event) => {
                    permitted("atoll.publish")?;
                    let (_, item) = owner
                        .manifest
                        .provide
                        .iter()
                        .find(|(_, item)| item.id == event.kind)
                        .ok_or_else(denied)?;
                    let schema = owner
                        .documents
                        .definitions
                        .get(&event.kind)
                        .ok_or_else(denied)?;
                    if !matches!(item.kind, Kind::Event { .. }) || schema.version != event.version {
                        return Err(denied());
                    }
                    let body: Value = serde_json::from_str(&event.body)?;
                    validate(&schema.json_schema, &body)?;
                    Action::Publish {
                        history: self.history.including(&event.kind)?,
                        kind: event.kind,
                        body,
                    }
                }
                // A request cannot subvert the operation's own plan or
                // confirmation. It needs a registry adapter to accept it.
                wit::Effect::Request(_) => return Err(denied()),
            };
            self.actions.push((owner.manifest.id.clone(), action));
        }
        Ok(output)
    }

    pub(super) fn apply(
        self,
        tx: &mut WriteTx,
        settling: &Settling<'_>,
        output: Value,
        now: Timestamp,
    ) -> Result<Answer> {
        let Settling {
            context,
            active,
            request,
            reads,
            approval,
        } = *settling;
        let network = request.network;
        if approval.is_some() && !self.actions.iter().any(|(_, action)| {
            matches!(action, Action::Transfer { from, .. } if matches!(from.owner, ledger::Owner::Player(_)))
        }) {
            return Err(denied());
        }
        let ms = u64::try_from(now.into_jiff().as_millisecond()).map_err(|_| invalid())?;
        for edit in self.edits {
            edit.state.change(
                tx,
                &reads.rows[edit.index],
                edit.value,
                request.pins.as_ref(),
                now,
            )?;
        }
        let mut ledgers = BTreeMap::new();
        let mut movements = Vec::new();
        for (part, action) in &self.actions {
            let ledger = ledgers
                .entry(part)
                .or_insert_with(|| ledger::Ledger::new(network, part, MONEY_LIMIT, ms));
            match action {
                Action::Pay {
                    enrolment,
                    slot,
                    player,
                    reward,
                } => movements.extend(ledger.pay(tx, enrolment, slot, player, reward)?),
                // A guest cannot grant itself permission to debit a player.
                // Check the trusted order at the actual settlement time.
                Action::Transfer {
                    name,
                    from,
                    to,
                    amount,
                } => movements.push(ledger.transfer(tx, name, from, to, *amount, approval)?),
                Action::Reverse(r) => movements.push(ledger.reverse(tx, &r.name, &r.receipt)?),
                Action::Wake(w) => clock::set_with_pins(
                    tx,
                    network,
                    part,
                    &w.name,
                    w.at,
                    &w.body,
                    request.pins.as_ref(),
                )?,
                Action::Publish {
                    history,
                    kind,
                    body,
                } => {
                    // One occurrence, two readers. Listeners outside get the
                    // public record. Recipes also need the cycle guard.
                    let public = atoll_ops::publish_event(
                        context,
                        tx,
                        network,
                        active,
                        part,
                        kind,
                        body.clone(),
                    )?;
                    tx.append(
                        PUBLISHED,
                        Published {
                            network,
                            consumer: request.consumer.clone(),
                            history: history.clone(),
                            source: part.clone(),
                            id: public.envelope.id,
                            occurred_at: ms,
                            kind: kind.clone(),
                            version: public.version,
                            body: public.body,
                        },
                    )?;
                }
            }
        }
        Ok(Answer {
            output,
            messages: self.messages,
            movements,
        })
    }
}

fn payment_action(
    inputs: &Inputs<'_>,
    reads: &Reads,
    handles: &Handles,
    delivery: &wit::Delivery,
    payment: wit::Payment,
) -> Result<Action> {
    let request = inputs.request;
    let pins = request.pins.as_ref().ok_or_else(denied)?;
    let player = request.subject.ok_or_else(denied)?.to_string();
    if payment.enrolment.is_empty() || payment.slot.trim().is_empty() || payment.slot.len() > 96 {
        return Err(denied());
    }
    // An enrolment is payable only after it exists, for its original player
    // and entry. A page, new key or another step's handle grants nothing.
    let mut enrolled = false;
    for (alias, (_, index)) in &handles.exact {
        let row = &reads.rows[*index];
        if row.enrolment != payment.enrolment || row.pins.as_ref() != Some(pins) {
            continue;
        }
        let snapshot = delivery
            .state
            .iter()
            .find(|s| s.handle == *alias)
            .ok_or_else(denied)?;
        let (_, item) = inputs
            .active
            .contribution(&snapshot.kind)
            .ok_or_else(denied)?;
        let Kind::State { key, .. } = &item.kind else {
            return Err(denied());
        };
        enrolled = key
            .iter()
            .any(|k| k.kind == atoll_part::KeyKind::Player && row.key[&k.name] == player);
        if enrolled {
            break;
        }
    }
    if !enrolled {
        return Err(denied());
    }
    let cms = Kraken::new(inputs.store.clone(), request.network);
    let release = cms.release(pins.release)?;
    let root = release
        .content
        .get(&pins.root.id)
        .filter(|r| r.revision == pins.root.revision && r.schema == pins.family)
        .ok_or_else(denied)?;
    // The permanent reference on the reviewed entry is the slot. A service
    // with one reward can label it locally but cannot mint a second slot by
    // changing that label. Multiple edges require the exact declared path.
    let slots: Vec<_> = root
        .dependencies
        .iter()
        .filter(|edge| edge.schema == REWARD)
        .collect();
    let slot = match slots.as_slice() {
        [only] => *only,
        _ => slots
            .into_iter()
            .find(|edge| edge.path == payment.slot)
            .ok_or_else(denied)?,
    };
    if slot.id.to_string() != payment.reward {
        return Err(denied());
    }
    let def = delivery
        .definitions
        .iter()
        .find(|d| d.kind == REWARD && d.id == payment.reward)
        .ok_or_else(denied)?;
    Ok(Action::Pay {
        enrolment: payment.enrolment,
        slot: slot.path.clone(),
        player,
        reward: serde_json::from_str(&def.value)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reviewer_reads_who_pays_whom_without_the_name_of_a_player() {
        let account = |owner| ledger::Account {
            owner,
            currency: "demo:coins".into(),
        };
        let player = "opaque-player".to_owned();
        let reward = json!({"grants":[{"kind":"currency","currency":"demo:coins","amount":50}]});
        let pay = Action::Pay {
            enrolment: "opaque-entry".into(),
            slot: "/reward".into(),
            player: player.clone(),
            reward: serde_json::from_value(reward.clone()).unwrap(),
        };
        let buy = Action::Transfer {
            name: "opaque-order".into(),
            from: account(ledger::Owner::Player(player)),
            to: account(ledger::Owner::Record("opaque-pot".into())),
            amount: 7,
        };
        let effects = Effects {
            actions: vec![("demo.quests".into(), pay), ("demo.shop".into(), buy)],
            messages: vec!["demo.shop:thanks".into()],
            ..Default::default()
        };
        assert_eq!(
            effects.describe(),
            json!([
                {"effect":"atoll.pay","part":"demo.quests","to":"player","slot":"/reward","reward":reward},
                {"effect":"atoll.transfer","part":"demo.shop","from":"player","to":"part",
                 "currency":"demo:coins","amount":7},
                {"effect":"atoll.notify","message":"demo.shop:thanks"}
            ])
        );
    }
}
