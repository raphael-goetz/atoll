//! One button takes the change to the players: an own draft with this one
//! entry, the check, the review request, the publication, and then a look at
//! what the proxy shows.
//!
//! A step whose answer got lost is repeated with the same plan, which the
//! server recognises. Before anything new is written, the chain reads what is
//! published, so a second press never publishes the same words twice. A draft
//! that does not reach the players is closed again. Work that somebody saved
//! in Content is never closed here.
use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::entry::{Change, Entry, LIST, MOTD, Pins, Published, VERSION};
use crate::kraken::collect;

/// The proxy of a network always follows this environment.
pub(super) const ENVIRONMENT: &str = "dev";
/// Our drafts carry this name, so that a lost one is found again. It is
/// longer than any name that the content editor gives by itself.
pub(super) const NAME: &str = "Server list, changed under Joining";
/// The mark that decides whether a draft may be closed. Nobody types it.
pub(super) const SOURCE: &str = "studio:joining";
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
    /// A picture that the library already has.
    pub icon: Option<Value>,
    /// A finished 64 × 64 PNG.
    pub picture: Option<Vec<u8>>,
    /// Own changes that wait for somebody. The person was told that this
    /// one takes their place.
    pub replaces: Vec<String>,
    pub seats: u32,
    /// The host can tell who may join.
    pub door: bool,
}

/// Tells who may join. Hosts without it are open for everybody.
pub(super) const DOOR: &str = "network.access.get";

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
    /// Published, but the network lets only the team in, and the server list
    /// says so instead.
    Closed,
    /// Checked, and the review asks this person to confirm it.
    Confirm { draft: String },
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
        live: environment["production"] == true,
        list,
        motd,
    })
}

/// Whether players find a closed network in the list right now.
pub(super) async fn closed(client: &Client) -> Result<bool, ApiError> {
    let view: Value = read(client, DOOR, json!({})).await?;
    Ok(view["access"] == "team")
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

/// This page saves once in a draft. A second save came from somewhere else.
fn untouched(draft: &Value) -> bool {
    draft["edit_version"]
        .as_u64()
        .is_some_and(|saves| saves <= 1)
}

/// Whether a listed draft was made here and holds nothing else.
pub(super) fn ours(row: &Value) -> bool {
    row["name"] == NAME
        && untouched(row)
        && row["changes"]
            .as_array()
            .is_some_and(|rows| rows.len() <= 1 && rows.iter().all(|entry| entry["schema"] == LIST))
}

/// Only the author may close a draft. A plan asks without doing it.
pub(super) async fn may_close(client: &Client, row: &Value) -> Result<bool, ApiError> {
    let input = json!({"draft_id":row["draft_id"],"expected":row["edit_version"]});
    match persist(async || client.plan("kraken.draft.discard", &input).await).await {
        Ok(_) => Ok(true),
        Err(error)
            if matches!(
                error.code,
                ErrorCode::Forbidden | ErrorCode::NotFound | ErrorCode::Conflict
            ) =>
        {
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

/// Close our draft. It may have gone on since we last saw it, or somebody
/// may have worked on it in Content. Then it stays.
async fn discard(client: &Client, draft: &str, expected: u64) -> Result<(), ApiError> {
    let now: Value = read(client, "kraken.draft.get", json!({"draft_id":draft})).await?;
    let open = now["status"].is_string() && now["status"] != "discarded";
    if !open || now["brief"]["source"] != SOURCE || now["edit_version"] != expected {
        return Ok(());
    }
    let input = json!({"draft_id":draft,"expected":expected});
    write(client, "kraken.draft.discard", input).await?;
    Ok(())
}

/// Clean up empty drafts. A first save, even before review, belongs to the
/// form that made it. Only a form that started from that save may replace it.
async fn sweep(client: &Client, replaces: &[String]) -> Result<(), ApiError> {
    for row in drafts(client).await? {
        let draft = text(&row["draft_id"]);
        if !ours(&row) {
            continue;
        }
        let expected = if replaces.contains(&draft) {
            1
        } else if row["status"] == "editing" && row["edit_version"] == 0 {
            0
        } else {
            continue;
        };
        match discard(client, &draft, expected).await {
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

/// What an own draft changes, seen from the release that it began with.
pub(super) async fn proposed(
    client: &Client,
    row: &Value,
    now: &Published,
) -> Result<Option<Change>, ApiError> {
    let staged = &row["changes"][0];
    if !staged.is_object() || staged["tombstone"] == true {
        return Ok(None);
    }
    let draft: Value = read(
        client,
        "kraken.draft.get",
        json!({"draft_id":row["draft_id"]}),
    )
    .await?;
    let before = match draft["base"].as_str() {
        None => Published::default(),
        base if base == now.release.as_deref() => now.clone(),
        Some(base) => match entries(client, base).await {
            Ok([list, motd]) => Published {
                list,
                motd,
                ..Published::default()
            },
            // An old release is not kept forever.
            Err(error) if error.code == ErrorCode::NotFound => now.clone(),
            Err(error) => return Err(error),
        },
    };
    // Before publication only the draft itself knows what it holds.
    let input = json!({"draft_id":row["draft_id"],"id":staged["id"]});
    let full: Value = read(client, "kraken.draft.entry", input).await?;
    let after = Published {
        list: Some(Entry {
            id: text(&staged["id"]),
            schema: LIST.into(),
            version: VERSION,
            revision: staged["revision"].as_u64().unwrap_or_default(),
            payload: full["payload"].clone(),
        }),
        ..Published::default()
    };
    let change = before.difference(&after);
    Ok((change != Change::default()).then_some(change))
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
    Confirm,
    /// The release changed under the draft, but not the entry itself.
    Again,
}

/// Take one draft from the first save to its publication.
async fn propose(
    client: &Client,
    draft: &str,
    now: &Published,
    payload: Value,
    saved: &mut u64,
    say: &mut impl FnMut(Step),
) -> Result<Round, ApiError> {
    let opened: Value = read(client, "kraken.draft.get", json!({"draft_id":draft})).await?;
    if opened["base"].as_str() != now.release.as_deref() {
        return Ok(Round::Again);
    }
    let staged = stage(client, draft, now, payload).await?;
    *saved = staged["edit_version"].as_u64().unwrap_or_default();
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
        return Ok(Round::Confirm);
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

/// Look what became of a publication.
async fn settle(client: &Client, order: &Order, generation: u64) -> Result<Done, Stop> {
    let done = follow(client, generation).await?;
    // The publication stands, so a failed look at the door is no failure.
    if order.door && closed(client).await.unwrap_or_default() {
        return Ok(Done::Closed);
    }
    Ok(done)
}

/// Do everything that the button promises.
pub(super) async fn run(
    client: &Client,
    order: &Order,
    mut say: impl FnMut(Step),
) -> Result<Done, Stop> {
    say(Step::Checking);
    if !installed(client).await? {
        write(client, "kraken.schema.install_builtins", json!({})).await?;
    }
    // The library keeps every file, so nothing is stored for a change that
    // turns out to be too late.
    let picture = order.picture.as_ref().map(|png| {
        let hash = blake3::hash(png).to_hex().to_string();
        let path = format!("studio:textures/server/listing_{hash}.png");
        (png, path, hash)
    });
    let icon = match &picture {
        Some((_, path, hash)) => Some(json!({"path":path,"hash":hash})),
        None => order.icon.clone(),
    };
    let change = Change {
        lines: order.lines.clone(),
        icon,
    };
    let mut last = None;
    for round in 0..ROUNDS {
        say(Step::Checking);
        let now = published(client).await?;
        if now.has(&change, order.seats) {
            say(Step::Waiting);
            return settle(client, order, now.generation).await;
        }
        if now.pins() != order.seen {
            return Err(Stop::Changed);
        }
        if round == 0
            && let Some((png, path, _)) = &picture
        {
            say(Step::Picture);
            let stored = persist(async || {
                crate::kraken::register(client, path, "listing.png", "texture", png.to_vec()).await
            });
            stored.await.map_err(|error| match error.code {
                // The library is full. Another try would not help.
                ErrorCode::Conflict => Stop::Refused(error),
                _ => error.into(),
            })?;
        }
        say(Step::Saving);
        if round == 0 {
            sweep(client, &order.replaces).await?;
        }
        let input = json!({"environment":ENVIRONMENT,"name":NAME,"brief":{"source":SOURCE}});
        let draft = text(&write(client, "kraken.draft.create", input).await?["draft_id"]);
        let payload = now.with(&change, order.seats);
        let mut saved = 0;
        match propose(client, &draft, &now, payload, &mut saved, &mut say).await {
            Ok(Round::Published(generation)) => {
                say(Step::Waiting);
                return settle(client, order, generation).await;
            }
            Ok(Round::Confirm) => return Ok(Done::Confirm { draft }),
            Ok(Round::Sent) => return Ok(Done::Sent { draft }),
            Ok(Round::Again) => discard(client, &draft, saved).await?,
            Err(error) => {
                // The page lists a draft that stays open after all.
                let closed = discard(client, &draft, saved).await;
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
