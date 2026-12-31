//! A reviewed reward is claimable once per network, player and permanent
//! reward ID. Changing its revision or adding a second button cannot mint
//! another payment. The original delivery can still recover its answer.

use atoll_control::{
    ClickOutcome,
    settlement::{
        Answer, Caller, DeliveryRequest, interaction::Interaction, ledger::Ledger, receipts,
    },
};
use atoll_kraken::{
    Kraken, ReleaseManifest,
    builtin::{REWARD, Reward, VERSION},
};
use atoll_ops::{
    PrincipalKind, Risk,
    audit::{AuditMetadata, AuditRow, Outcome},
};
use atoll_store::{BlobId, ReadTransaction, Storage, Store, WriteTransaction, WriteTx};
use atoll_types::{AccountId, ApiError, ContentId, ErrorCode, NetworkId, OperationId, Timestamp};
use serde_json::{Value, json};

use super::{ACTOR, released_entry};
use crate::{AccountState, Scope, accounts::ACCOUNTS, audit, roles};

const OPERATION: &str = "menu.reward";
const LIMIT: u64 = 10_000;

#[derive(Debug)]
pub(super) struct Claim {
    publisher: AccountId,
    generation: u64,
    reward: Reward,
}

impl Claim {
    pub(super) fn load(
        cms: &Kraken,
        manifest: &ReleaseManifest,
        reward: ContentId,
    ) -> Result<Option<Self>, ApiError> {
        if !manifest.content.get(&reward).is_some_and(|row| {
            row.schema == REWARD && row.schema_version == VERSION && !row.tombstone
        }) {
            return Ok(None);
        }
        let Some(payload) = released_entry(cms, manifest, reward, REWARD)? else {
            return Ok(None);
        };
        let reward = serde_json::from_value(payload)
            .map_err(|_| ApiError::new(ErrorCode::InvalidInput, "Check the released reward"))?;
        Ok(Some(Self {
            publisher: cms.release_audit(manifest.release)?.publisher,
            generation: manifest.generation,
            reward,
        }))
    }

    fn authorized(&self, tx: &WriteTx, network: NetworkId) -> Result<bool, ApiError> {
        let Some(account) = tx.get(ACCOUNTS, &self.publisher)?.map(|row| row.value) else {
            return Ok(false);
        };
        if account.state != AccountState::Active || account.password_expires_at.is_some() {
            return Ok(false);
        }
        let grants = roles::grants(tx, &account.assignments, Some(&Scope::Network(network)))?;
        Ok(grants.contains("content.publish") && grants.contains("rewards.settle"))
    }

    pub(super) fn settle(
        &self,
        store: &Store,
        interaction: Interaction,
    ) -> Result<ClickOutcome, ApiError> {
        let network = interaction.network;
        let player = interaction.player;
        let reward = interaction.pins.root.id;
        let request = DeliveryRequest {
            network,
            generation: self.generation,
            consumer: OPERATION.into(),
            trigger: interaction.event.clone(),
            caller: Caller::Player(player),
            subject: Some(player),
            pins: Some(interaction.pins.clone()),
            arguments: json!({}),
        };
        let enrolment = BlobId::digest(format!("menu/{network}/{player}/{reward}").as_bytes());
        let outcome = store.write(|tx| {
            interaction.recheck(tx)?;
            if !self.authorized(tx, network)? {
                return Ok(ClickOutcome::NotApproved);
            }
            if receipts::replay(tx, &request)?.is_some() {
                return Ok(ClickOutcome::Done);
            }
            let now = Timestamp::now();
            let ms = u64::try_from(now.into_jiff().as_millisecond())
                .map_err(|_| ApiError::new(ErrorCode::Unavailable, "Check the network clock"))?;
            let movements = Ledger::new(network, "atoll.menu", LIMIT, ms).pay(
                tx,
                &enrolment.to_string(),
                "claim",
                &player.to_string(),
                &self.reward,
            )?;
            if movements.is_empty() {
                // They got it from another button or on another day. Nobody
                // reads that it worked when nothing moves.
                return Ok(ClickOutcome::Failed);
            }
            let answer = Answer {
                output: Value::Null,
                messages: Vec::new(),
                movements,
            };
            receipts::save(tx, &request, &answer, now)?;
            let request_id = OperationId::generate();
            audit::append(
                tx,
                AuditRow {
                    actor: format!("{ACTOR}:{network}"),
                    kind: PrincipalKind::Local,
                    delegation: None,
                    operation: OPERATION.into(),
                    scope: format!("network:{network}"),
                    target: reward.to_string(),
                    request_id,
                    timestamp: now,
                    outcome: Outcome::Success,
                    metadata: AuditMetadata {
                        risk: Some(Risk::Write),
                        approved_by: Some(self.publisher.to_string()),
                        ..Default::default()
                    },
                },
            )?;
            tx.append("operation.applied", (OPERATION, request_id))?;
            Ok(ClickOutcome::Done)
        });
        // Convert refusals only after the transaction has rolled back.
        match outcome.map_err(ApiError::from) {
            Err(error) if matches!(error.code, ErrorCode::Forbidden | ErrorCode::Unavailable) => {
                Ok(ClickOutcome::NotApproved)
            }
            other => other,
        }
    }
}
