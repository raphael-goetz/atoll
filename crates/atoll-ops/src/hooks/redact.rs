//! The one place every outgoing notification passes before it leaves the
//! network. The delivery worker renders each claimed delivery here, in the
//! destination's format, and nowhere else.
//!
//! Two layers protect personal data. The projection in [super::events]
//! already admits only identifiers, digests and closed categories. This
//! module then scrubs every string of the rendered body: player references,
//! UUIDs, e-mail and network addresses are masked and chat mentions are
//! neutralized, so a future payload field cannot leak them by accident.

use atoll_types::ApiError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Destination,
    events::{Category, Envelope, EventType, Payload},
};
use crate::instances::{address, personal_id};

/// Body format of a destination.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(super) enum Format {
    /// The signed Atoll JSON envelope.
    #[default]
    Atoll,
    /// A Discord incoming-webhook message with mentions disabled. The
    /// signature headers are still sent.
    Discord,
}

/// Longest Discord message body Atoll sends.
const DISCORD_MAX: usize = 1800;

/// Render and scrub the body of one delivery.
pub(super) fn body(dest: &Destination, event: &Envelope) -> Result<Vec<u8>, ApiError> {
    let mut value = match dest.view.format {
        Format::Atoll => serde_json::to_value(event).map_err(atoll_store::Error::from)?,
        Format::Discord => discord(dest, event),
    };
    scrub_value(&mut value);
    Ok(serde_json::to_vec(&value).map_err(atoll_store::Error::from)?)
}

fn short(reference: &str) -> &str {
    reference.get(..12).unwrap_or(reference)
}

fn discord(dest: &Destination, event: &Envelope) -> Value {
    let (title, detail) = match (&event.kind, &event.payload) {
        (
            EventType::CaseOpened,
            Payload::Case {
                priority,
                reference,
                ..
            },
        ) => (
            "New moderation case".to_owned(),
            format!(
                "Priority {}, reference {}",
                label(priority),
                short(reference)
            ),
        ),
        (
            EventType::CaseEscalated,
            Payload::Case {
                priority,
                reference,
                ..
            },
        ) => (
            "Moderation case escalated".to_owned(),
            format!(
                "Priority {}, reference {}",
                label(priority),
                short(reference)
            ),
        ),
        (EventType::AppealFiled, Payload::Appeal { reference, .. }) => (
            "New appeal".to_owned(),
            format!("Reference {}", short(reference)),
        ),
        (
            EventType::AppealDecided,
            Payload::Appeal {
                reference, outcome, ..
            },
        ) => (
            "Appeal decided".to_owned(),
            format!(
                "Outcome {}, reference {}",
                outcome.as_ref().map_or("unknown".into(), label),
                short(reference)
            ),
        ),
        (EventType::SanctionDecided, Payload::Sanction { category, .. }) => (
            "Sanction decided".to_owned(),
            format!("Category {}", category_label(*category)),
        ),
        (EventType::KrakenPublished | EventType::KrakenRolledBack, _) => (
            "Content release".to_owned(),
            format!("Environment {}", event.environment),
        ),
        (EventType::MapPublished, _) => ("Map release published".to_owned(), String::new()),
        _ => ("Atoll test notification".to_owned(), String::new()),
    };
    let mut content = format!("**{title}**");
    if !detail.is_empty() {
        content.push('\n');
        content.push_str(&detail);
    }
    if let Some(link) = studio_link(dest, event) {
        content.push_str("\nOpen in Studio (sign-in required): ");
        content.push_str(&link);
    }
    let content: String = content.chars().take(DISCORD_MAX).collect();
    json!({
        "content": content,
        "allowed_mentions": { "parse": [] },
    })
}

fn label(value: &impl Serialize) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn category_label(category: Category) -> String {
    label(&category)
}

/// A Studio page behind sign-in. Only moderation events link, and only
/// when the destination names a Studio address.
fn studio_link(dest: &Destination, event: &Envelope) -> Option<String> {
    let base = dest.view.studio_url.as_deref()?.trim_end_matches('/');
    let network = dest.scope.strip_prefix("network:")?;
    match &event.payload {
        // The support page opens the case; the ID is random and grants nothing.
        Payload::Case { case, .. } | Payload::Appeal { case, .. } => {
            Some(format!("{base}/support?network={network}&case={case}"))
        }
        Payload::Sanction { .. } => {
            Some(format!("{base}/operations/sanction.list?network={network}"))
        }
        _ => None,
    }
}

/// Mask personal data in every string of a JSON value.
pub(super) fn scrub_value(value: &mut Value) {
    match value {
        Value::String(text) => {
            let clean = scrub(text);
            if clean != *text {
                *text = clean;
            }
        }
        Value::Array(items) => items.iter_mut().for_each(scrub_value),
        Value::Object(fields) => fields.values_mut().for_each(scrub_value),
        _ => {}
    }
}

/// Mask personal data in free text, word by word, keeping the whitespace.
pub(crate) fn scrub(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut word = String::new();
    for c in text.chars() {
        if c.is_whitespace() {
            out.push_str(&mask(&word));
            word.clear();
            out.push(c);
        } else {
            word.push(c);
        }
    }
    out.push_str(&mask(&word));
    out
}

fn mask(word: &str) -> std::borrow::Cow<'_, str> {
    // Test the untrimmed word. Colons and brackets can belong to the
    // address itself, including a peer embedded in a URL.
    if address(word) {
        return "[address]".into();
    }
    let core = word.trim_matches(|c: char| ".,;:!?()[]{}\"'".contains(c));
    let replacement = if core.is_empty() {
        None
    } else if mention(core) {
        Some("[mention]")
    } else if email(core) {
        Some("[email]")
    } else if uuid(core) || personal_id(core) {
        Some("[player]")
    } else {
        None
    };
    match replacement {
        Some(mask) => word.replacen(core, mask, 1).into(),
        None => word.into(),
    }
}

fn mention(word: &str) -> bool {
    word.contains("@everyone")
        || word.contains("@here")
        || (word.starts_with("<@") || word.starts_with("<#")) && word.ends_with('>')
}

fn email(word: &str) -> bool {
    match word.split_once('@') {
        Some((local, domain)) => {
            !local.is_empty()
                && !local.contains('/')
                && domain.contains('.')
                && !domain.ends_with('.')
        }
        None => false,
    }
}

fn uuid(word: &str) -> bool {
    let hex = |s: &str| s.chars().all(|c| c.is_ascii_hexdigit());
    let parts: Vec<&str> = word.split('-').collect();
    (word.len() == 32 && hex(word))
        || (word.len() == 36
            && parts.iter().map(|p| p.len()).eq([8, 4, 4, 4, 12])
            && parts.iter().all(|p| hex(p)))
}

#[cfg(test)]
mod tests {
    use atoll_types::players::PlayerRef;

    use super::*;

    #[test]
    fn masks_ipv6_peers_and_account_references_in_structured_text() {
        let host = std::net::Ipv6Addr::LOCALHOST;
        let owner = atoll_types::AccountId::generate();
        let input = format!("{host} [{host}]:80 peer=[{host}] owner={owner}");
        assert_eq!(scrub(&input), "[address] [address] [address] [player]");
    }

    #[test]
    fn personal_data_is_masked_and_mentions_are_neutralized() {
        let player = PlayerRef::generate();
        let text = format!(
            "steve@example.com from 203.0.113.9:25565 as bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb \
             ({player}) pinged @everyone and <@1234>, digest {}",
            "ab".repeat(32)
        );
        let clean = scrub(&text);
        for leaked in [
            "steve@",
            "203.0.113",
            "bbbbbbbb",
            &player.to_string(),
            "@everyone",
            "<@1234>",
        ] {
            assert!(!clean.contains(leaked), "{leaked} in {clean}");
        }
        assert!(clean.contains("[email] from [address] as [player] ([player])"));
        assert!(clean.contains(&"ab".repeat(32)), "digests stay");
        assert_eq!(
            scrub("Priority high\nreference x"),
            "Priority high\nreference x"
        );
    }
}
