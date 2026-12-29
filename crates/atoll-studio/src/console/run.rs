//! Keep confirmation, scope, arguments and retry identity bound to a single
//! review. No transport retry can turn an inspection into a write.

use atoll_client::Client;
use atoll_types::{
    ApiError, CallRequest, CallResponse, Cursor, ErrorCode, Impact, OperationDescriptor, Plan,
    PlanId, Risk, Timestamp,
};
use atoll_ui::{ReadState, Scope, WriteState};
use serde_json::Value;

use super::schema::Form;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Read,
    Next,
    DryRun,
    Plan,
    Apply,
}

enum Call {
    Read(Option<Cursor>),
    DryRun,
    Plan,
    Apply { id: PlanId, digest: String },
}

pub(super) struct Request {
    id: u64,
    scope: Scope,
    input: Value,
    call: Call,
}

pub(super) enum Reply {
    Output(CallResponse),
    Preview(Impact),
    Planned(Plan),
}

impl Request {
    pub(super) async fn execute(&self, client: Client) -> Result<Reply, ApiError> {
        let name = &self.scope.target;
        match &self.call {
            Call::Read(cursor) => client
                .invoke(
                    name,
                    &CallRequest {
                        input: self.input.clone(),
                        cursor: cursor.clone(),
                        ..CallRequest::default()
                    },
                )
                .await
                .map(Reply::Output),
            Call::DryRun => client.dry_run(name, &self.input).await.map(Reply::Preview),
            Call::Plan => client.plan(name, &self.input).await.map(Reply::Planned),
            // Client::apply derives the same idempotency key from the plan on retry.
            Call::Apply { id, digest } => client
                .confirm(digest)
                .apply(name, &self.input, *id, None)
                .await
                .map(Reply::Output),
        }
    }
}

pub(super) struct Review {
    pub scope: Scope,
    pub plan: Plan,
    input: Value,
}

pub(super) struct Run {
    pub form: Form,
    pub state: WriteState,
    pub pending: Option<Action>,
    pub preview: Option<Impact>,
    pub review: Option<Review>,
    pub confirmed: Option<(PlanId, String)>,
    pub previous: Option<Impact>,
    pub result: Option<ReadState<CallResponse>>,
    pub updated: String,
    pub error: Option<String>,
    pub attempt: u64,
}

impl Run {
    pub(super) fn new(schema: &Value) -> Self {
        Self {
            form: Form::new(schema),
            state: WriteState::Idle,
            pending: None,
            preview: None,
            review: None,
            confirmed: None,
            previous: None,
            result: None,
            updated: String::new(),
            error: None,
            attempt: 0,
        }
    }

    pub(super) fn reset(&mut self) {
        if self.pending.is_some() {
            return;
        }
        self.state = WriteState::Idle;
        self.error = None;
        self.review = None;
        self.confirmed = None;
        self.previous = None;
        self.preview = None;
        self.result = None;
    }

    pub(super) fn edit(&mut self, index: usize, value: String) {
        if self.pending.is_some() || self.review.is_some() {
            return;
        }
        self.reset();
        let field = &mut self.form.fields[index];
        field.raw = value;
        if field.error.is_some() {
            field.validate();
        }
    }

    pub(super) fn response(&self) -> Option<&CallResponse> {
        match &self.result {
            Some(ReadState::Ready(data) | ReadState::Stale { data, .. }) => Some(data),
            _ => None,
        }
    }

    pub(super) fn begin(
        &mut self,
        action: Action,
        op: &OperationDescriptor,
        scope: &Scope,
        connected: bool,
    ) -> Option<Request> {
        if !connected || self.pending.is_some() || !super::available(op) || op.name != scope.target
        {
            return None;
        }
        self.attempt += 1;
        let input = self.form.input()?;
        let call = match action {
            Action::Read | Action::Next if op.risk == Risk::Read => {
                let cursor = if action == Action::Next {
                    Some(self.response()?.next_cursor.clone()?)
                } else {
                    None
                };
                self.result = Some(match self.result.take() {
                    Some(ReadState::Ready(data) | ReadState::Stale { data, .. }) => {
                        ReadState::Stale {
                            data,
                            last_updated: self.updated.clone(),
                        }
                    }
                    _ => ReadState::Loading,
                });
                Call::Read(cursor)
            }
            Action::DryRun if op.supports_plan && self.review.is_none() => Call::DryRun,
            Action::Plan if op.supports_plan => Call::Plan,
            Action::Apply if op.supports_plan => {
                let review = self.review.as_ref()?;
                if &review.scope != scope
                    || review.input != input
                    || matches!(self.state, WriteState::Conflicted { .. })
                {
                    return None;
                }
                Call::Apply {
                    id: review.plan.plan_id,
                    digest: review.plan.digest.clone(),
                }
            }
            _ => return None,
        };
        if !matches!(call, Call::Read(_)) {
            self.result = None;
            self.confirmed = None;
        }
        self.error = None;
        self.preview = None;
        self.pending = Some(action);
        self.state = WriteState::Pending {
            request_id: self.attempt,
        };
        Some(Request {
            id: self.attempt,
            scope: scope.clone(),
            input,
            call,
        })
    }

    pub(super) fn finish(&mut self, request: Request, result: Result<Reply, ApiError>) -> bool {
        if self.state
            != (WriteState::Pending {
                request_id: request.id,
            })
        {
            return false;
        }
        self.pending = None;
        self.state = WriteState::Succeeded;
        match result {
            Ok(Reply::Output(response)) => {
                self.form.clear_secrets();
                if let Call::Apply { id, digest } = &request.call {
                    self.confirmed = Some((*id, digest.clone()));
                }
                self.updated = Timestamp::now().to_string();
                self.review = None;
                self.previous = None;
                self.result = Some(
                    if matches!(request.call, Call::Read(_))
                        && response.output.as_array().is_some_and(Vec::is_empty)
                        && response.next_cursor.is_none()
                    {
                        ReadState::Empty
                    } else {
                        ReadState::Ready(response)
                    },
                );
            }
            Ok(Reply::Preview(impact)) => self.preview = Some(impact),
            Ok(Reply::Planned(plan)) => {
                self.previous = self.review.take().map(|old| old.plan.impact);
                self.review = Some(Review {
                    scope: request.scope,
                    input: request.input,
                    plan,
                });
            }
            Err(error) => {
                if matches!(error.code, ErrorCode::Forbidden | ErrorCode::Unauthorized) {
                    self.form.clear_secrets();
                    self.reset();
                }
                for path in error.field_paths() {
                    let key = path
                        .trim_start_matches('.')
                        .split(['.', '['])
                        .next()
                        .unwrap_or_default();
                    if let Some(field) = self.form.fields.iter_mut().find(|f| f.name == key) {
                        field.error = Some(error.message.clone());
                    }
                }
                let mut message = error.message.clone();
                if let Some(advice) = error.guidance() {
                    message.push_str(&format!(" {advice}"));
                }
                if let Some(trace) = error.trace_id() {
                    message.push_str(&format!(" Trace {trace}"));
                }
                // A conflict is a definite refusal. It needs a new plan.
                if matches!(request.call, Call::Apply { .. })
                    && error.retryable
                    && error.code != ErrorCode::Conflict
                {
                    message.push_str(" The outcome is uncertain. Retry this same plan to check the receipt. One-time credentials cannot be recovered.");
                }
                if matches!(self.result, Some(ReadState::Loading)) {
                    self.result = Some(ReadState::Failed {
                        message: message.clone(),
                    });
                }
                // A failed attempt to replace a stale plan must never re-enable it.
                self.state = if self.review.is_some()
                    && (error.code == ErrorCode::Conflict || matches!(request.call, Call::Plan))
                {
                    WriteState::Conflicted {
                        revision: error.details["revision"]
                            .as_str()
                            .unwrap_or_default()
                            .into(),
                    }
                } else {
                    WriteState::Failed {
                        message: message.clone(),
                    }
                };
                self.error = Some(message);
            }
        }
        true
    }
}
