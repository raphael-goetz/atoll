//! Linking a Minecraft player to a Discord account with a verified code.
//!
//! 1. The player asks for a code from a linked session (`discord.link.request`).
//!    The code is shown once, lives ten minutes and replaces any earlier code
//!    of that player.
//! 2. The network's Discord integration, with an API token that holds the
//!    `discord.link` grant (never a signed-in session),
//!    submits the code together with the player it was given to and the
//!    Discord account that typed it (`discord.link.confirm`).
//!
//! The code is single-use and bound to the player who asked for it: a used,
//! expired, unknown or foreign code is refused with the same message. Only a
//! keyed digest of the code is stored. The player can remove the link at any
//! time with `discord.link.remove`.

use std::time::Duration;

use atoll_store::{ReadTransaction, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode, NetworkId, Timestamp, players::PlayerRef};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Context, Impact, Mutation, Operation, Preview, PrincipalKind, RegistrationError, Registry,
    Risk, cases,
};

/// Grant of the Discord integration that confirms codes.
pub const LINK: &str = "discord.link";
/// How long a code stays valid.
pub const CODE_LIFETIME: Duration = Duration::from_secs(600);
const ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const CODE_LEN: usize = 8;

/// Player-data tables of this module, for the privacy registry.
pub const TABLES: &[&str] = &[
    "discord.codes",
    "discord.player_codes",
    "discord.links",
    "discord.accounts",
];

const CODES: Table<String, Code> = Table::new("discord.codes", 1);
const PLAYER_CODES: Table<(NetworkId, PlayerRef), String> = Table::new("discord.player_codes", 1);
const LINKS: Table<(NetworkId, PlayerRef), Link> = Table::new("discord.links", 1);
const ACCOUNTS: Table<(NetworkId, String), PlayerRef> = Table::new("discord.accounts", 1);

#[derive(Clone, Serialize, Deserialize)]
struct Code {
    network: NetworkId,
    player: PlayerRef,
    expires_at: Timestamp,
}

/// A confirmed link.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Link {
    /// Discord account ID (a numeric snowflake).
    pub discord_user: String,
    /// Confirmation time.
    pub linked_at: Timestamp,
}

fn refused() -> ApiError {
    ApiError::new(ErrorCode::Forbidden, "Link code invalid or expired")
}

fn digest(network: NetworkId, code: &str) -> String {
    let normalized: String = code
        .trim()
        .chars()
        .filter(|c| *c != '-')
        .map(|c| c.to_ascii_uppercase())
        .collect();
    let mut hash = blake3::Hasher::new_derive_key("atoll.discord.link.v1");
    hash.update(network.to_string().as_bytes());
    hash.update(&[0]);
    hash.update(normalized.as_bytes());
    hash.finalize().to_hex().to_string()
}

fn generate() -> Result<String, ApiError> {
    let mut bytes = [0u8; CODE_LEN];
    getrandom::fill(&mut bytes)
        .map_err(|_| ApiError::new(ErrorCode::Unavailable, "No randomness available"))?;
    Ok(bytes
        .iter()
        .map(|b| ALPHABET[usize::from(b & 31)] as char)
        .collect())
}

fn valid_snowflake(id: &str) -> bool {
    (17..=20).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit())
}

/// Issue a fresh code for `player`, replacing any earlier one.
pub fn issue(
    tx: &mut WriteTx,
    network: NetworkId,
    player: PlayerRef,
    now: Timestamp,
) -> Result<Issued, ApiError> {
    let code = generate()?;
    let expires_at = now
        .checked_add(CODE_LIFETIME)
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "Clock out of range"))?;
    if let Some(previous) = tx.get(PLAYER_CODES, &(network, player))? {
        tx.delete(CODES, &previous.value, None)?;
    }
    let key = digest(network, &code);
    tx.put(
        CODES,
        &key,
        &Code {
            network,
            player,
            expires_at,
        },
        None,
    )?;
    tx.put(PLAYER_CODES, &(network, player), &key, None)?;
    Ok(Issued { code, expires_at })
}

/// Redeem a code for `player`. Consumes the code on success only.
pub fn redeem(
    tx: &mut WriteTx,
    network: NetworkId,
    code: &str,
    player: PlayerRef,
    discord_user: &str,
    now: Timestamp,
) -> Result<Link, ApiError> {
    if !valid_snowflake(discord_user) {
        return Err(ApiError::new(
            ErrorCode::InvalidInput,
            "Use a numeric Discord account ID",
        ));
    }
    let key = digest(network, code);
    let stored = tx.get(CODES, &key)?.ok_or_else(refused)?.value;
    if stored.network != network || stored.player != player || now >= stored.expires_at {
        return Err(refused());
    }
    tx.delete(CODES, &key, None)?;
    tx.delete(PLAYER_CODES, &(network, player), None)?;
    let account = (network, discord_user.to_owned());
    if let Some(owner) = tx.get(ACCOUNTS, &account)?
        && owner.value != player
    {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            "This Discord account is linked to another player",
        ));
    }
    if let Some(old) = tx.get(LINKS, &(network, player))? {
        tx.delete(ACCOUNTS, &(network, old.value.discord_user), None)?;
    }
    let link = Link {
        discord_user: discord_user.to_owned(),
        linked_at: now,
    };
    tx.put(LINKS, &(network, player), &link, None)?;
    tx.put(ACCOUNTS, &account, &player, None)?;
    Ok(link)
}

/// The confirmed link of a player, if any.
pub fn link(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: PlayerRef,
) -> Result<Option<Link>, ApiError> {
    Ok(tx.get(LINKS, &(network, player))?.map(|row| row.value))
}

/// Remove every Discord record of a player, for unlinking and erasure.
pub fn erase(tx: &mut WriteTx, network: NetworkId, player: PlayerRef) -> Result<bool, ApiError> {
    if let Some(code) = tx.get(PLAYER_CODES, &(network, player))? {
        tx.delete(CODES, &code.value, None)?;
        tx.delete(PLAYER_CODES, &(network, player), None)?;
    }
    let Some(link) = tx.get(LINKS, &(network, player))? else {
        return Ok(false);
    };
    tx.delete(ACCOUNTS, &(network, link.value.discord_user), None)?;
    tx.delete(LINKS, &(network, player), None)?;
    Ok(true)
}

/// Whether the player has a link or an open code.
pub fn discover(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: PlayerRef,
) -> Result<bool, ApiError> {
    Ok(tx.get(LINKS, &(network, player))?.is_some()
        || tx.get(PLAYER_CODES, &(network, player))?.is_some())
}

/// Codes past their lifetime, for retention previews.
pub fn expired_codes(tx: &impl ReadTransaction, now: Timestamp) -> Result<usize, ApiError> {
    let mut count = 0;
    tx.visit(CODES, |_, row| {
        if row.value.expires_at <= now {
            count += 1;
        }
        Ok(())
    })?;
    Ok(count)
}

/// Delete codes past their lifetime and their player index.
pub fn purge_expired(tx: &mut WriteTx, now: Timestamp) -> Result<usize, ApiError> {
    let mut expired = Vec::new();
    tx.visit(CODES, |key, row| {
        if row.value.expires_at <= now {
            expired.push((key, row.value));
        }
        Ok(())
    })?;
    for (key, code) in &expired {
        tx.delete(CODES, key, None)?;
        let index = (code.network, code.player);
        if tx
            .get(PLAYER_CODES, &index)?
            .is_some_and(|row| &row.value == key)
        {
            tx.delete(PLAYER_CODES, &index, None)?;
        }
    }
    Ok(expired.len())
}

/// Input of `discord.link.request`.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RequestInput {}

/// A fresh code. Shown once.
#[derive(Serialize, JsonSchema)]
pub struct Issued {
    /// Eight characters to type in Discord. Single-use.
    pub code: String,
    /// The code is refused from this instant.
    pub expires_at: Timestamp,
}

struct Request;

impl Operation for Request {
    type Input = RequestInput;
    type Output = Issued;
    const NAME: &'static str = "discord.link.request";
    const SUMMARY: &'static str = "Get a code that links your Discord account";
    const DESCRIPTION: &'static str = "Linked players only. Returns a single-use code that expires after ten minutes and replaces any earlier code. Type it in the network's Discord integration together with your player.";
    const RISK: Risk = Risk::Write;
    const CAPABILITY: &'static str = "social.write";
    const IDEMPOTENT: bool = false;
}

impl Mutation for Request {
    const ONE_TIME_OUTPUT: bool = true;
    const PRIVATE_EVENTS: bool = true;

    fn preview(
        &self,
        ctx: &Context,
        _: &RequestInput,
        _: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let (_, player) = cases::player(ctx)?;
        Ok(Preview {
            observed: json!(player),
            impact: Impact {
                changes: json!({ "code": "issued" }),
                resources: vec!["discord.links".into()],
                ..Impact::default()
            },
        })
    }

    fn apply(&self, ctx: &Context, _: RequestInput, tx: &mut WriteTx) -> Result<Issued, ApiError> {
        let (network, player) = cases::player(ctx)?;
        issue(tx, network, player, Timestamp::now())
    }
}

/// Input of `discord.link.confirm`.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConfirmInput {
    /// The code the player typed.
    pub code: String,
    /// The player the code was issued to.
    pub player: PlayerRef,
    /// Discord account that typed the code.
    pub discord_user: String,
}

/// Only an API token speaks for the integration. A signed-in person, the owner
/// included, could otherwise bind any Discord account with a code they learned.
fn integration(ctx: &Context) -> Result<NetworkId, ApiError> {
    if ctx.principal.kind() != PrincipalKind::Api {
        return Err(ApiError::new(
            ErrorCode::Forbidden,
            "Only an API token can confirm a Discord link, not a signed-in session. Issue one for the network's Discord integration with token.create and confirm with it",
        ));
    }
    Ok(cases::staff(ctx)?.0)
}

struct Confirm;

impl Operation for Confirm {
    type Input = ConfirmInput;
    type Output = Link;
    const NAME: &'static str = "discord.link.confirm";
    const SUMMARY: &'static str = "Confirm a Discord link code for a player";
    const DESCRIPTION: &'static str = "For the network's Discord integration, with its API token; signed-in sessions are refused. Links the Discord account to the player only if the code was issued to that player, is unused and has not expired. Every refused code returns the same message.";
    const RISK: Risk = Risk::Write;
    const CAPABILITY: &'static str = LINK;
    const IDEMPOTENT: bool = false;
}

impl Mutation for Confirm {
    const SENSITIVE_INPUT: bool = true;
    const PRIVATE_EVENTS: bool = true;

    fn normalized_input(input: &ConfirmInput, _: &Value) -> Result<Value, ApiError> {
        Ok(json!({
            "code": blake3::hash(input.code.as_bytes()).to_hex().to_string(),
            "player": input.player,
            "discord_user": blake3::hash(input.discord_user.as_bytes()).to_hex().to_string(),
        }))
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &ConfirmInput,
        _: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        integration(ctx)?;
        Ok(Preview {
            observed: json!(input.player),
            impact: Impact {
                changes: json!({ "link": "discord" }),
                resources: vec!["discord.links".into()],
                ..Impact::default()
            },
        })
    }

    fn apply(
        &self,
        ctx: &Context,
        input: ConfirmInput,
        tx: &mut WriteTx,
    ) -> Result<Link, ApiError> {
        let network = integration(ctx)?;
        redeem(
            tx,
            network,
            &input.code,
            input.player,
            &input.discord_user,
            Timestamp::now(),
        )
    }
}

/// Input of `discord.link.remove`.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoveInput {}

/// Whether a link existed.
#[derive(Serialize, JsonSchema)]
pub struct Removed {
    /// False when there was nothing to remove.
    pub removed: bool,
}

struct Remove;

impl Operation for Remove {
    type Input = RemoveInput;
    type Output = Removed;
    const NAME: &'static str = "discord.link.remove";
    const SUMMARY: &'static str = "Remove your Discord link";
    const DESCRIPTION: &'static str =
        "Linked players only. Deletes the Discord link and any open code.";
    const RISK: Risk = Risk::Write;
    const CAPABILITY: &'static str = "social.write";
    const IDEMPOTENT: bool = true;
}

impl Mutation for Remove {
    const PRIVATE_EVENTS: bool = true;

    fn preview(
        &self,
        ctx: &Context,
        _: &RemoveInput,
        _: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let (_, player) = cases::player(ctx)?;
        Ok(Preview {
            observed: json!(player),
            impact: Impact {
                changes: json!({ "link": "removed" }),
                resources: vec!["discord.links".into()],
                ..Impact::default()
            },
        })
    }

    fn apply(&self, ctx: &Context, _: RemoveInput, tx: &mut WriteTx) -> Result<Removed, ApiError> {
        let (network, player) = cases::player(ctx)?;
        Ok(Removed {
            removed: erase(tx, network, player)?,
        })
    }
}

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_mutation(Request)?;
    registry.register_mutation(Confirm)?;
    registry.register_mutation(Remove)
}

#[cfg(test)]
mod tests {
    use atoll_store::{Storage, Store};

    use super::*;

    const DISCORD: &str = "123456789012345678";

    fn open() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        (dir, store)
    }

    #[test]
    fn linking_needs_the_code_of_the_same_player_and_uses_it_once() {
        let (_dir, store) = open();
        let network = NetworkId::generate();
        let (player, other) = (PlayerRef::generate(), PlayerRef::generate());
        let now = Timestamp::now();
        let issued = store
            .write(|tx| Ok(issue(tx, network, player, now)?))
            .unwrap();
        assert_eq!(issued.code.len(), CODE_LEN);
        let attempt = |code: &str, who: PlayerRef| {
            store
                .write(|tx| Ok(redeem(tx, network, code, who, DISCORD, now)))
                .unwrap()
        };
        let forbidden = |result: Result<Link, ApiError>| {
            assert_eq!(result.err().map(|e| e.code), Some(ErrorCode::Forbidden));
        };
        forbidden(attempt("WRONG234", player));
        forbidden(attempt(&issued.code, other));
        let link = attempt(&issued.code.to_lowercase(), player).unwrap();
        assert_eq!(link.discord_user, DISCORD);
        forbidden(attempt(&issued.code, player));
        let stored = store
            .read(|tx| Ok(super::link(tx, network, player)?))
            .unwrap();
        assert_eq!(stored, Some(link));
        assert!(store.write(|tx| Ok(erase(tx, network, player)?)).unwrap());
        assert_eq!(
            store
                .read(|tx| Ok(super::link(tx, network, player)?))
                .unwrap(),
            None
        );
    }

    #[test]
    fn expired_and_replaced_codes_are_refused() {
        let (_dir, store) = open();
        let network = NetworkId::generate();
        let player = PlayerRef::generate();
        let now = Timestamp::now();
        let first = store
            .write(|tx| Ok(issue(tx, network, player, now)?))
            .unwrap();
        let second = store
            .write(|tx| Ok(issue(tx, network, player, now)?))
            .unwrap();
        let late = now.checked_add(CODE_LIFETIME).unwrap();
        let refused = |code: &str, at| {
            store
                .write(|tx| Ok(redeem(tx, network, code, player, DISCORD, at)))
                .unwrap()
                .err()
                .map(|e| e.code)
        };
        assert_eq!(refused(&first.code, now), Some(ErrorCode::Forbidden));
        assert_eq!(refused(&second.code, late), Some(ErrorCode::Forbidden));
        let other_network = store
            .write(|tx| Ok(issue(tx, NetworkId::generate(), player, now)?))
            .unwrap();
        assert_eq!(
            refused(&other_network.code, now),
            Some(ErrorCode::Forbidden)
        );
    }
}
