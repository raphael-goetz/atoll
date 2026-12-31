//! All steps borrow the same redb snapshot. Keep every guard for commit.
use super::{denied, invalid};
use atoll_control::settlement::{
    Caller, DeliveryRequest, Pins, ledger,
    records::{Page, Row, State, Tally},
};
use atoll_game_host::service as wit;
use atoll_kraken::{
    Kraken, ReleaseManifest,
    builtin::{Reward, RewardGrant},
    distribution::{ConsumerKind, Grant},
};
use atoll_part::{
    ActivePart, ActiveSet, Contribution, FactUse, Function, KeyKind, Kind, Pace, followed,
};
use atoll_store::{ReadTransaction, Result, Snapshot, Store};
use atoll_types::{NetworkId, ReleaseId, players::PlayerRef};
use serde_json::{Value, json};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

#[derive(Default)]
pub(super) struct Reads {
    pub rows: Vec<Row>,
    pages: Vec<Page>,
    tallies: Vec<Tally>,
    balances: BTreeMap<ledger::Account, ledger::Balance>,
    /// The version of the entry that a saved record keeps, when the request
    /// asked for another one. Nothing can be read with that request.
    pub kept: Option<Pins>,
}

impl Reads {
    /// What [Self::check] compares, for the digest of a plan.
    pub(super) fn observed(&self) -> Value {
        let rows: Vec<_> = self
            .rows
            .iter()
            .map(|row| (row.identity(), row.version))
            .collect();
        let pages: Vec<_> = self.pages.iter().map(Page::observed).collect();
        let balances: Vec<_> = self
            .balances
            .iter()
            .map(|(account, balance)| (account, balance.version))
            .collect();
        let tallies: Vec<_> = self.tallies.iter().map(Tally::observed).collect();
        json!([rows, pages, balances, tallies])
    }

    pub(super) fn check(&self, tx: &impl ReadTransaction, network: NetworkId) -> Result<()> {
        for row in &self.rows {
            row.recheck(tx)?;
        }
        for page in &self.pages {
            page.recheck(tx)?;
        }
        for tally in &self.tallies {
            tally.recheck(tx)?;
        }
        for (account, expected) in &self.balances {
            let actual = ledger::balance(tx, network, account)?;
            if *expected != actual {
                return Err(atoll_store::Error::Conflict {
                    expected: expected.version,
                    actual: actual.version,
                });
            }
        }
        Ok(())
    }

    pub(super) fn fact(
        &mut self,
        tx: &impl ReadTransaction,
        active: &ActiveSet,
        network: NetworkId,
        name: &str,
        key: &Value,
    ) -> Result<Value> {
        let (owner, _) = active.contribution(name).ok_or_else(invalid)?;
        let fact = owner.documents.facts.get(name).ok_or_else(invalid)?;
        let (state, item, _) = declaration(owner, network, &fact.state)?;
        if let (Kind::State { key: columns, .. }, Some(fields)) = (&item.kind, key.as_object())
            && fields.len() < columns.len()
        {
            // The checker lets a part leave out the entry and nothing else.
            let player = fields.values().next().cloned().ok_or_else(invalid)?;
            let equals = fact.equals.as_ref().ok_or_else(invalid)?;
            let player = serde_json::from_value(player)?;
            let tally = state.tally(tx, player, &fact.field, equals)?;
            let count = tally.count;
            self.tallies.push(tally);
            return Ok(json!(count));
        }
        let row = state.get(tx, key)?;
        let field = row.value.as_ref().and_then(|v| v.pointer(&fact.field));
        let result = match &fact.equals {
            Some(expected) => Value::Bool(field == Some(expected)),
            None => field.cloned().unwrap_or(Value::Null),
        };
        self.rows.push(row);
        Ok(result)
    }
}

pub(super) fn declaration<'a>(
    owner: &'a ActivePart,
    network: NetworkId,
    id: &str,
) -> Result<(State, &'a Contribution, u32)> {
    let (_, item) = owner
        .manifest
        .provide
        .iter()
        .find(|(_, item)| item.id == id)
        .ok_or_else(denied)?;
    let schema = owner.documents.definitions.get(id).ok_or_else(invalid)?;
    let mut state = State::new(network, &owner.manifest.id, item, schema)?;
    // The checker ties such a fact to one type and to a state of this part.
    let mut rhythms = owner.documents.definitions.values();
    let waiting = rhythms.find_map(|definition| {
        let name = definition.rhythm.as_ref()?.keep_while.as_ref()?;
        let facts = &owner.documents.facts;
        facts.get(name).filter(|fact| fact.state == id)
    });
    if let Some(fact) = waiting {
        let holds = fact.equals.clone().unwrap_or(Value::Bool(true));
        state = state.kept_while(fact.field.clone(), holds);
    }
    Ok((state, item, schema.version))
}

pub(super) fn key(
    request: &DeliveryRequest,
    args: &Value,
    bindings: &BTreeMap<String, String>,
) -> Result<Value> {
    let mut key = json!({});
    for (field, source) in bindings {
        key[field] = binding(request, args, source)?;
    }
    Ok(key)
}

fn binding(request: &DeliveryRequest, args: &Value, source: &str) -> Result<Value> {
    Ok(match source {
        "subject" | "event.subject" => json!(request.subject.ok_or_else(denied)?),
        "caller" => match &request.caller {
            Caller::Player(player) => json!(player),
            _ => return Err(denied()),
        },
        "event.entry" | "list.entry" => {
            json!(request.pins.as_ref().ok_or_else(invalid)?.root.id)
        }
        _ => match source.strip_prefix("event.body.") {
            Some(field) => request.trigger.body.get(field),
            None => args.get(source),
        }
        .ok_or_else(invalid)?
        .clone(),
    })
}

/// Manifests of the releases that one recipe or list has asked for. Each of
/// them names the whole content and never changes, so parse it once and not
/// for every step or row.
#[derive(Default)]
pub(super) struct Releases(RefCell<BTreeMap<ReleaseId, Rc<ReleaseManifest>>>);

impl Releases {
    pub(super) fn get(&self, cms: &Kraken, id: ReleaseId) -> Result<Rc<ReleaseManifest>> {
        if let Some(manifest) = self.0.borrow().get(&id) {
            return Ok(manifest.clone());
        }
        let manifest = Rc::new(cms.release(id)?);
        self.0.borrow_mut().insert(id, manifest.clone());
        Ok(manifest)
    }
}

pub(super) struct Inputs<'a> {
    pub store: &'a Store,
    pub tx: &'a Snapshot,
    pub request: &'a DeliveryRequest,
    pub active: &'a ActiveSet,
    pub releases: &'a Releases,
}

#[derive(Default)]
pub(super) struct Handles {
    // Indices into the complete recipe's private read set.
    pub exact: BTreeMap<String, (State, usize)>,
    pub accounts: BTreeMap<String, ledger::Account>,
}

fn snapshot(
    row: &Row,
    alias: &str,
    item: &Contribution,
    schema: u32,
    handle: String,
) -> wit::Snapshot {
    let entry = match &item.kind {
        Kind::State { key, .. } => key
            .iter()
            .find(|c| c.kind == KeyKind::Entry)
            .and_then(|c| row.key[&c.name].as_str())
            .map(str::to_owned),
        _ => None,
    };
    wit::Snapshot {
        handle,
        read: alias.to_owned(),
        key: row.key.to_string(),
        entry,
        enrolment: (!row.enrolment.is_empty()).then(|| row.enrolment.clone()),
        kind: item.id.clone(),
        schema,
        version: row.version,
        value: row.value.as_ref().map(Value::to_string),
    }
}

fn caller(caller: &Caller) -> wit::Caller {
    let (kind, id) = match caller {
        Caller::Player(id) => (wit::CallerKind::Player, id.to_string()),
        Caller::Staff(id) => (wit::CallerKind::Staff, id.clone()),
        Caller::Part(id) => (wit::CallerKind::Part, id.clone()),
        Caller::Clock => (wit::CallerKind::Clock, "atoll.clock".to_owned()),
    };
    wit::Caller { kind, id }
}

fn trigger(request: &DeliveryRequest) -> wit::Event {
    let event = &request.trigger;
    wit::Event {
        id: event.id.clone(),
        kind: event.kind.clone(),
        version: event.version,
        source: event.source.clone(),
        subject: request.subject.map(|id| id.to_string()).unwrap_or_default(),
        occurred_at: event.occurred_at,
        body: event.body.to_string(),
        proof: event.proof.as_ref().map(|p| wit::Evidence {
            kind: p.kind.clone(),
            version: p.version,
            body: p.body.to_string(),
        }),
    }
}

impl Inputs<'_> {
    /// How often the selected version of the entry starts over.
    pub(super) fn pace(&self) -> Result<Pace> {
        let Some(pins) = &self.request.pins else {
            return Ok(Pace::Once);
        };
        let owner = self.active.contribution(&pins.family);
        let definition = owner.and_then(|(owner, _)| owner.documents.definitions.get(&pins.family));
        let Some(rhythm) = definition.and_then(|definition| definition.rhythm.as_ref()) else {
            return Ok(Pace::Once);
        };
        rhythm.pace(&self.entry()?).ok_or_else(invalid)
    }

    /// A fact about the addressed entry, about another one that it refers to,
    /// or about how many entries the player has. Without the reference there
    /// is nothing to say.
    fn fact(&self, reads: &mut Reads, usage: &FactUse, args: &Value) -> Result<Value> {
        let mut bound = json!({});
        for (field, source) in &usage.key {
            bound[field] = match followed(source) {
                None => binding(self.request, args, source)?,
                Some((_, path)) => match self.entry()?.pointer(path) {
                    None | Some(Value::Null) => return Ok(Value::Null),
                    Some(entry) => entry.clone(),
                },
            };
        }
        reads.fact(
            self.tx,
            self.active,
            self.request.network,
            &usage.fact,
            &bound,
        )
    }

    /// The addressed entry, in the version that counts for this player.
    fn entry(&self) -> Result<Value> {
        let pins = self.request.pins.as_ref().ok_or_else(invalid)?;
        let cms = Kraken::new(self.store.clone(), self.request.network);
        let entry = cms.get(pins.root.id, Some(pins.root.revision))?;
        let entry = entry.filter(|entry| entry.schema == pins.family);
        Ok(entry.ok_or_else(denied)?.payload)
    }

    fn definitions(
        &self,
        service: &Contribution,
        pins: Option<&Pins>,
    ) -> Result<Vec<wit::Definition>> {
        let Some(pins) = pins else { return Ok(vec![]) };
        let Kind::Service { definitions, .. } = &service.kind else {
            return Err(invalid());
        };
        if definitions.is_empty() {
            return Ok(vec![]);
        }
        let cms = Kraken::new(self.store.clone(), self.request.network);
        let grant = definitions.iter().fold(
            Grant::new(
                &service.id,
                ConsumerKind::Server,
                crate::up::seed::ENVIRONMENT,
            ),
            |grant, schema| grant.allow_schema(schema),
        );
        let manifest = self.releases.get(&cms, pins.release)?;
        let defs =
            grant.released_definitions(&cms, &manifest, pins.root, &pins.family, &service.kind)?;
        Ok(defs
            .into_iter()
            .map(|d| wit::Definition {
                kind: d.kind,
                id: d.id,
                schema: d.schema,
                revision: d.revision,
                digest: d.digest,
                value: d.value,
            })
            .collect())
    }

    pub(super) fn load(
        &self,
        reads: &mut Reads,
        uses: &str,
        args: &Value,
    ) -> Result<(wit::Delivery, Handles)> {
        let (owner, service, f) = super::access::function(self.active, uses)?;
        let request = self.request;
        let mut handles = Handles::default();
        let mut state = Vec::new();
        let mut next_cursor = None;
        let pins = request.pins.as_ref();
        for (alias, read) in &f.reads {
            let (decl, item, schema) = declaration(owner, request.network, &read.state)?;
            let bound = key(request, args, &read.key)?;
            if let Some(limit) = read.limit {
                let page = decl.page(
                    self.tx,
                    &bound,
                    limit,
                    args.get("cursor").and_then(Value::as_str),
                )?;
                for (n, row) in page.rows.iter().enumerate() {
                    state.push(snapshot(row, alias, item, schema, format!("{alias}/{n}")));
                }
                next_cursor = page.next_cursor.clone();
                reads.pages.push(page);
            } else {
                let row = decl.get(self.tx, &bound)?;
                if let Some(saved) = &row.pins
                    && pins != Some(saved)
                {
                    let same =
                        |pins: &&Pins| pins.root.id == saved.root.id && pins.family == saved.family;
                    reads.kept = pins.filter(same).map(|_| saved.clone());
                    return Err(denied());
                }
                state.push(snapshot(&row, alias, item, schema, alias.clone()));
                handles
                    .exact
                    .insert(alias.clone(), (decl, reads.rows.len()));
                reads.rows.push(row);
            }
            if state.len() > 256 {
                return Err(invalid());
            }
        }
        let definitions = self.definitions(service, pins)?;
        check_cutoffs(f, &definitions, request, args)?;
        let mut facts = Vec::new();
        for (alias, usage) in &f.facts {
            let value = self.fact(reads, usage, args)?;
            facts.push(wit::Fact {
                name: alias.clone(),
                value: value.to_string(),
            });
        }
        let mut accounts = Vec::new();
        if !f.accounts.is_empty() {
            let currency = currency(&definitions)?;
            for (alias, source) in &f.accounts {
                let (owner, display) = if let Some((_, index)) = handles.exact.get(source) {
                    (
                        ledger::Owner::Record(reads.rows[*index].identity()),
                        wit::AccountOwner::RecordHandle(source.clone()),
                    )
                } else {
                    let player: PlayerRef =
                        serde_json::from_value(binding(request, args, source)?)?;
                    if Some(player) != request.subject && request.caller != Caller::Player(player) {
                        return Err(denied());
                    }
                    (
                        ledger::Owner::Player(player.to_string()),
                        wit::AccountOwner::Player(player.to_string()),
                    )
                };
                let account = ledger::Account {
                    owner,
                    currency: currency.clone(),
                };
                let balance = ledger::balance(self.tx, request.network, &account)?;
                reads.balances.insert(account.clone(), balance);
                handles.accounts.insert(alias.clone(), account);
                accounts.push(wit::Account {
                    handle: alias.clone(),
                    owner: display,
                    currency: currency.clone(),
                    balance: balance.amount,
                });
            }
        }
        let (_, local) = uses.rsplit_once('.').ok_or_else(invalid)?;
        Ok((
            wit::Delivery {
                function: local.to_owned(),
                arguments: args.to_string(),
                trigger: trigger(request),
                caller: caller(&request.caller),
                accounts,
                facts,
                definitions,
                state,
                next_cursor,
            },
            handles,
        ))
    }
}

fn check_cutoffs(
    f: &Function,
    defs: &[wit::Definition],
    request: &DeliveryRequest,
    args: &Value,
) -> Result<()> {
    for read in f.reads.values() {
        let Some(cutoff) = &read.cutoff else { continue };
        let bound = key(request, args, &read.key)?;
        let entry = defs
            .iter()
            .find(|d| bound[&cutoff.entry] == d.id)
            .ok_or_else(denied)?;
        let value: Value = serde_json::from_str(&entry.value)?;
        let deadline = value
            .pointer(&cutoff.field)
            .and_then(Value::as_u64)
            .ok_or_else(denied)?;
        if request.trigger.occurred_at >= deadline {
            return Err(denied());
        }
    }
    Ok(())
}

// The current account declaration names an owner, not a currency. Only a
// single, unambiguous currency in the approved graph can authorize a balance.
fn currency(defs: &[wit::Definition]) -> Result<String> {
    let mut found = None;
    for def in defs
        .iter()
        .filter(|d| d.kind == atoll_kraken::builtin::REWARD)
    {
        let reward: Reward = serde_json::from_str(&def.value)?;
        for grant in reward.grants {
            if let RewardGrant::Currency { currency, .. } = grant {
                if found
                    .as_deref()
                    .is_some_and(|previous| previous != currency.as_str())
                {
                    return Err(denied());
                }
                found = Some(currency.as_str().to_owned());
            }
        }
    }
    found.ok_or_else(denied)
}
