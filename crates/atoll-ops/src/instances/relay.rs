//! In-memory request queues per node. A request lives until its node answers,
//! the caller gives up or it goes stale. Only the node a request was queued for
//! can answer it.

use std::{
    collections::{HashMap, VecDeque},
    sync::Mutex,
    time::{Duration, Instant},
};

use atoll_types::{ApiError, ErrorCode, InstanceId, NodeId};
use tokio::sync::oneshot;

use super::{Outcome, Request, Response, Task};

/// Pending requests per node.
const QUEUE: usize = 64;
/// Requests handed to a node per exchange.
const BATCH: usize = 16;
/// How long a caller waits for its node. Agents exchange about once a second.
const ANSWER: Duration = Duration::from_secs(8);

#[derive(Default)]
struct State {
    next: u64,
    queued: HashMap<NodeId, VecDeque<(Instant, Request)>>,
    waiting: HashMap<u64, (NodeId, oneshot::Sender<Outcome>)>,
}

#[derive(Default)]
pub(super) struct Relay {
    state: Mutex<State>,
}

fn busy() -> ApiError {
    let mut error = ApiError::new(
        ErrorCode::RateLimited,
        "Too many pending reads for this node. Try again shortly",
    );
    error.retryable = true;
    error
}

fn silent() -> ApiError {
    let mut error = ApiError::new(
        ErrorCode::Unavailable,
        "The node did not answer. Check that its agent is running",
    );
    error.retryable = true;
    error
}

impl Relay {
    fn lock(&self) -> Result<std::sync::MutexGuard<'_, State>, ApiError> {
        self.state
            .lock()
            .map_err(|_| ApiError::new(ErrorCode::Internal, "Instance relay unavailable"))
    }

    /// Queue a task for its node and wait for the answer.
    pub(super) async fn call(
        &self,
        node: NodeId,
        instance_id: InstanceId,
        generation: u64,
        task: Task,
    ) -> Result<Outcome, ApiError> {
        let (sender, receiver) = oneshot::channel();
        let id = {
            let mut state = self.lock()?;
            if state.queued.get(&node).is_some_and(|q| q.len() >= QUEUE) {
                return Err(busy());
            }
            state.next += 1;
            let id = state.next;
            state.waiting.insert(id, (node, sender));
            state.queued.entry(node).or_default().push_back((
                Instant::now(),
                Request {
                    id,
                    instance_id,
                    generation,
                    task,
                },
            ));
            id
        };
        let answer = tokio::time::timeout(ANSWER, receiver).await;
        let mut state = self.lock()?;
        state.waiting.remove(&id);
        if let Some(queue) = state.queued.get_mut(&node) {
            queue.retain(|(_, request)| request.id != id);
        }
        match answer {
            Ok(Ok(outcome)) => Ok(outcome),
            _ => Err(silent()),
        }
    }

    /// Deliver a node's answers and hand it the next requests.
    pub(super) fn exchange(
        &self,
        node: NodeId,
        responses: Vec<Response>,
    ) -> Result<Vec<Request>, ApiError> {
        let mut state = self.lock()?;
        for response in responses {
            if state
                .waiting
                .get(&response.id)
                .is_some_and(|(owner, _)| *owner == node)
                && let Some((_, sender)) = state.waiting.remove(&response.id)
            {
                // The caller may have timed out in the meantime.
                let _ = sender.send(response.outcome);
            }
        }
        let now = Instant::now();
        let Some(queue) = state.queued.get_mut(&node) else {
            return Ok(Vec::new());
        };
        queue.retain(|(at, _)| now.duration_since(*at) < ANSWER);
        let count = queue.len().min(BATCH);
        Ok(queue.drain(..count).map(|(_, request)| request).collect())
    }
}

#[cfg(test)]
mod tests {
    use atoll_types::instances::FileListing;

    use super::*;

    #[tokio::test(flavor = "current_thread")]
    async fn only_the_owning_node_can_answer() {
        let relay = std::sync::Arc::new(Relay::default());
        let (owner, other) = (NodeId::generate(), NodeId::generate());
        let instance = InstanceId::generate();
        let caller = {
            let relay = relay.clone();
            tokio::spawn(async move {
                relay
                    .call(
                        owner,
                        instance,
                        1,
                        Task::ListFiles {
                            path: String::new(),
                        },
                    )
                    .await
            })
        };
        let mut requests = Vec::new();
        while requests.is_empty() {
            tokio::task::yield_now().await;
            assert!(relay.exchange(other, Vec::new()).unwrap().is_empty());
            requests = relay.exchange(owner, Vec::new()).unwrap();
        }
        let answer = |id| Response {
            id,
            outcome: Outcome::Listing {
                listing: FileListing::default(),
            },
        };
        // A foreign node cannot complete it, the owner can.
        let forged = Response {
            id: requests[0].id,
            outcome: Outcome::Failed {
                code: ErrorCode::NotFound,
            },
        };
        relay.exchange(other, vec![forged]).unwrap();
        relay.exchange(owner, vec![answer(requests[0].id)]).unwrap();
        assert_eq!(
            caller.await.unwrap().unwrap(),
            Outcome::Listing {
                listing: FileListing::default()
            }
        );
        assert!(relay.lock().unwrap().waiting.is_empty());
    }
}
