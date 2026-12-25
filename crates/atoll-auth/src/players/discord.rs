//! Discord as a provider of external links, with proof of both accounts.
//!
//! 1. The player types `/link discord` in the game. The live game session
//!    proves the Minecraft account and gets a code bound to that player. It
//!    is shown once, works once and lives ten minutes.
//! 2. The player types the code into the slash command `/link` of the
//!    network's own Discord application. Discord sends that interaction to
//!    this network's endpoint, signed with the application's Ed25519 key.
//!    The signature proves the Discord account that typed the code.
//!
//! Atoll stores the application's public key, which an admin sets with
//! `discord.configure`, and no Discord token. Without a key nothing is
//! accepted and no code is issued. The link itself is an ordinary external
//! link (`links.rs`): the same uniqueness, audit, privacy and unlinking
//! rules apply.

use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

use atoll_ops::{
    Context, Mutation, Operation, Preview, ReadOperation, RegistrationError, Registry, Risk,
};
use atoll_store::{ReadTransaction, Storage, Table, WriteTransaction, WriteTx};
use atoll_types::{
    ApiError, ErrorCode, NetworkId, Timestamp,
    players::{AccountLink, ExternalAccount},
};
use ring::signature::{ED25519, UnparsedPublicKey};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use subtle::ConstantTimeEq;

use super::{
    DISCORD_CODES, PROFILES, Subject, VerifiedExternal, links, operations::network, random, record,
};
use crate::{Authenticator, Service, denied, invalid, preview};

/// Provider name of Discord links. Only a signed interaction asserts it.
pub(super) const PROVIDER: &str = "discord";
/// How long a code from the game stays valid.
pub const CODE_LIFETIME: Duration = Duration::from_secs(600);
/// Largest accepted distance between Discord's timestamp and this host's clock.
pub const MAX_SKEW: Duration = Duration::from_secs(60);
const MANAGE: &str = "discord.manage";
const ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const CODE_LEN: usize = 10;

/// The Discord application of each network. Holds no player data.
const APPLICATIONS: Table<NetworkId, Application> = Table::new("discord.applications", 1);

#[derive(Clone, Serialize, Deserialize)]
struct Application {
    /// Lowercase hexadecimal Ed25519 public key.
    public_key: String,
    configured_at: Timestamp,
}

/// An open code of one player. The code itself is never stored.
#[derive(Serialize, Deserialize)]
pub(super) struct Code {
    pub(super) digest: [u8; 32],
    pub(super) expires_at: Timestamp,
}

fn digest(network: NetworkId, code: &str) -> [u8; 32] {
    let mut hash = blake3::Hasher::new_derive_key("atoll discord link code v2");
    hash.update(network.to_string().as_bytes());
    hash.update(&[0]);
    hash.update(code.trim().to_ascii_uppercase().as_bytes());
    *hash.finalize().as_bytes()
}

fn linked(tx: &impl ReadTransaction, subject: Subject) -> Result<Option<AccountLink>, ApiError> {
    Ok(links::accounts(tx, subject)?
        .into_iter()
        .find(|link| link.account.provider == PROVIDER))
}

/// Answer `/link discord` of a live game session. A new code replaces the
/// player's earlier one.
pub(super) fn issue(
    tx: &mut WriteTx,
    subject: Subject,
    now: Timestamp,
) -> Result<String, ApiError> {
    if let Some(link) = linked(tx, subject)? {
        // Enough to recognize an account that is not yours.
        let id = link.account.subject;
        let tail = &id[id.len().saturating_sub(4)..];
        return Ok(format!(
            "This character is linked to the Discord account whose ID ends in {tail}. \
             Type /link discord remove to undo it."
        ));
    }
    if tx.get(APPLICATIONS, &subject.network)?.is_none() {
        return Ok("Discord linking is not set up on this network.".into());
    }
    let code: String = random::<CODE_LEN>()?
        .iter()
        .map(|byte| char::from(ALPHABET[usize::from(byte % 32)]))
        .collect();
    let row = Code {
        digest: digest(subject.network, &code),
        expires_at: now.checked_add(CODE_LIFETIME).ok_or_else(denied)?,
    };
    tx.put(DISCORD_CODES, &subject, &row, None)?;
    Ok(format!(
        "Your code is {code}. Within 10 minutes, type it into the /link command on this \
         network's Discord server. It works once. Show it to nobody: whoever types it links \
         their own Discord account to this character."
    ))
}

/// Answer `/link discord remove`. Ends every session that depends on the link.
pub(super) fn remove(tx: &mut WriteTx, subject: Subject) -> Result<String, ApiError> {
    let open = tx.delete(DISCORD_CODES, &subject, None)?;
    if links::unlink(tx, subject, PROVIDER)? {
        record(tx, subject, "player.unlink.discord")?;
        return Ok("This character is no longer linked to a Discord account.".into());
    }
    Ok(if open {
        "Your open code no longer works. No Discord account was linked.".into()
    } else {
        "This character is not linked to a Discord account.".into()
    })
}

/// Consume a code. Unknown, used, expired and foreign codes are all absent.
fn redeem(
    tx: &mut WriteTx,
    network: NetworkId,
    code: &str,
    now: Timestamp,
) -> Result<Option<Subject>, ApiError> {
    let presented = digest(network, code);
    let (mut found, mut gone) = (None, Vec::new());
    tx.visit(DISCORD_CODES, |subject: Subject, row| {
        if row.value.expires_at <= now {
            gone.push(subject);
        } else if subject.network == network && bool::from(row.value.digest.ct_eq(&presented)) {
            found = Some(subject);
        }
        Ok(())
    })?;
    gone.extend(found);
    for subject in gone {
        tx.delete(DISCORD_CODES, &subject, None)?;
    }
    Ok(found)
}

/// One request as it arrived at a network's interaction endpoint.
pub struct SignedInteraction<'a> {
    /// The `X-Signature-Ed25519` header.
    pub signature: &'a str,
    /// The `X-Signature-Timestamp` header.
    pub timestamp: &'a str,
    /// The exact body bytes.
    pub body: &'a [u8],
}

/// An interaction whose signature and age were checked.
pub enum Interaction {
    /// Discord tests the endpoint.
    Ping,
    /// A Discord user typed the slash command.
    Link(Box<LinkCommand>),
    /// Signed, but not the command this endpoint serves.
    Unknown,
}

/// The slash command `/link code:<code>` with the proven account behind it.
pub struct LinkCommand {
    external: VerifiedExternal,
    code: String,
}

impl LinkCommand {
    /// Proof of the Discord account, for [Authenticator::linked_session].
    pub fn external(&self) -> &VerifiedExternal {
        &self.external
    }

    /// The Discord account ID, for a limit on attempts. Keep it out of logs.
    pub fn user(&self) -> &str {
        &self.external.account().1.subject
    }
}

/// What the endpoint may tell the Discord user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkReply {
    /// The code was consumed and both accounts are linked. Holds the name of
    /// the character: its player gave the code away, and the Discord user
    /// must be able to see a character that is not theirs.
    Linked(String),
    /// This Discord account already has a link in this network. Decided
    /// before the code is looked at, so it says nothing about the code.
    AlreadyLinked,
    /// The code is unknown, used, expired or from elsewhere. Never say which.
    Refused,
}

#[derive(Deserialize)]
struct Payload {
    #[serde(rename = "type")]
    kind: u8,
    data: Option<CommandData>,
    /// Present in a server.
    member: Option<Member>,
    /// Present in a direct message.
    user: Option<User>,
}

#[derive(Deserialize)]
struct CommandData {
    name: Option<String>,
    #[serde(default)]
    options: Vec<CommandOption>,
}

#[derive(Deserialize)]
struct CommandOption {
    name: String,
    #[serde(default)]
    value: Value,
}

#[derive(Deserialize)]
struct Member {
    user: Option<User>,
}

#[derive(Deserialize)]
struct User {
    id: String,
}

const PING: u8 = 1;
const APPLICATION_COMMAND: u8 = 2;

fn snowflake(id: &str) -> bool {
    (1..=20).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit())
}

fn hexadecimal<const N: usize>(text: &str) -> Option<[u8; N]> {
    let text = text.as_bytes();
    if text.len() != N * 2 {
        return None;
    }
    let digit = |byte: u8| char::from(byte).to_digit(16);
    let mut bytes = [0; N];
    for (byte, pair) in bytes.iter_mut().zip(text.as_chunks::<2>().0) {
        *byte = u8::try_from(digit(pair[0])? * 16 + digit(pair[1])?).ok()?;
    }
    Some(bytes)
}

/// At most one clock warning a minute, for all networks of this host.
const WARN_EVERY: Duration = Duration::from_secs(60);
static WARNED: Mutex<Option<Instant>> = Mutex::new(None);

fn due(last: &Mutex<Option<Instant>>, now: Instant) -> bool {
    let Ok(mut last) = last.lock() else {
        return false;
    };
    if last.is_some_and(|last| now.saturating_duration_since(last) < WARN_EVERY) {
        return false;
    }
    *last = Some(now);
    true
}

fn check(
    network: NetworkId,
    application: &Application,
    request: &SignedInteraction<'_>,
    now: Timestamp,
) -> Result<(), ApiError> {
    let key: [u8; 32] = hexadecimal(&application.public_key).ok_or_else(denied)?;
    let signature: [u8; 64] = hexadecimal(request.signature).ok_or_else(denied)?;
    // The signature covers the timestamp text, so parse it only afterwards.
    let mut message = Vec::with_capacity(request.timestamp.len() + request.body.len());
    message.extend_from_slice(request.timestamp.as_bytes());
    message.extend_from_slice(request.body);
    UnparsedPublicKey::new(&ED25519, key)
        .verify(&message, &signature)
        .map_err(|_| denied())?;
    let sent: i64 = request.timestamp.parse().map_err(|_| denied())?;
    let offset_seconds = sent.saturating_sub(now.into_jiff().as_second());
    if offset_seconds.unsigned_abs() > MAX_SKEW.as_secs() {
        // Only the application's own requests get here, so this is a replay
        // or a wrong clock, and an operator can tell the two apart.
        if due(&WARNED, Instant::now()) {
            tracing::warn!(
                %network,
                offset_seconds,
                "Refused a signed Discord interaction with an old or future timestamp"
            );
        }
        return Err(denied());
    }
    Ok(())
}

impl Authenticator {
    /// Check an interaction against the network's configured application.
    /// Fails with `not_found` while the network has none, and with
    /// `unauthorized` for a wrong signature or a stale timestamp.
    pub fn verify_discord(
        &self,
        network: NetworkId,
        request: &SignedInteraction<'_>,
    ) -> Result<Interaction, ApiError> {
        let application = self
            .store
            .read(|tx| tx.get(APPLICATIONS, &network))?
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "Discord is not set up"))?
            .value;
        check(network, &application, request, Timestamp::now())?;
        let payload: Payload =
            serde_json::from_slice(request.body).map_err(|_| invalid("Unknown interaction"))?;
        match payload.kind {
            PING => return Ok(Interaction::Ping),
            APPLICATION_COMMAND => {}
            _ => return Ok(Interaction::Unknown),
        }
        let Some(data) = payload
            .data
            .filter(|data| data.name.as_deref() == Some("link"))
        else {
            return Ok(Interaction::Unknown);
        };
        let user = payload
            .member
            .and_then(|member| member.user)
            .or(payload.user)
            .filter(|user| snowflake(&user.id))
            .ok_or_else(|| invalid("Unknown interaction"))?;
        let code = data
            .options
            .into_iter()
            .find(|option| option.name == "code")
            .and_then(|option| option.value.as_str().map(str::to_owned))
            .unwrap_or_default();
        let account = ExternalAccount {
            provider: PROVIDER.into(),
            subject: user.id,
        };
        Ok(Interaction::Link(Box::new(LinkCommand {
            external: self.assertion(network, account, None)?,
            code,
        })))
    }

    /// Consume the code of a verified command and link both accounts.
    pub fn confirm_discord(&self, command: &LinkCommand) -> Result<LinkReply, ApiError> {
        let (network, account) = command.external.account();
        self.store
            .write(|tx| {
                let now = Timestamp::now();
                if links::external_binding(tx, network, account)?.is_some() {
                    return Ok(LinkReply::AlreadyLinked);
                }
                let Some(subject) = redeem(tx, network, &command.code, now)? else {
                    return Ok(LinkReply::Refused);
                };
                match links::link_verified(tx, subject, &command.external, now) {
                    Ok(()) => {
                        record(tx, subject, "player.link.discord")?;
                        let profile = tx.get(PROFILES, &subject)?;
                        let name = profile.map(|row| row.value.profile.name);
                        Ok(LinkReply::Linked(name.unwrap_or_default()))
                    }
                    // The player got another Discord link meanwhile, or the
                    // proof expired. The code stays consumed.
                    Err(error)
                        if matches!(error.code, ErrorCode::Conflict | ErrorCode::Unauthorized) =>
                    {
                        Ok(LinkReply::Refused)
                    }
                    Err(error) => Err(error.into()),
                }
            })
            .map_err(Into::into)
    }
}

/// Path of a network's interaction endpoint on the API's public address.
pub fn interactions_path(network: NetworkId) -> String {
    format!("/v1/discord/interactions/{network}")
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Empty {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Configure {
    /// The public key from the General Information page of the network's
    /// Discord application, 64 hexadecimal digits. Null turns linking off.
    public_key: Option<String>,
}

/// Discord linking of this network. The key is public, and there is no secret.
#[derive(Serialize, JsonSchema)]
struct Settings {
    /// Null while linking is off.
    public_key: Option<String>,
    configured_at: Option<Timestamp>,
    /// Append this to the public HTTPS address of the API and enter the result
    /// as the application's Interactions Endpoint URL.
    interactions_path: String,
}

impl Settings {
    fn new(network: NetworkId, application: Option<Application>) -> Self {
        let (public_key, configured_at) = application
            .map(|app| (app.public_key, app.configured_at))
            .unzip();
        Self {
            public_key,
            configured_at,
            interactions_path: interactions_path(network),
        }
    }
}

struct Get;

impl Operation for Get {
    type Input = Empty;
    type Output = Settings;
    const NAME: &'static str = "discord.get";
    const SUMMARY: &'static str = "Show the Discord linking settings of this network";
    const DESCRIPTION: &'static str = "The public key of the network's Discord application and the path of its interaction endpoint. Linking is off while the key is null.";
    const CAPABILITY: &'static str = MANAGE;
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Get {
    async fn execute(&self, ctx: &Context, _: Empty) -> Result<Settings, ApiError> {
        let network = network(ctx)?;
        let store = ctx.service::<Service>()?.0.store.clone();
        tokio::task::spawn_blocking(move || {
            let row = store.read(|tx| tx.get(APPLICATIONS, &network))?;
            Ok(Settings::new(network, row.map(|row| row.value)))
        })
        .await
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Player worker stopped"))?
    }
}

struct Set;

impl Operation for Set {
    type Input = Configure;
    type Output = Settings;
    const NAME: &'static str = "discord.configure";
    const SUMMARY: &'static str = "Set or remove the Discord application that may link players";
    const DESCRIPTION: &'static str = "Whoever controls this application can link any Discord account to a player who gives them a code. Use the network's own application. Null turns linking off and keeps existing links. Needs a signed-in staff session.";
    const CAPABILITY: &'static str = MANAGE;
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = true;
}

fn public_key(input: &Configure) -> Result<Option<String>, ApiError> {
    let Some(key) = &input.public_key else {
        return Ok(None);
    };
    let key = key.trim().to_ascii_lowercase();
    match hexadecimal::<32>(&key) {
        // Signatures under a degenerate key such as all zeros prove nothing.
        Some(bytes) if bytes[1..31].iter().any(|byte| *byte != bytes[1]) => Ok(Some(key)),
        _ => Err(invalid(
            "public_key: enter the 64 hexadecimal digits of the application's public key",
        )),
    }
}

impl Mutation for Set {
    const HUMAN_CONFIRMATION: bool = true;

    fn preview(
        &self,
        ctx: &Context,
        input: &Configure,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let network = network(ctx)?;
        let key = public_key(input)?;
        let current = tx.get(APPLICATIONS, &network)?;
        let version = current.as_ref().map_or(0, |row| row.version);
        let mut result = preview(network, json!(version), json!({ "public_key": key }));
        match (&current, &key) {
            (Some(_), None) => result
                .impact
                .warnings
                .push("Players can no longer link a Discord account. Existing links stay".into()),
            (Some(row), Some(key)) if row.value.public_key != *key => {
                result.impact.warnings.push(
                    "Interactions of the previous application are refused from now on. Existing links stay"
                        .into(),
                );
            }
            _ => {}
        }
        Ok(result)
    }

    fn apply(
        &self,
        ctx: &Context,
        input: Configure,
        tx: &mut WriteTx,
    ) -> Result<Settings, ApiError> {
        let network = network(ctx)?;
        let application = public_key(&input)?.map(|public_key| Application {
            public_key,
            configured_at: Timestamp::now(),
        });
        match &application {
            Some(application) => {
                tx.put(APPLICATIONS, &network, application, None)?;
            }
            None => {
                tx.delete(APPLICATIONS, &network, None)?;
            }
        }
        Ok(Settings::new(network, application))
    }
}

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(Get)?;
    registry.register_mutation(Set)
}

#[cfg(test)]
mod tests;
