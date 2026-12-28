//! One button takes the change to the players: an own draft with this one
//! entry, the check, the review request, the publication, and then a look at
//! what the proxy shows.
//!
//! A step whose answer got lost is repeated with the same plan, which the
//! server recognises. Before anything new is written, the chain reads what is
//! published, so a second press never publishes the same words twice. A draft
//! that does not reach the players is closed again.
use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::entry::{Change, Entry, LIST, MOTD, Pins, Published, VERSION};
use crate::kraken::collect;

/// The proxy of a network always follows this environment.
pub(super) const ENVIRONMENT: &str = "dev";
/// Our drafts carry this name, so that a lost one is found again.
pub(super) const NAME: &str = "Server list";
const KEY: &str = "network:server_list";

const REPEATS: u32 = 4;
const ROUNDS: usize = 3;
/// A proxy switches within seconds. Wait about half a minute.
const LOOKS: usize = 30;
/// How many of these looks a network without any proxy gets.
const EMPTY_LOOKS: usize = 5;

/// What the button stands for.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Order {
    /// The published entries that the form was opened on.
    pub seen: Pins,
    pub lines: Option<[String; 2]>,
    /// A finished 64 × 64 PNG.
    pub picture: Option<Vec<u8>>,
    pub seats: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Step {
    Checking,
    Picture,
    Saving,
    Publishing,
    Waiting,
}

impl Step {
    pub(super) fn words(self) -> &'static str {
        match self {
            Self::Checking => "Checking what is published",
            Self::Picture => "Storing the picture",
            Self::Saving => "Checking your change",
            Self::Publishing => "Publishing",
            Self::Waiting => "Waiting for the network to show it",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Done {
    /// The proxy confirmed the release.
    Seen,
    /// Published, but this account may not see what the proxy shows.
    Published,
    /// Published, and no proxy runs that could show it.
    Offline,
    /// Another person has to go on from here.
    Sent { draft: String },
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Stop {
    /// Somebody published another name or picture since the form was opened.
    Changed,
    /// Others publish all the time, or a gate holds publications back.
    Busy(ApiError),
    /// The check found something in the entry.
    Refused(ApiError),
    /// The answers stayed away.
    Lost(ApiError),
    /// It is published, but the proxy could not take it.
    Rejected(String),
    /// It is published, but the proxy has not answered yet.
    Slow,
    Failed(ApiError),
}

impl From<ApiError> for Stop {
    fn from(error: ApiError) -> Self {
        match error.code {
            ErrorCode::InvalidInput => Self::Refused(error),
            ErrorCode::RateLimited => Self::Failed(error),
            _ if error.retryable => Self::Lost(error),
            _ => Self::Failed(error),
        }
    }
}

/// Tests run these waits for real, only shorter.
async fn pause(millis: u32) {
    #[cfg(all(test, not(target_arch = "wasm32")))]
    tokio::time::sleep(std::time::Duration::from_millis((millis / 50).into())).await;
    #[cfg(not(all(test, not(target_arch = "wasm32"))))]
    crate::live::wait(millis).await;
}

/// Ask again for a while if the connection or the server is in trouble.
async fn persist<T>(mut ask: impl AsyncFnMut() -> Result<T, ApiError>) -> Result<T, ApiError> {
    let mut wait = 500;
    for _ in 0..REPEATS {
        match ask().await {
            Err(error) if error.retryable => pause(wait).await,
            result => return result,
        }
        wait *= 2;
    }
    ask().await
}

async fn read<T: DeserializeOwned>(
    client: &Client,
    name: &str,
    input: Value,
) -> Result<T, ApiError> {
    persist(async || Ok(client.read::<T>(name, &input).await?.output)).await
}

/// The same plan goes out again after a lost answer. Its receipt tells what
/// happened, and the change is made once.
async fn write(client: &Client, name: &str, input: Value) -> Result<Value, ApiError> {
    let plan = persist(async || client.plan(name, &input).await).await?;
    let client = client.clone().confirm(&plan.digest);
    persist(async || {
        client
            .apply::<Value>(name, &input, plan.plan_id, None)
            .await
            .map(|response| response.output)
    })
    .await
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().into()
}

/// The entries of one release that the proxy may show.
async fn entries(client: &Client, release: &str) -> Result<[Option<Entry>; 2], ApiError> {
    let manifest: Value = read(client, "kraken.release.get", json!({"release_id":release})).await?;
    let mut found = [None, None];
    for (schema, slot) in [LIST, MOTD].into_iter().zip(&mut found) {
        let first = manifest["content"]
            .as_object()
            .into_iter()
            .flat_map(|rows| rows.values())
            .filter(|row| row["schema"] == schema && row["tombstone"] != true)
            .min_by_key(|row| row["key"].as_str().unwrap_or_default());
        let Some(row) = first else { continue };
        let pin = json!({"id":row["id"],"revision":row["revision"]});
        let full: Value = read(client, "kraken.entry.get", pin).await?;
        *slot = Some(Entry {
            id: text(&row["id"]),
            schema: schema.into(),
            version: row["schema_version"]
                .as_u64()
                .and_then(|version| version.try_into().ok())
                .unwrap_or(VERSION),
            revision: row["revision"].as_u64().unwrap_or_default(),
            payload: full["payload"].clone(),
        });
    }
    Ok(found)
}

/// What players see now, from the release that the proxy follows.
pub(super) async fn published(client: &Client) -> Result<Published, ApiError> {
    let input = json!({"environment":ENVIRONMENT});
    let environment: Value = read(client, "kraken.environment.get", input).await?;
    let release = environment["active"].as_str().map(str::to_owned);
    let [list, motd] = match &release {
        Some(release) => entries(client, release).await?,
        None => [None, None],
    };
    Ok(Published {
        generation: environment["generation"].as_u64().unwrap_or_default(),
        release,
        approvals: environment["settings"]["review"]["required_approvals"]
            .as_u64()
            .unwrap_or_default(),
        list,
        motd,
    })
}

pub(super) async fn installed(client: &Client) -> Result<bool, ApiError> {
    let rows = persist(async || collect(client, "kraken.schema.list", json!({})).await).await?;
    Ok(rows.iter().any(|row| row["schema"] == LIST))
}

pub(super) async fn drafts(client: &Client) -> Result<Vec<Value>, ApiError> {
    let input = json!({"environment":ENVIRONMENT});
    let mut rows =
        persist(async || collect(client, "kraken.draft.list", input.clone()).await).await?;
    // A published draft carries its release instead of a word.
    rows.retain(|row| row["status"].is_string());
    Ok(rows)
}

/// Close our draft. It may have gone on since we last saw it.
async fn discard(client: &Client, draft: &str) -> Result<(), ApiError> {
    let now: Value = read(client, "kraken.draft.get", json!({"draft_id":draft})).await?;
    if !now["status"].is_string() || now["status"] == "discarded" {
        return Ok(());
    }
    let input = json!({"draft_id":draft,"expected":now["edit_version"]});
    write(client, "kraken.draft.discard", input).await?;
    Ok(())
}

/// A page that was closed halfway leaves a draft. The new change replaces it.
/// The server keeps drafts of other people closed to us.
async fn sweep(client: &Client) -> Result<(), ApiError> {
    for row in drafts(client).await? {
        if row["name"] != NAME {
            continue;
        }
        match discard(client, &text(&row["draft_id"])).await {
            Err(error)
                if !matches!(
                    error.code,
                    ErrorCode::Forbidden | ErrorCode::NotFound | ErrorCode::Conflict
                ) =>
            {
                return Err(error);
            }
            _ => {}
        }
    }
    Ok(())
}

async fn stage(
    client: &Client,
    draft: &str,
    now: &Published,
    payload: Value,
) -> Result<Value, ApiError> {
    if let Some(entry) = &now.list {
        // Replace the whole payload. The newest saved revision may hold
        // changes that nobody published or that a rollback took back.
        let input = json!({
            "draft_id":draft,"expected":0,"id":entry.id,
            "edits":[{"path":"","value":payload}]
        });
        return write(client, "kraken.draft.patch", input).await;
    }
    // An entry that is no longer published can still hold the name.
    let mut taken = None;
    for number in 1..=8 {
        let key = match number {
            1 => KEY.to_owned(),
            n => format!("{KEY}_{n}"),
        };
        let input = json!({
            "draft_id":draft,"expected":0,"key":key,
            "schema":LIST,"version":VERSION,"payload":payload
        });
        match write(client, "kraken.draft.add", input).await {
            Err(error) if error.code == ErrorCode::Conflict => taken = Some(error),
            result => return result,
        }
    }
    Err(taken.unwrap_or_else(|| ApiError::new(ErrorCode::Conflict, "No free entry name")))
}

enum Round {
    Published(u64),
    Sent,
    /// The release changed under the draft, but not the entry itself.
    Again,
}

/// Take one draft from the first save to its publication.
async fn propose(
    client: &Client,
    draft: &str,
    now: &Published,
    payload: Value,
    say: &mut impl FnMut(Step),
) -> Result<Round, ApiError> {
    let opened: Value = read(client, "kraken.draft.get", json!({"draft_id":draft})).await?;
    if opened["base"].as_str() != now.release.as_deref() {
        return Ok(Round::Again);
    }
    let staged = stage(client, draft, now, payload).await?;
    let input = json!({"draft_id":draft,"expected":staged["edit_version"]});
    let review = write(client, "kraken.review.request", input).await?;
    if review["status"] != "approved" {
        return Ok(Round::Sent);
    }
    say(Step::Publishing);
    let input = json!({"draft_id":draft,"candidate":review["candidate"]});
    let plan = match persist(async || client.plan("kraken.release.publish", &input).await).await {
        Err(error) if error.code == ErrorCode::Forbidden => return Ok(Round::Sent),
        result => result?,
    };
    if !plan.impact.approvals.is_empty() {
        return Ok(Round::Sent);
    }
    let sender = client.clone().confirm(&plan.digest);
    let receipt = persist(async || {
        sender
            .apply::<Value>("kraken.release.publish", &input, plan.plan_id, None)
            .await
            .map(|response| response.output)
    })
    .await?;
    Ok(Round::Published(
        receipt["generation"]
            .as_u64()
            .unwrap_or(now.generation.saturating_add(1)),
    ))
}

/// Look until the proxy shows this generation or a newer one.
async fn follow(client: &Client, generation: u64) -> Result<Done, Stop> {
    let input = json!({"environment":ENVIRONMENT});
    for look in 1..=LOOKS {
        let rows = match collect(client, "kraken.consumer.list", input.clone()).await {
            Ok(rows) => rows,
            Err(error) if error.code == ErrorCode::Forbidden => return Ok(Done::Published),
            Err(error) if error.code == ErrorCode::Unauthorized => return Err(error.into()),
            Err(_) => {
                pause(1_000).await;
                continue;
            }
        };
        let proxies: Vec<_> = rows
            .iter()
            .filter(|row| {
                row["consumer"]
                    .as_str()
                    .is_some_and(|name| name.starts_with("proxy."))
            })
            .collect();
        let reached = |field: &str| {
            proxies
                .iter()
                .find(|row| row[field].as_u64().is_some_and(|n| n >= generation))
        };
        if reached("active").is_some() {
            return Ok(Done::Seen);
        }
        if let Some(row) = reached("rejected") {
            return Err(Stop::Rejected(text(&row["reason"])));
        }
        if proxies.is_empty() && look >= EMPTY_LOOKS {
            return Ok(Done::Offline);
        }
        pause(1_000).await;
    }
    Err(Stop::Slow)
}

/// Do everything that the button promises.
pub(super) async fn run(
    client: &Client,
    order: &Order,
    mut say: impl FnMut(Step),
) -> Result<Done, Stop> {
    say(Step::Checking);
    sweep(client).await?;
    if !installed(client).await? {
        write(client, "kraken.schema.install_builtins", json!({})).await?;
    }
    let icon = match &order.picture {
        Some(png) => {
            say(Step::Picture);
            let hash = blake3::hash(png).to_hex();
            let path = format!("studio:textures/server/listing_{hash}.png");
            let stored = persist(async || {
                crate::kraken::register(client, &path, "listing.png", "texture", png.clone()).await
            });
            Some(stored.await?)
        }
        None => None,
    };
    let change = Change {
        lines: order.lines.clone(),
        icon,
    };
    let mut last = None;
    for _ in 0..ROUNDS {
        say(Step::Checking);
        let now = published(client).await?;
        if now.has(&change, order.seats) {
            say(Step::Waiting);
            return follow(client, now.generation).await;
        }
        if now.pins() != order.seen {
            return Err(Stop::Changed);
        }
        say(Step::Saving);
        let input = json!({"environment":ENVIRONMENT,"name":NAME});
        let draft = text(&write(client, "kraken.draft.create", input).await?["draft_id"]);
        let payload = now.with(&change, order.seats);
        match propose(client, &draft, &now, payload, &mut say).await {
            Ok(Round::Published(generation)) => {
                say(Step::Waiting);
                return follow(client, generation).await;
            }
            Ok(Round::Sent) => return Ok(Done::Sent { draft }),
            Ok(Round::Again) => discard(client, &draft).await?,
            Err(error) => {
                // The page lists a draft that stays open after all.
                let closed = discard(client, &draft).await;
                if error.code != ErrorCode::Conflict {
                    return Err(error.into());
                }
                closed?;
                last = Some(error);
            }
        }
    }
    Err(Stop::Busy(last.unwrap_or_else(|| {
        ApiError::new(ErrorCode::Conflict, "The environment keeps changing")
    })))
}
