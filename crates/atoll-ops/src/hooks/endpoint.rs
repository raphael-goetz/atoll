//! Destinations whose URL is itself a credential, such as a Discord
//! incoming webhook with its token in the path. The URL is sealed with a
//! node-local key file like other secrets. Reads, plans, receipts and
//! review copies only ever see a masked form and a digest.

use std::path::Path;

use atoll_types::ApiError;
use serde_json::{Value, json};

use super::{Destination, Id, internal, redact::Format};
use crate::sealing;

const KEY_FILE: &str = "webhook-urls.key";

fn aad(id: Id) -> String {
    format!("atoll.webhook.url.v1\0{id}")
}

/// True when the format treats the URL as a credential.
pub(super) fn secret(format: Format) -> bool {
    format == Format::Discord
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

/// Keyed-free digest used in plan fingerprints so a plan still binds the URL.
pub(super) fn digest(url: &str) -> String {
    blake3::hash(url.as_bytes()).to_hex().to_string()
}

/// Replace the `url` field of wire input or a preview with its masked form.
pub(super) fn hide(value: &mut Value, url: &str) {
    if let Some(fields) = value.as_object_mut() {
        fields.insert("url".into(), json!(masked(url)));
        fields.insert("url_digest".into(), json!(digest(url)));
    }
}

/// Store `url` on the destination: sealed for secret formats, plain otherwise.
pub(super) fn store(data_dir: &Path, dest: &mut Destination, url: String) -> Result<(), ApiError> {
    if secret(dest.view.format) {
        let key = sealing::open_or_create(data_dir, KEY_FILE).map_err(|_| internal())?;
        dest.sealed_url =
            Some(sealing::seal(&key, &aad(dest.view.id), url.as_bytes()).map_err(|_| internal())?);
        dest.view.url = masked(&url);
    } else {
        dest.sealed_url = None;
        dest.view.url = url;
    }
    Ok(())
}

/// The URL to send to. Never log or return it.
pub(super) fn target(data_dir: &Path, dest: &Destination) -> Result<String, ApiError> {
    match &dest.sealed_url {
        None => Ok(dest.view.url.clone()),
        Some(sealed) => {
            let key = sealing::existing(data_dir, KEY_FILE).map_err(|_| internal())?;
            let raw = sealing::open(&key, &aad(dest.view.id), sealed).map_err(|_| internal())?;
            String::from_utf8(raw.to_vec()).map_err(|_| internal())
        }
    }
}
