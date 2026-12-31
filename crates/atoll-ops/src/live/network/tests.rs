//! The service host opens transactions of its own. This stand-in does so too:
//! a component started under the registry's writer would never return here.

use std::{
    collections::BTreeMap,
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use atoll_control::settlement::Answer;
use atoll_part::ActiveSet;
use atoll_store::{ReadTransaction, Storage, Store, WriteTransaction};
use atoll_types::{ContentId, ErrorCode, NetworkId, TokenId};

use super::super::tests::{CHANGE, EFFECT, Host};
use super::*;
use crate::{Authority, Registry};

struct Worker {
    store: Store,
    version: Arc<AtomicU64>,
    runs: Arc<Mutex<Vec<DeliveryRequest>>>,
}

struct Job {
    version: u64,
    output: Value,
}

impl Service for Worker {
    fn prepare(&self, request: &DeliveryRequest) -> Result<Box<dyn PreparedDelivery>, ApiError> {
        self.store.write(|_| Ok(()))?;
        let mut runs = self.runs.lock().unwrap();
        runs.push(request.clone());
        Ok(Box::new(Job {
            version: self.version.load(Ordering::SeqCst),
            // The time of the delivery may reach the result.
            output: json!({"archived": runs.len().is_multiple_of(2)}),
        }))
    }

    fn fact(&self, tx: View<'_>, request: &FactRequest) -> Result<Value, ApiError> {
        assert!(tx.writer().is_some());
        assert_eq!(request.fact, "trail.finished");
        assert_eq!(request.key["player"], json!(request.caller));
        Ok(json!(request.key["quest"] == "done"))
    }
}

impl PreparedDelivery for Job {
    fn output(&self) -> &Value {
        &self.output
    }

    fn effects(&self) -> Value {
        json!([{"effect": "atoll.change", "state": "trail.progress", "removed": true}])
    }

    fn observed(&self) -> Value {
        json!(self.version)
    }

    fn commit(self: Box<Self>, tx: &mut WriteTx) -> atoll_store::Result<Answer> {
        tx.put(EFFECT, &(), &true, Some(0))?;
        Ok(Answer {
            output: self.output,
            messages: vec![],
            movements: vec![],
        })
    }
}

#[tokio::test]
async fn an_apply_runs_the_component_once_and_only_for_the_state_the_plan_saw() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let mut host = Host::new(&store);
    host.install_archive(&store, None).await;
    let version = Arc::new(AtomicU64::new(1));
    let runs = Arc::new(Mutex::new(Vec::new()));
    let worker = Worker {
        store: store.clone(),
        version: version.clone(),
        runs: runs.clone(),
    };
    host.registry = Registry::standard()
        .unwrap()
        .with_part_runtime(NetworkParts);
    let input = json!({"quest": "beacon"});
    let lonely = host
        .registry
        .dispatch(
            &host.ctx.fresh(),
            CHANGE,
            crate::Call {
                input: input.clone(),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(lonely.code, ErrorCode::Unavailable);
    host.ctx = host
        .ctx
        .clone()
        .with_service(Arc::new(worker) as Arc<dyn Service>);

    let (ctx, call) = host.plan(CHANGE, input.clone()).await;
    version.store(2, Ordering::SeqCst);
    let stale = host.registry.dispatch(&ctx, CHANGE, call).await;
    assert!(crate::is_stale_plan(&stale.unwrap_err()));
    assert!(store.read(|tx| tx.get(EFFECT, &())).unwrap().is_none());

    let (ctx, call) = host.plan(CHANGE, input.clone()).await;
    let before = runs.lock().unwrap().len();
    let first = host.registry.dispatch(&ctx, CHANGE, call.clone()).await;
    let first = first.unwrap();
    assert!(store.read(|tx| tx.get(EFFECT, &())).unwrap().is_some());
    // The response was lost. The saved answer needs no component.
    assert_eq!(
        host.registry.dispatch(&ctx, CHANGE, call).await.unwrap(),
        first
    );
    let runs = runs.lock().unwrap();
    assert_eq!(runs.len(), before + 1);
    let request = &runs[before];
    assert_eq!(request.consumer, CHANGE);
    assert_eq!(request.arguments, input);
    assert_eq!(request.caller, Caller::Staff(ctx.principal.id.clone()));
    assert!(request.trigger.proof.is_none() && request.subject.is_none());
    // Every plan so far ran under an ID of its own.
    let ids: std::collections::BTreeSet<_> = runs.iter().map(|r| &r.trigger.id).collect();
    assert_eq!(ids.len(), runs.len());
}

struct Session(Option<&'static str>);
impl Authority for Session {
    fn generation(&self) -> Option<String> {
        self.0.map(Into::into)
    }

    fn check(&self, _: &Principal, _: &str, _: Option<&WriteTx>) -> Result<(), ApiError> {
        Ok(())
    }
}

#[test]
fn a_condition_belongs_to_the_linked_player_and_needs_its_whole_key() -> atoll_store::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/parts/beacon-quests");
    let active = ActiveSet::from_folders(1, &[folder.canonicalize()?]).unwrap();
    let (owner, item) = active.contribution("trail.participation").unwrap();
    let call = PartCall {
        network: NetworkId::generate(),
        active: &active,
        part: &owner.manifest.id,
        name: &item.id,
        operation: &owner.documents.operations[&item.id],
    };
    let fact = FactUse {
        fact: "trail.finished".into(),
        key: BTreeMap::from([
            ("player".into(), "caller".into()),
            ("quest".into(), "quest".into()),
        ]),
    };
    let worker = Worker {
        store: store.clone(),
        version: Arc::default(),
        runs: Arc::default(),
    };
    let services =
        Context::new(Principal::anonymous()).with_service(Arc::new(worker) as Arc<dyn Service>);
    let caller =
        |kind, generation| {
            let mut ctx = services.fresh();
            ctx.principal = Principal::new(PlayerRef::generate().to_string(), [""; 0])
                .authenticated(kind, TokenId::generate(), Session(generation));
            ctx
        };
    let asked = |ctx: &Context, input: Option<Value>| {
        store.write(|tx| Ok(NetworkParts.requires(ctx, call, &fact, input.as_ref(), tx)?))
    };
    let member = caller(PrincipalKind::Local, Some("visit"));
    assert!(asked(&member, Some(json!({"quest": "done"})))?);
    assert!(!asked(
        &member,
        Some(json!({"quest": ContentId::generate()}))
    )?);
    // Discovery has no arguments, so this key cannot be established.
    assert!(!asked(&member, None)?);
    // A player's ID proves nothing without the session of that player.
    for (kind, generation) in [
        (PrincipalKind::Local, None),
        (PrincipalKind::Staff, Some("visit")),
        (PrincipalKind::Agent, Some("visit")),
    ] {
        let other = caller(kind, generation);
        assert!(!asked(&other, Some(json!({"quest": "done"})))?);
    }
    Ok(())
}
