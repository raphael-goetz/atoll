//! The address of a destination is a credential: many receivers, such as a
//! Discord incoming webhook, carry a token in the path. It is sealed with a
//! node-local key file like other secrets, whatever the body format. Reads,
//! plans, receipts and review copies only ever see scheme and host.

use std::path::Path;

use atoll_store::ReadTransaction;
use atoll_types::{ApiError, ErrorCode};
use serde_json::{Value, json};

use super::{DESTINATIONS, Destination, Id, View, internal};
use crate::sealing;

const KEY_FILE: &str = "webhook-urls.key";

fn aad(id: Id) -> String {
    format!("atoll.webhook.url.v1\0{id}")
}

/// Addresses are sealed, but their key file is missing, damaged, readable by
/// others or not the one that sealed them.
fn key_unusable() -> ApiError {
    ApiError::new(
        ErrorCode::Unavailable,
        "webhook-urls.key in the data directory is missing, unusable or does not fit the stored addresses. Check that only its owner can access it, restore it from the backup, or delete the webhook destinations and create them again",
    )
}

/// No address is sealed yet, and the first key cannot be created or read.
fn key_not_created() -> ApiError {
    ApiError::new(
        ErrorCode::Unavailable,
        "webhook-urls.key in the data directory cannot be created or read. Check the free disk space and that Atoll may write to the directory. If the file exists, only its owner may have access; move a damaged file away. No stored address depends on it yet",
    )
}

/// Scheme and host only, safe to display.
pub(super) fn masked(url: &str) -> String {
    match url::Url::parse(url) {
        Ok(parsed) => format!(
            "{}://{}/…",
            parsed.scheme(),
            parsed.host_str().unwrap_or_default()
        ),
        Err(_) => "…".into(),
    }
}

/// The view as readers may see it. Records written before every address was
/// sealed still hold theirs in full until their next update.
pub(super) fn shown(mut view: View) -> View {
    view.url = masked(&view.url);
    view
}

/// Unkeyed digest used in plan fingerprints so a plan still binds the URL.
fn digest(url: &str) -> String {
    blake3::hash(url.as_bytes()).to_hex().to_string()
}

/// Wire input for the plan fingerprint, with a given address replaced by its
/// digest, so the plan still binds it.
pub(super) fn hide(wire: &Value, url: Option<&str>) -> Value {
    let mut value = wire.clone();
    if let (Some(url), Some(fields)) = (url, value.as_object_mut()) {
        fields.insert("url".into(), json!(masked(url)));
        fields.insert("url_digest".into(), json!(digest(url)));
    }
    value
}

/// Seal `url` on the destination. The key is created for the first sealed
/// address only: a lost key file must be restored, never silently replaced.
pub(super) fn store(
    tx: &impl ReadTransaction,
    data_dir: &Path,
    dest: &mut Destination,
    url: &str,
) -> Result<(), ApiError> {
    let sealed = tx
        .scan(DESTINATIONS)?
        .iter()
        .any(|(_, row)| row.value.sealed_url.is_some());
    let key = if sealed {
        sealing::existing(data_dir, KEY_FILE).map_err(|_| key_unusable())?
    } else {
        sealing::open_or_create(data_dir, KEY_FILE).map_err(|_| key_not_created())?
    };
    dest.sealed_url =
        Some(sealing::seal(&key, &aad(dest.view.id), url.as_bytes()).map_err(|_| internal())?);
    dest.view.url = masked(url);
    Ok(())
}

/// The URL to send to. Never log or return it.
pub(super) fn target(data_dir: &Path, dest: &Destination) -> Result<String, ApiError> {
    match &dest.sealed_url {
        None => Ok(dest.view.url.clone()),
        Some(sealed) => {
            let key = sealing::existing(data_dir, KEY_FILE).map_err(|_| key_unusable())?;
            let raw =
                sealing::open(&key, &aad(dest.view.id), sealed).map_err(|_| key_unusable())?;
            String::from_utf8(raw.to_vec()).map_err(|_| internal())
        }
    }
}
