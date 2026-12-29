//! Control-plane summaries. Read only the fields needed for the overview,
//! leaving placement details and transition histories out of the view model.

use atoll_client::Client;
use atoll_types::{ApiError, CallRequest, ErrorCode, GroupId, InstanceId, Page, Timestamp};
use atoll_ui::Status;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;

/// Read a complete registry list. Partial pages never become live totals.
pub(super) async fn list<T: DeserializeOwned>(
    client: &Client,
    operation: &str,
    input: Value,
) -> Result<Vec<T>, ApiError> {
    collect_pages(input, async |call| {
        let response = client.invoke::<Vec<T>>(operation, call).await?;
        Ok(Page {
            items: response.output,
            next_cursor: response.next_cursor,
        })
    })
    .await
}

/// A continuation expires after five minutes and can also become invalid on
/// restart. Never combine pages from different results or retry indefinitely.
/// This is only for reads, never for a plan or apply.
pub(crate) async fn collect_pages<T>(
    input: Value,
    mut read: impl AsyncFnMut(&CallRequest) -> Result<Page<T>, ApiError>,
) -> Result<Vec<T>, ApiError> {
    let mut call = CallRequest {
        input,
        ..CallRequest::default()
    };
    let mut rows = Vec::new();
    let mut restarted = false;
    loop {
        let page = match crate::live::reads::patient(async || read(&call).await).await {
            Err(error)
                if call.cursor.is_some()
                    && !restarted
                    && (error.code == ErrorCode::Conflict
                        || error.code == ErrorCode::Forbidden
                            && error.field_paths().contains(&"cursor")) =>
            {
                rows.clear();
                call.cursor = None;
                restarted = true;
                continue;
            }
            result => result?,
        };
        rows.extend(page.items);
        let Some(next) = page.next_cursor else {
            return Ok(rows);
        };
        if call.cursor.as_ref() == Some(&next) {
            return Err(ApiError::new(ErrorCode::Conflict, "Repeated list cursor"));
        }
        // Sparse filters may yield an empty page with a valid continuation.
        call.cursor = Some(next);
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Policy {
    Fixed { replicas: u32 },
    ReadyBuffer { ready: u32, max: u32 },
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
pub(crate) struct Override {
    pub(crate) replicas: u32,
    pub(crate) expires_at: Timestamp,
}

/// Fallback for snapshots from older controllers. Mirrors the rules in
/// crates/atoll-control/src/planner.rs: an unexpired override wins, a ready
/// buffer adds idle replicas to allocated ones up to its ceiling.
pub(crate) fn desired(
    policy: Policy,
    manual: Option<Override>,
    allocated: u32,
    now: Timestamp,
) -> u32 {
    match manual.filter(|m| m.expires_at > now) {
        Some(target) => target.replicas,
        None => match policy {
            Policy::Fixed { replicas } => replicas,
            Policy::ReadyBuffer { ready, max } => ready.saturating_add(allocated).min(max),
        },
    }
}

#[derive(Clone, Deserialize, PartialEq)]
pub(crate) struct Instance {
    pub(crate) id: InstanceId,
    pub(crate) group_id: GroupId,
    pub(crate) intent: Intent,
    pub(crate) phase: Phase,
    pub(crate) runtime: Option<Runtime>,
    pub(crate) runtime_at: Option<Timestamp>,
}

#[derive(Clone, Deserialize, PartialEq)]
pub(crate) struct Runtime {
    pub(crate) phase: RuntimePhase,
    pub(crate) connections: Option<u32>,
    pub(crate) metrics: Metrics,
}

#[derive(Clone, Deserialize, PartialEq)]
pub(crate) struct Metrics {
    pub(crate) tps_milli: u32,
    pub(crate) tick_count: u64,
    pub(crate) rss_bytes: Option<u64>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RuntimePhase {
    Preparing,
    Ready,
    Serving,
    Draining,
    Saving,
    Stopped,
    Failed,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Intent {
    Run,
    Drain,
    Stop,
}

impl Instance {
    // The planner counts these replicas toward the desired total.
    pub(crate) fn running(&self) -> bool {
        self.intent == Intent::Run && matches!(self.phase, Phase::Ready | Phase::Allocated)
    }

    // The phase is the controller's last accepted transition. A ready replica
    // is healthy only while it should run and a current report confirms that it
    // accepts players. A lost monitor or an expired lease leaves it unknown.
    pub(crate) fn status(&self) -> Status {
        let assigned = self.phase.status();
        if assigned != Status::Healthy {
            return assigned;
        }
        let Some(runtime) = &self.runtime else {
            return Status::Unknown;
        };
        match runtime.phase {
            RuntimePhase::Ready | RuntimePhase::Serving if self.intent == Intent::Run => {
                Status::Healthy
            }
            RuntimePhase::Preparing => Status::Starting,
            RuntimePhase::Stopped => Status::Offline,
            RuntimePhase::Failed => Status::Failed,
            RuntimePhase::Ready
            | RuntimePhase::Serving
            | RuntimePhase::Draining
            | RuntimePhase::Saving => Status::Syncing,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Phase {
    Pending,
    Assigned,
    Preparing,
    Starting,
    Ready,
    Allocated,
    Draining,
    Saving,
    Stopped,
    Failed,
}

impl Phase {
    pub(crate) fn terminal(self) -> bool {
        matches!(self, Self::Stopped | Self::Failed)
    }

    pub(crate) fn status(self) -> Status {
        match self {
            Self::Ready | Self::Allocated => Status::Healthy,
            Self::Pending | Self::Assigned | Self::Preparing | Self::Starting => Status::Starting,
            Self::Draining | Self::Saving => Status::Syncing,
            Self::Stopped => Status::Offline,
            Self::Failed => Status::Failed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn a_refused_cursor_restarts_without_old_rows_and_keeps_the_filter() {
        use atoll_types::Cursor;
        for code in [ErrorCode::Conflict, ErrorCode::Forbidden] {
            let mut refused = ApiError::new(code, "Start again.");
            refused.details = json!({"path":"cursor"});
            let mut replies = [
                Ok(Page {
                    items: vec![1],
                    next_cursor: Some(Cursor::new("old")),
                }),
                Err(refused),
                Ok(Page {
                    items: vec![],
                    next_cursor: Some(Cursor::new("new")),
                }),
                Ok(Page {
                    items: vec![2],
                    next_cursor: None,
                }),
            ]
            .into_iter();
            let mut cursors = Vec::new();
            let rows = collect_pages(json!({"filter":"open"}), async |call| {
                assert_eq!(call.input, json!({"filter":"open"}));
                cursors.push(call.cursor.clone());
                replies.next().unwrap()
            })
            .await
            .unwrap();
            assert_eq!(rows, [2]);
            assert_eq!(
                cursors,
                [
                    None,
                    Some(Cursor::new("old")),
                    None,
                    Some(Cursor::new("new"))
                ]
            );
        }
    }

    #[tokio::test]
    async fn a_list_restarts_at_most_once_and_never_on_lost_access() {
        use atoll_types::Cursor;
        for (code, expected) in [
            (ErrorCode::Conflict, 2),
            (ErrorCode::Forbidden, 1),
            (ErrorCode::Unauthorized, 1),
            (ErrorCode::RateLimited, 1),
        ] {
            let mut starts = 0;
            let error = collect_pages(json!({}), async |call| {
                if call.cursor.is_some() {
                    return Err(ApiError::new(code, "No more pages."));
                }
                starts += 1;
                assert!(starts <= expected);
                Ok(Page {
                    items: vec![1],
                    next_cursor: Some(Cursor::new("next")),
                })
            })
            .await
            .unwrap_err();
            assert_eq!(error.code, code);
            assert_eq!(starts, expected);
        }
    }

    #[test]
    fn targets_match_fixed_buffer_and_unexpired_override_rules() {
        let now: Timestamp = "2026-01-03T00:00:00Z".parse().unwrap();
        let until = |at: &str| {
            Some(Override {
                replicas: 5,
                expires_at: at.parse().unwrap(),
            })
        };
        let buffer = Policy::ReadyBuffer { ready: 3, max: 6 };
        let capped = Policy::ReadyBuffer { ready: 3, max: 3 };
        assert_eq!(desired(Policy::Fixed { replicas: 7 }, None, 1, now), 7);
        assert_eq!(desired(buffer, until("2026-01-04T00:00:00Z"), 1, now), 5);
        assert_eq!(desired(buffer, until("2026-01-03T00:00:00Z"), 1, now), 4);
        assert_eq!(desired(capped, None, 1, now), 3);
    }

    fn replica(intent: &str, phase: &str, runtime: Option<&str>) -> Instance {
        let runtime = runtime.map(|phase| {
            json!({"phase":phase, "connections":3, "metrics":{"tick_count":100, "tps_milli":20_000}})
        });
        serde_json::from_value(json!({
            "id":InstanceId::generate(), "group_id":GroupId::generate(), "intent":intent,
            "phase":phase, "runtime":runtime, "runtime_at":runtime.as_ref().map(|_| Timestamp::now()),
        }))
        .unwrap()
    }

    #[test]
    fn only_a_current_report_from_a_running_replica_is_healthy() {
        for (intent, phase, runtime, status) in [
            ("run", "allocated", Some("serving"), Status::Healthy),
            ("run", "ready", Some("ready"), Status::Healthy),
            ("run", "ready", None, Status::Unknown),
            ("stop", "ready", None, Status::Unknown),
            ("drain", "allocated", Some("serving"), Status::Syncing),
            ("run", "ready", Some("draining"), Status::Syncing),
            ("run", "ready", Some("stopped"), Status::Offline),
            ("run", "allocated", Some("failed"), Status::Failed),
            ("run", "starting", Some("preparing"), Status::Starting),
            ("stop", "stopped", None, Status::Offline),
        ] {
            let instance = replica(intent, phase, runtime);
            assert_eq!(instance.status(), status, "{intent} {phase} {runtime:?}");
        }
        assert!(replica("run", "ready", None).running());
        assert!(!replica("stop", "ready", None).running());
    }
}
