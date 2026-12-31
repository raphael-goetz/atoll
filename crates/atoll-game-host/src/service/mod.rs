//! Run network services on a blocking worker, outside a transaction or a game tick.
//!
//! Share one [`Sandbox`] across workers. Start one [`RecipeBudget`] per delivery,
//! including nested steps. Only compiled code is shared, and it goes some
//! minutes after its last use. Each invocation gets a fresh store and the
//! guest has no access to the host.
//! The caller resolves the reads and checks schemas, authority and versions
//! before committing any part of the resulting proposals.

mod bounds;
mod recent;
#[cfg(test)]
mod tests;

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc},
    thread,
    time::{Duration, Instant},
};

use wasmtime::{
    Config, Engine, OptLevel, Store, StoreLimits, StoreLimitsBuilder, Trap, UpdateDeadline,
    component::{Component, Linker, types::ComponentItem},
};

use crate::Budget;
use recent::{Digest, Recent};

#[allow(missing_docs, unreachable_pub, clippy::all)]
mod bindings {
    wasmtime::component::bindgen!({
        path: "../atoll-game-sdk/wit/service",
        world: "service",
        additional_derives: [PartialEq, Eq, serde::Serialize, serde::Deserialize],
    });
}

pub use bindings::exports::atoll::service::handler::{
    Account, AccountOwner, Action, Caller, CallerKind, Change, Definition, Delivery, Effect, Event,
    Evidence, Fact, Payment, Proposal, Publication, Reversal, Snapshot, Transfer, Wake,
};

type Compiled = bindings::ServicePre<StoreLimits>;

/// Reasons safe to show to an operator. Neither guest errors nor Wasmtime
/// diagnostics can be trusted to omit private state.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ServiceError {
    /// The host could not start the sandbox or enforce its limits.
    #[error("The service could not start.")]
    Unavailable,
    /// Compilation, imports or the service interface did not match.
    #[error("The part needs a valid service component for this version of Atoll.")]
    Component,
    /// The component did not compile in the time given for it.
    #[error(
        "The service takes too long to compile. Make it smaller, or try again when Atoll has less to do."
    )]
    Slow,
    /// Invalid JSON or key shape at the delivery boundary.
    #[error("The service received invalid input.")]
    Input,
    /// Invalid JSON returned by the guest.
    #[error("The service returned invalid data.")]
    Output,
    /// A size, work or effect budget was exhausted.
    #[error("The recipe exceeded its work or size limit.")]
    Limit,
    /// The recipe exceeded its execution deadline.
    #[error("The recipe took too long to finish.")]
    Timeout,
    /// The guest reported an error.
    #[error("The service declined the delivery.")]
    Rejected,
    /// Instantiation or execution trapped.
    #[error("The service stopped before it could finish.")]
    Trap,
}

/// A Wasmtime engine without active guests or background tasks. It keeps the
/// code of recent calls until [`Self::forget`] finds that nobody uses it.
#[derive(Clone)]
pub struct Sandbox {
    engine: Engine,
    recent: Arc<Mutex<Recent<Compiled>>>,
    /// Held while a component is compiled ahead of its first call.
    turn: Arc<Mutex<()>>,
}

impl Sandbox {
    /// Prepare a metered engine. Minimize cold compilation work for short calls.
    pub fn new() -> Result<Self, ServiceError> {
        let mut config = Config::new();
        config
            .wasm_component_model(true)
            .consume_fuel(true)
            .epoch_interruption(true)
            .max_wasm_stack(512 << 10)
            .cranelift_opt_level(OptLevel::None);
        let engine = Engine::new(&config).map_err(|_| ServiceError::Unavailable)?;
        Ok(Self {
            engine,
            recent: Arc::default(),
            turn: Arc::default(),
        })
    }

    /// Start a recipe with a budget of its own.
    pub fn recipe(&self) -> RecipeBudget<'_> {
        RecipeBudget {
            sandbox: self,
            compiled: BTreeMap::new(),
            remaining: bounds::Remaining::default(),
        }
    }

    /// Start a list, which asks one function about each of its entries. They
    /// share the time of one recipe.
    pub fn list(&self, entries: usize) -> RecipeBudget<'_> {
        RecipeBudget {
            remaining: bounds::Remaining::list(entries),
            ..self.recipe()
        }
    }

    /// Run one standalone function. For a sequence, use [`Self::recipe`].
    pub fn handle(&self, bytes: &[u8], delivery: &Delivery) -> Result<Proposal, ServiceError> {
        self.recipe().handle(bytes, delivery)
    }

    /// Compile a component ahead of its first call. Refuse one that takes
    /// longer than the allowance.
    pub fn check(&self, bytes: &[u8], allowance: Duration) -> Result<(), ServiceError> {
        let deadline = Instant::now() + allowance;
        let (sandbox, bytes) = (self.clone(), bytes.to_vec());
        let (done, result) = mpsc::channel();
        // Nothing can stop the compiler. Slow components wait here for each
        // other, and a caller that is gone does not start another one.
        thread::Builder::new()
            .spawn(move || {
                let _turn = sandbox.turn.lock().unwrap_or_else(PoisonError::into_inner);
                if Instant::now() < deadline {
                    let digest = *blake3::hash(&bytes).as_bytes();
                    let _ = done.send(sandbox.code(digest, &bytes).map(|_| ()));
                }
            })
            .map_err(|_| ServiceError::Unavailable)?;
        match result.recv_timeout(allowance) {
            Ok(result) => result,
            // The compiler itself failed.
            Err(_) if Instant::now() < deadline => Err(ServiceError::Component),
            Err(_) => Err(ServiceError::Slow),
        }
    }

    /// Free the code that had no call for five minutes. Nothing else frees
    /// it, so call this from time to time.
    pub fn forget(&self) {
        self.recent().forget(Instant::now());
    }

    fn recent(&self) -> MutexGuard<'_, Recent<Compiled>> {
        self.recent.lock().unwrap_or_else(PoisonError::into_inner)
    }

    // Compile without the lock, so that the calls of other parts go on.
    fn code(&self, digest: Digest, bytes: &[u8]) -> Result<Arc<Compiled>, ServiceError> {
        if let Some(code) = self.recent().find(&digest, Instant::now()) {
            return Ok(code);
        }
        let code = Arc::new(self.compile(bytes)?);
        let image = code.instance_pre().component().image_range();
        let size = image.end as usize - image.start as usize;
        self.recent()
            .keep(digest, code.clone(), size, Instant::now());
        Ok(code)
    }

    fn compile(&self, bytes: &[u8]) -> Result<Compiled, ServiceError> {
        let component =
            Component::from_binary(&self.engine, bytes).map_err(|_| ServiceError::Component)?;
        let mut linker = Linker::new(&self.engine);
        for (name, item) in component.component_type().imports(&self.engine) {
            if !matches!(item.ty, ComponentItem::ComponentInstance(_))
                || !crate::WASI_PACKAGES
                    .iter()
                    .any(|prefix| name.starts_with(prefix))
            {
                return Err(ServiceError::Component);
            }
            // Rust's WASI startup code can ask for its initial environment.
            // There are no variables, even when Atoll itself has credentials.
            if name.starts_with("wasi:cli/environment@") {
                linker
                    .instance(name)
                    .and_then(|mut env| {
                        env.func_wrap("get-environment", |_, ()| {
                            Ok((Vec::<(String, String)>::new(),))
                        })
                    })
                    .map_err(|_| ServiceError::Component)?;
            }
        }
        // Rust links standard-library imports even in services that never
        // use them. Never link the game host, a clock, poll or a WASI context.
        linker
            .define_unknown_imports_as_traps(&component)
            .and_then(|()| linker.instantiate_pre(&component))
            .and_then(Compiled::new)
            .map_err(|_| ServiceError::Component)
    }
}

/// A single delivery's work allowance, shared by every nested guest call.
/// Errors abort the recipe.
pub struct RecipeBudget<'a> {
    sandbox: &'a Sandbox,
    compiled: BTreeMap<Digest, Arc<Compiled>>,
    remaining: bounds::Remaining,
}

impl RecipeBudget<'_> {
    /// Invoke a function from the exact bytes selected by the active set.
    /// The returned changes and effects still require host authorization.
    pub fn handle(&mut self, bytes: &[u8], delivery: &Delivery) -> Result<Proposal, ServiceError> {
        self.remaining.input(bytes, delivery)?;
        let digest = *blake3::hash(bytes).as_bytes();
        let pre = match self.compiled.entry(digest) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::btree_map::Entry::Vacant(entry) => {
                self.remaining.component(bytes.len())?;
                entry.insert(self.sandbox.code(digest, bytes)?)
            }
        };
        let limits = StoreLimitsBuilder::new()
            .memory_size(32 << 20)
            .memories(1)
            .table_elements(Budget::default().table_elements)
            .tables(8)
            .instances(32)
            .trap_on_grow_failure(true)
            .build();
        let mut store = Store::new(&self.sandbox.engine, limits);
        store.limiter(|limits| limits);
        // Cap lifting before allocating the returned lists and strings.
        store.set_hostcall_fuel(1 << 20);
        store.set_max_component_handles(256);
        let fuel = self.remaining.fuel.min(Budget::default().fuel_per_callback);
        store
            .set_fuel(fuel)
            .map_err(|_| ServiceError::Unavailable)?;
        let started = Instant::now();
        let result = invoke(pre, &mut store, delivery, self.remaining.time);
        self.remaining.time = self.remaining.time.saturating_sub(started.elapsed());
        self.remaining.fuel -= fuel.saturating_sub(store.get_fuel().unwrap_or_default());
        let proposal = result?;
        self.remaining.output(&proposal)?;
        Ok(proposal)
    }
}

// One sleeping deadline while a guest runs. Dropping the sender wakes it
// immediately. A shared engine can receive another worker's interruption:
// each store checks its own deadline before deciding whether to stop.
fn invoke(
    pre: &Compiled,
    store: &mut Store<StoreLimits>,
    delivery: &Delivery,
    allowance: Duration,
) -> Result<Proposal, ServiceError> {
    let deadline = Instant::now() + allowance;
    store.set_epoch_deadline(1);
    store.epoch_deadline_callback(move |_| {
        if Instant::now() >= deadline {
            Err(wasmtime::Error::msg("delivery deadline reached"))
        } else {
            Ok(UpdateDeadline::Continue(1))
        }
    });

    thread::scope(|scope| {
        let engine = pre.engine();
        let (cancel, timer) = mpsc::channel::<()>();
        thread::Builder::new()
            .spawn_scoped(scope, move || {
                let wait = deadline.saturating_duration_since(Instant::now());
                if timer.recv_timeout(wait) == Err(mpsc::RecvTimeoutError::Timeout) {
                    engine.increment_epoch();
                }
            })
            .map_err(|_| ServiceError::Unavailable)?;
        let result = pre
            .instantiate(&mut *store)
            .and_then(|service| service.atoll_service_handler().call_handle(store, delivery));
        drop(cancel);
        if Instant::now() >= deadline {
            return Err(ServiceError::Timeout);
        }
        match result {
            Ok(Ok(proposal)) => Ok(proposal),
            Ok(Err(_)) => Err(ServiceError::Rejected),
            Err(error) if error.downcast_ref::<Trap>() == Some(&Trap::OutOfFuel) => {
                Err(ServiceError::Limit)
            }
            Err(_) => Err(ServiceError::Trap),
        }
    })
}
