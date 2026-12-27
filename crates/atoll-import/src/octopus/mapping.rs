use std::{borrow::Cow, collections::BTreeMap};

use atoll_kraken::{ContentKey, Schema};
use atoll_types::ContentId;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// A selector and lossless projection. Specify exactly one of `key` and
/// `prefix`. Overlap is always ambiguous, including exact vs prefix matches.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mapping {
    /// Exact Octopus key.
    pub key: Option<String>,
    /// Literal leading substring of the full Octopus key.
    pub prefix: Option<String>,
    /// Registered Kraken schema family.
    pub schema: String,
    /// Registered Kraken schema version.
    pub version: u32,
    /// Kraken key template. Supports `{uuid}` and `{namespace}`.
    pub target: String,
    /// Source to destination top-level field names. Empty preserves all fields.
    #[serde(default)]
    pub fields: BTreeMap<String, String>,
    /// The rows are content, although the collection is named like player or
    /// service state, for example `treasure_caches`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub content: bool,
}

type Checked<T> = std::result::Result<T, &'static str>;

impl Mapping {
    pub(super) fn matches(&self, key: &str) -> bool {
        self.key.as_deref() == Some(key) || self.prefix.as_ref().is_some_and(|p| key.starts_with(p))
    }

    pub(super) fn select<'a>(
        rules: &'a [Self],
        key: &str,
    ) -> Checked<(usize, Cow<'a, Self>, ContentKey)> {
        let (namespace, uuid) = key.split_once('.').ok_or("invalid source key")?;
        let mut matches = rules
            .iter()
            .enumerate()
            .filter(|(_, rule)| rule.matches(key));
        let (index, rule) = if rules.is_empty() {
            (
                0,
                Cow::Owned(Self {
                    key: Some(key.to_owned()),
                    prefix: None,
                    schema: namespace.to_owned(),
                    version: 1,
                    target: "{namespace}:{uuid}".into(),
                    fields: BTreeMap::new(),
                    content: false,
                }),
            )
        } else {
            let (index, rule) = matches.next().ok_or("no matching rule")?;
            if matches.next().is_some()
                || rule.key.is_some() == rule.prefix.is_some()
                || rule.prefix.as_deref() == Some("")
            {
                return Err("ambiguous selector");
            }
            (index + 1, Cow::Borrowed(rule))
        };
        if rule.target.len() > 256 {
            return Err("target key too long");
        }
        let target = rule
            .target
            .replace("{namespace}", namespace)
            .replace("{uuid}", uuid);
        if target.len() > 256 {
            return Err("target key too long");
        }
        Ok((
            index,
            rule,
            target.parse().map_err(|_| "invalid target key")?,
        ))
    }

    pub(super) fn project(
        &self,
        data: &Value,
        schema: &Schema,
        ids: &BTreeMap<String, ContentId>,
    ) -> Checked<Value> {
        let fields = data.as_object().ok_or("expected an object")?;
        let mut payload = if self.fields.is_empty() {
            data.clone()
        } else {
            let mut mapped = Map::new();
            for (name, value) in fields {
                let field = self.fields.get(name).ok_or("unmapped source field")?;
                if field.is_empty()
                    || field.len() > 256
                    || mapped.insert(field.clone(), value.clone()).is_some()
                {
                    return Err("ambiguous field mapping");
                }
            }
            Value::Object(mapped)
        };
        for pointer in schema.references.keys() {
            if let Some(value) = payload.pointer_mut(pointer) {
                match value {
                    Value::Array(values) => {
                        for value in values {
                            resolve(value, ids)?;
                        }
                    }
                    value => resolve(value, ids)?,
                }
            }
        }
        Ok(payload)
    }
}

fn resolve(value: &mut Value, ids: &BTreeMap<String, ContentId>) -> Checked<()> {
    let key = value.as_str().ok_or("invalid reference")?;
    if let Some(id) = ids.get(key) {
        *value = Value::String(id.to_string());
    } else if key.parse::<ContentId>().is_err() {
        return Err("unresolved source reference");
    }
    Ok(())
}

// Check complete tokens, including plural forms, before applying any mapping.
// A collection is the only semantic part of a persistent Octopus key.
pub(super) fn operational(namespace: &str) -> bool {
    let mut words = String::new();
    let mut lower = false;
    for ch in namespace.chars() {
        if lower && ch.is_ascii_uppercase() {
            words.push('_');
        }
        words.push(ch.to_ascii_lowercase());
        lower = ch.is_ascii_lowercase();
    }
    words.split(['_', '-']).any(|s| {
        matches!(
            s,
            "presence"
                | "presences"
                | "counter"
                | "counters"
                | "lock"
                | "locks"
                | "session"
                | "sessions"
                | "cache"
                | "cached"
                | "caches"
                | "player"
                | "players"
                | "profile"
                | "profiles"
                | "progress"
                | "account"
                | "accounts"
                | "transaction"
                | "transactions"
                | "sanction"
                | "sanctions"
                | "evidence"
                | "lease"
                | "leases"
                | "capacity"
                | "heartbeat"
                | "heartbeats"
                | "queue"
                | "queues"
                | "token"
                | "tokens"
                | "auth"
                | "login"
                | "online"
                | "runtime"
                | "stats"
                | "telemetry"
                | "metrics"
                | "inventory"
                | "inventories"
                | "user"
                | "users"
                | "playersession"
                | "playerdata"
                | "cooldowns"
                | "cooldown"
        )
    })
}
