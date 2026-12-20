//! View state independent of the Studio router, transport and DTOs.

/// A read keeps its last successful payload available while disconnected.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ReadState<T> {
    /// Waiting for the first response.
    #[default]
    Loading,
    /// Successful response with no records.
    Empty,
    /// Latest successful response.
    Ready(T),
    /// Last confirmed response while refreshing.
    Stale {
        /// Last good value, never a synthesized zero.
        data: T,
        /// Localized time including zone.
        last_updated: String,
    },
    /// A retryable failure with no usable data.
    Failed {
        /// Safe correction for the operator.
        message: String,
    },
}

/// A write is complete only after the owner acknowledges its request.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum WriteState {
    /// Ready to submit.
    #[default]
    Idle,
    /// Submitted once, awaiting an outcome.
    Pending {
        /// Unique within the owning session.
        request_id: u64,
    },
    /// Acknowledged.
    Succeeded,
    /// The draft can be corrected or retried.
    Failed {
        /// Safe explanation.
        message: String,
    },
    /// Compare the draft with this saved revision before retrying.
    Conflicted {
        /// Revision reported by the server.
        revision: String,
    },
}

/// A write result from the owner, matched to a pending request by ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Server acknowledged the change.
    Saved,
    /// Message safe to present alongside the action.
    Error(String),
    /// Revision that superseded the draft's base.
    Conflict(String),
}

/// The immutable target reviewed by an operator. Use stable identities.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scope {
    /// Selected network.
    pub network: String,
    /// Selected deployment environment.
    pub environment: String,
    /// Affected record or group.
    pub target: String,
}

/// Current stream availability.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Connection {
    /// Live data available.
    Connected,
    /// Waiting for a fresh snapshot.
    Reconnecting {
        /// Time of the last successful update.
        last_updated: String,
    },
    /// No active connection.
    Offline {
        /// Time of the last successful update.
        last_updated: String,
    },
}

impl Connection {
    /// Whether a live action can be attempted.
    pub fn is_connected(&self) -> bool {
        matches!(self, Self::Connected)
    }
}

/// A scoped buffer. Keep it in the view owner and never rebind it on navigation.
/// Request IDs must increase within the lifetime of this draft.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Draft<T> {
    scope: Scope,
    value: T,
    state: WriteState,
    last_request: Option<u64>,
}

impl<T> Draft<T> {
    /// Start editing in the given scope.
    pub fn new(scope: Scope, value: T) -> Self {
        Self {
            scope,
            value,
            state: WriteState::Idle,
            last_request: None,
        }
    }

    /// The original target, including the environment.
    pub fn scope(&self) -> &Scope {
        &self.scope
    }
    /// The preserved local edit.
    pub fn value(&self) -> &T {
        &self.value
    }
    /// Feedback for the current write.
    pub fn state(&self) -> &WriteState {
        &self.state
    }

    /// Replace the buffer unless awaiting a response or explicit resolution.
    pub fn edit(&mut self, value: T) -> bool {
        if matches!(
            self.state,
            WriteState::Pending { .. } | WriteState::Conflicted { .. }
        ) {
            return false;
        }
        self.state = WriteState::Idle;
        self.value = value;
        true
    }

    /// Start once, after checking the review against the current context. The
    /// server must independently check authorization and the expected revision.
    pub fn submit(
        &mut self,
        request_id: u64,
        active: &Scope,
        connection: &Connection,
        allowed: bool,
    ) -> bool {
        if !allowed
            || !connection.is_connected()
            || active != &self.scope
            || self.last_request.is_some_and(|id| request_id <= id)
            || !matches!(self.state, WriteState::Idle | WriteState::Failed { .. })
        {
            return false;
        }
        self.last_request = Some(request_id);
        self.state = WriteState::Pending { request_id };
        true
    }

    /// Ignore stale or duplicate replies.
    pub fn acknowledge(&mut self, id: u64, outcome: Outcome) -> bool {
        if self.state != (WriteState::Pending { request_id: id }) {
            return false;
        }
        self.state = match outcome {
            Outcome::Saved => WriteState::Succeeded,
            Outcome::Error(message) => WriteState::Failed { message },
            Outcome::Conflict(revision) => WriteState::Conflicted { revision },
        };
        true
    }

    /// Explicitly accept a comparison against the indicated revision.
    pub fn resolve(&mut self, compared: &str, merged: T) -> bool {
        if !matches!(&self.state, WriteState::Conflicted {revision} if revision == compared) {
            return false;
        }
        self.value = merged;
        self.state = WriteState::Idle;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn review_never_follows_the_environment_switcher() {
        let scope = Scope {
            network: "Driftwood".into(),
            environment: "Preview".into(),
            target: "Lobby".into(),
        };
        let live = Scope {
            environment: "Live".into(),
            ..scope.clone()
        };
        let mut draft = Draft::new(scope.clone(), "edit");
        let up = Connection::Connected;
        assert!(!draft.submit(1, &live, &up, true));
        assert!(!draft.submit(1, &scope, &up, false));
        assert!(!draft.submit(
            1,
            &scope,
            &Connection::Offline {
                last_updated: "10:00 UTC".into()
            },
            true
        ));
        assert!(draft.submit(1, &scope, &up, true));
        assert!(!draft.edit("lost"));
        assert!(!draft.submit(2, &scope, &up, true));
        assert!(draft.acknowledge(1, Outcome::Conflict("8".into())));
        assert!(!draft.submit(2, &scope, &up, true));
        assert!(!draft.resolve("7", "wrong"));
        assert_eq!(*draft.value(), "edit");
        assert!(draft.resolve("8", "merged"));
        assert!(!draft.submit(1, &scope, &up, true));
        assert!(draft.submit(2, &scope, &up, true));
        assert!(!draft.acknowledge(1, Outcome::Saved));
        assert!(draft.acknowledge(2, Outcome::Error("Retry".into())));
        assert_eq!(*draft.value(), "merged");
        assert!(draft.submit(3, &scope, &up, true));
        assert!(draft.acknowledge(3, Outcome::Saved));
        assert_eq!(draft.state(), &WriteState::Succeeded);
    }
}
