//! Starting and following a bot test. Every start in Studio goes through
//! here, so that two clicks or two tabs share one test of the same version.
use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode, NetworkId, OperationId, Plan, ReleaseId};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{model::Game, versions::DraftId};
use crate::instances::read;

pub(super) const TEST: &str = "game.test";

#[derive(Clone, Debug, Deserialize)]
pub(super) struct Job {
    pub job_id: String,
    pub operation: String,
    pub state: String,
    pub progress: u8,
    pub diagnostic: Option<ApiError>,
}

impl Job {
    pub(super) fn finished(&self) -> bool {
        !matches!(self.state.as_str(), "queued" | "running")
    }
}

/// The caller's own jobs, newest first.
async fn tests(client: &Client) -> Result<Vec<Job>, ApiError> {
    let mut jobs: Vec<Job> = read(client, "job.list", &json!({})).await?;
    jobs.retain(|job| job.operation == TEST);
    Ok(jobs)
}

/// The unfinished tests. Jobs do not name their game.
pub(super) async fn unfinished(client: &Client) -> Result<Vec<Value>, ApiError> {
    let jobs = tests(client).await?.into_iter();
    Ok(jobs
        .filter(|job| !job.finished())
        .map(|job| json!({"job_id":job.job_id}))
        .collect())
}

/// The unfinished test, if there is exactly one.
pub(super) async fn running(client: &Client) -> Result<Option<Value>, ApiError> {
    let mut open = unfinished(client).await?;
    let only = open.pop();
    Ok(only.filter(|_| open.is_empty()))
}

/// The same version in the same condition gives the same identity, and the
/// server accepts each identity once for an account. A finished test adds a
/// report and a broken one a failed job, so testing again is a new request.
fn identity(network: Option<NetworkId>, game: &Game, broken: Option<&str>) -> OperationId {
    let about = json!([
        network,
        game.key,
        game.candidate,
        game.draft_id,
        game.release_id,
        game.reports.first().map(|report| &report.id),
        broken,
    ]);
    let digest = blake3::derive_key("atoll studio game test v1", about.to_string().as_bytes());
    let mut random = [0; 16];
    random[6..].copy_from_slice(&digest[..10]);
    // The time only has to be stable. Use that of the version under test.
    let draft = game
        .draft_id
        .as_ref()
        .and_then(|id| id.parse::<DraftId>().ok());
    let release = game
        .release_id
        .as_ref()
        .and_then(|id| id.parse::<ReleaseId>().ok());
    let time = draft
        .map(|id| id.into_ulid().timestamp_ms())
        .or_else(|| release.map(|id| id.into_ulid().timestamp_ms()))
        .unwrap_or_default();
    OperationId::from_ulid(((u128::from(time) << 80) | u128::from_be_bytes(random)).into())
}

/// Start the planned test. `None` means that the same version is already
/// being tested, and [`unfinished`] or a new report shows how that goes.
pub(super) async fn start(
    client: &Client,
    network: Option<NetworkId>,
    game: &Game,
    plan: &Plan,
) -> Result<Option<Value>, ApiError> {
    let jobs = tests(client).await?;
    let broken = jobs
        .iter()
        .find(|job| job.finished() && job.state != "committed")
        .map(|job| job.job_id.as_str());
    let id = identity(network, game, broken);
    let input = json!({"key":game.key});
    match client
        .apply::<Value>(TEST, &input, plan.plan_id, Some(id))
        .await
    {
        Ok(receipt) => Ok(Some(receipt.output)),
        Err(error)
            if error.code == ErrorCode::Conflict
                && error.message.starts_with("Request ID already used") =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::games::model::tests::game;

    #[test]
    fn only_another_version_or_a_finished_test_makes_a_new_request() {
        let network = Some(NetworkId::generate());
        let mut game = game();
        game.draft_id = Some(DraftId::generate().to_string());
        let first = identity(network, &game, None);
        assert_eq!(first, identity(network, &game.clone(), None));
        assert_ne!(first, identity(Some(NetworkId::generate()), &game, None));
        assert_ne!(first, identity(network, &game, Some("job")));
        let mut other = game.clone();
        other.candidate = Some(json!({"world":"second"}));
        assert_ne!(first, identity(network, &other, None));
        let mut other = game.clone();
        other.reports.push(
            serde_json::from_value(json!({
                "id":"result","suite":"template","finished_at":"now","levels":[],"problems":[]
            }))
            .unwrap(),
        );
        assert_ne!(first, identity(network, &other, None));
        // Renaming the game changes nothing that bots could notice.
        let mut other = game.clone();
        other.name = "Hill at Dawn".into();
        assert_eq!(first, identity(network, &other, None));
    }
}
