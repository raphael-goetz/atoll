use std::{
    any::{Any, TypeId},
    collections::{BTreeSet, HashMap},
    sync::Arc,
    time::{Duration, Instant},
};

use atoll_types::{ApiError, ErrorCode, OperationId};
use serde_json::{Value, json};

/// An authenticated, opaque subject and its effective grants in one scope.
#[derive(Clone, Debug)]
pub struct Principal {
    /// Stable, non-personal subject identifier supplied by the authenticator.
    pub id: String,
    /// Network, project or environment to which these grants apply.
    pub scope: String,
    capabilities: BTreeSet<String>,
}

impl Principal {
    /// Build a local principal. An empty set grants no access.
    pub fn new(
        id: impl Into<String>,
        capabilities: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self {
            id: id.into(),
            scope: "local".into(),
            capabilities: capabilities.into_iter().map(Into::into).collect(),
        }
    }

    /// Check an exact capability. There are no implicit administrator grants.
    pub fn allows(&self, capability: &str) -> bool {
        !self.id.trim().is_empty()
            && !self.scope.trim().is_empty()
            && self.capabilities.contains(capability)
    }
}

type Services = HashMap<TypeId, Arc<dyn Any + Send + Sync>>;

/// Request metadata and trusted services supplied by the host, never by JSON.
#[derive(Clone)]
pub struct Context {
    /// Identity and effective capabilities at the time of this request.
    pub principal: Principal,
    /// Retry with the same ID to retrieve a committed apply receipt.
    pub request_id: OperationId,
    /// Monotonic time budget shared with the operation.
    pub deadline: Instant,
    services: Arc<Services>,
    pub(crate) operation_count: usize,
}

impl Context {
    /// Start a request with a fresh ID and a 30-second budget.
    pub fn new(principal: Principal) -> Self {
        Self {
            principal,
            request_id: OperationId::generate(),
            deadline: Instant::now() + Duration::from_secs(30),
            services: Arc::default(),
            operation_count: 0,
        }
    }

    /// A read-only local demo identity, until authenticated profiles are available.
    pub fn local() -> Self {
        Self::new(Principal::new("local", ["system.read"]))
    }

    /// Start another request on the same connection, retaining its services.
    pub fn fresh(&self) -> Self {
        Self {
            services: self.services.clone(),
            ..Self::new(self.principal.clone())
        }
    }

    /// Attach or replace a service keyed by its concrete Rust type.
    pub fn with_service<T: Send + Sync + 'static>(mut self, service: T) -> Self {
        Arc::make_mut(&mut self.services).insert(TypeId::of::<T>(), Arc::new(service));
        self
    }

    /// Borrow a required service without disclosing its implementation on failure.
    pub fn service<T: Send + Sync + 'static>(&self) -> Result<&T, ApiError> {
        self.services
            .get(&TypeId::of::<T>())
            .and_then(|service| service.downcast_ref())
            .ok_or_else(|| ApiError::new(ErrorCode::Unavailable, "Required service unavailable"))
    }

    /// Correlate a transport or operation error with this request.
    pub fn annotate(&self, mut error: ApiError) -> ApiError {
        match &mut error.details {
            Value::Null => error.details = json!({ "trace_id": self.request_id }),
            Value::Object(map) => {
                map.insert("trace_id".into(), json!(self.request_id));
            }
            details => error.details = json!({ "trace_id": self.request_id, "cause": details }),
        }
        error
    }

    pub(crate) fn check_deadline(&self) -> Result<(), ApiError> {
        if Instant::now() >= self.deadline {
            return Err(timeout());
        }
        Ok(())
    }
}

pub(crate) fn timeout() -> ApiError {
    let mut error = ApiError::new(ErrorCode::Unavailable, "Request deadline elapsed");
    error.retryable = true;
    error
}
