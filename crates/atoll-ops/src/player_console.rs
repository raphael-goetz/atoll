//! Shared delivery receipt and seat checks for private HUD, menu and scene
//! commands on one running instance.

use atoll_control::{Boundary, Change, Prepared, admission};
use atoll_store::{ReadTransaction, Store};
use atoll_types::{
    ApiError, ErrorCode, PlayerId, Timestamp,
    instances::{ConsoleCommand, ConsoleReceipt},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// How far the command got when the operation answered.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum State {
    /// Waits for the server. Nothing has changed on the player's screen yet.
    Queued,
}

/// Acceptance for delivery, not proof that the player saw anything.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub(crate) struct Receipt {
    #[serde(flatten)]
    queued: ConsoleReceipt,
    /// Always `queued`: the server runs the command after this answer.
    state: State,
    /// Where a later rejection by the server becomes visible.
    rejection: String,
}

/// Queue one line only if every viewer has a confirmed seat on that instance.
pub(crate) fn queue(
    line: ConsoleCommand,
    players: &[PlayerId],
    tx: &impl ReadTransaction,
    store: &Store,
    scope: Boundary,
    now: Timestamp,
) -> Result<Prepared<Receipt>, ApiError> {
    let (network, target) = (line.network_id, (line.instance_id, line.generation));
    let prepared = line.preview(tx, store, scope, now)?;
    for &player in players {
        if admission::on_instance(tx, network, player, target, now)? {
            continue;
        }
        // The directory lists a player on the server they are joining. Do not
        // send its reader back there.
        if admission::arriving(tx, network, player, target, now)? {
            // Not `retryable`: on an apply that means an unknown outcome.
            let mut error = ApiError::new(
                ErrorCode::Conflict,
                "The player has not arrived on this instance yet. Try again in a moment",
            );
            error.details = json!({"reason": "arriving"});
            return Err(error.with_guidance("Nothing was queued. Plan again in a moment."));
        }
        return Err(ApiError::new(
            ErrorCode::Conflict,
            "The player is not on this instance. Find the current one with player.directory",
        ));
    }
    Ok(prepared.map(|queued| Receipt {
        queued,
        state: State::Queued,
        rejection: "The server logs a rejection as a warning. Read it with instance.logs".into(),
    }))
}
