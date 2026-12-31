//! Continuations are short-lived and bound to the credential, scope, query
//! and result revision. Every page still goes through live authorization.
//! List pages end at the item limit or before the next item would push the
//! serialized page over the byte budget, whichever comes first. A page always
//! holds at least one item, so a single oversized item is still returned.

use std::{sync::LazyLock, time::Duration};

use atoll_ops::{Contract, Principal};
use atoll_types::{ApiError, Cursor, ErrorCode, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Limits, internal, invalid};

// The widest expiry a continuation can carry. Reserving its length keeps the
// cut independent of the clock, so the same list always splits the same way.
const LATEST_EXPIRY: &str = "9999-01-01T00:00:00.999999999Z";

#[derive(Serialize, Deserialize)]
enum Position {
    List { offset: usize, revision: String },
    Domain(Cursor),
}

#[derive(Serialize, Deserialize)]
struct Continuation {
    expires: Timestamp,
    position: Position,
}

pub(super) struct Pages {
    key: [u8; 32],
    position: Option<Position>,
    size: usize,
    bytes: usize,
}

fn cursor_error(mut error: ApiError) -> ApiError {
    // Clients can restart a rejected continuation without mistaking an
    // unrelated permission failure for a request to repeat the query.
    error.details["path"] = Value::String("cursor".into());
    error
}

fn stale() -> ApiError {
    cursor_error(ApiError::new(
        ErrorCode::Conflict,
        "Continuation expired or result changed. Restart the query",
    ))
}

impl Pages {
    pub(super) fn new(
        principal: &Principal,
        name: &str,
        input: &Value,
        cursor: Option<&Cursor>,
        limits: &Limits,
    ) -> Result<Self, ApiError> {
        static SECRET: LazyLock<Result<[u8; 32], getrandom::Error>> = LazyLock::new(|| {
            let mut secret = [0; 32];
            getrandom::fill(&mut secret)?;
            Ok(secret)
        });
        let binding = serde_json::to_vec(&(
            principal.credential(),
            &principal.id,
            &principal.scope,
            name,
            input,
        ))
        .map_err(|_| internal())?;
        let key =
            *blake3::keyed_hash(SECRET.as_ref().map_err(|_| internal())?, &binding).as_bytes();
        let position = if let Some(cursor) = cursor {
            let malformed = || invalid("Invalid continuation");
            let (mac, value) = cursor.as_str().split_once('.').ok_or_else(malformed)?;
            let mac = blake3::Hash::from_hex(mac).map_err(|_| malformed())?;
            if mac != blake3::keyed_hash(&key, value.as_bytes()) {
                return Err(cursor_error(crate::access::denied(
                    "A cursor belongs to one credential, scope and query. Repeat the query without a cursor.",
                )));
            }
            let bytes = hex::decode(value).map_err(|_| malformed())?;
            let saved: Continuation = serde_json::from_slice(&bytes).map_err(|_| malformed())?;
            if saved.expires <= Timestamp::now() {
                return Err(stale());
            }
            Some(saved.position)
        } else {
            None
        };
        Ok(Self {
            key,
            position,
            size: limits.page_size.max(1),
            bytes: limits.page_bytes,
        })
    }

    fn sign(&self, position: Position) -> Result<Cursor, ApiError> {
        let expires = Timestamp::now()
            .checked_add(Duration::from_secs(300))
            .ok_or_else(internal)?;
        self.encode(&Continuation { expires, position })
    }

    fn encode(&self, continuation: &Continuation) -> Result<Cursor, ApiError> {
        let value = hex::encode(serde_json::to_vec(continuation).map_err(|_| internal())?);
        let mac = blake3::keyed_hash(&self.key, value.as_bytes());
        Ok(Cursor::new(format!("{mac}.{value}")))
    }

    /// Serialized length of the longest continuation for `revision` at an
    /// offset of at most `len`, including its JSON quotes.
    fn cursor_reserve(&self, len: usize, revision: &str) -> Result<usize, ApiError> {
        let expires = LATEST_EXPIRY.parse().map_err(|_| internal())?;
        let widest = self.encode(&Continuation {
            expires,
            position: Position::List {
                offset: len,
                revision: revision.into(),
            },
        })?;
        Ok(widest.as_str().len() + 2)
    }

    /// Cut `items` to the requested page. `envelope` counts the serialized
    /// response bytes outside the list and its continuation.
    pub(super) fn slice<T: Serialize>(
        &self,
        items: &mut Vec<T>,
        envelope: usize,
    ) -> Result<(Option<Cursor>, Option<String>), ApiError> {
        let sizes = items
            .iter()
            .map(|item| serde_json::to_vec(item).map(|bytes| bytes.len()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| internal())?;
        // `[` + items joined by `,` + `]`, then `null` for the missing cursor.
        let whole = envelope + sizes.iter().sum::<usize>() + sizes.len().max(1) + 1 + 4;
        if self.position.is_none() && items.len() <= self.size && whole <= self.bytes {
            return Ok((None, None));
        }
        let revision = blake3::hash(&serde_json::to_vec(&items).map_err(|_| internal())?)
            .to_hex()
            .to_string();
        let offset = match &self.position {
            None => 0,
            Some(Position::List {
                offset,
                revision: expected,
            }) if *expected == revision && *offset < items.len() => *offset,
            _ => return Err(stale()),
        };
        let reserve = self.cursor_reserve(items.len(), &revision)?;
        let limit = offset.saturating_add(self.size).min(items.len());
        let mut end = offset;
        // Bytes of `[`, the items taken so far with their separators, and `]`.
        let mut array = 2;
        while end < limit {
            let grown = array + sizes[end] + usize::from(end > offset);
            let tail = if end + 1 == items.len() { 4 } else { reserve };
            if end > offset && envelope + grown + tail > self.bytes {
                break;
            }
            array = grown;
            end += 1;
        }
        let next = if end < items.len() {
            Some(self.sign(Position::List {
                offset: end,
                revision: revision.clone(),
            })?)
        } else {
            None
        };
        items.truncate(end);
        items.drain(..offset);
        Ok((next, Some(format!("blake3:{revision}"))))
    }

    pub(super) fn prepare(&self, op: &Contract<'_>, input: &mut Value) -> Result<(), ApiError> {
        if domain_page(op) {
            if !input["cursor"].is_null() {
                return Err(invalid("Pass continuations in the request envelope"));
            }
            if let Some(Position::Domain(cursor)) = &self.position {
                let input = input
                    .as_object_mut()
                    .ok_or_else(|| invalid("Expected an object"))?;
                input.insert("cursor".into(), Value::String(cursor.as_str().into()));
            }
        }
        Ok(())
    }

    pub(super) fn finish(
        &self,
        domain: bool,
        output: &mut Value,
    ) -> Result<(Option<Cursor>, Option<String>), ApiError> {
        if let Some(items) = output.as_array_mut() {
            // The budget covers the result list and its continuation. The rest
            // of the call envelope is small and bounded.
            return self.slice(items, 0);
        }
        if domain && let Some(raw) = output["next_cursor"].as_str() {
            let next = self.sign(Position::Domain(Cursor::new(raw)))?;
            output["next_cursor"] = Value::String(next.as_str().into());
            return Ok((Some(next), None));
        }
        Ok((None, None))
    }
}

pub(super) fn domain_page(op: &Contract<'_>) -> bool {
    op.input_schema["properties"].get("cursor").is_some()
        && op.output_schema["properties"].get("next_cursor").is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_runtime_read_has_an_openapi_path_and_can_continue_without_items() {
        use serde_json::json;
        let schema: Value = serde_json::from_str(include_str!(
            "../../../examples/parts/beacon-quests/types/participation.json"
        ))
        .unwrap();
        let name = String::from("trail.participation");
        let op = Contract {
            name: &name,
            version: 1,
            risk: atoll_ops::Risk::Read,
            idempotent: true,
            supports_plan: false,
            summary: schema["summary"].as_str().unwrap(),
            description: schema["summary"].as_str().unwrap(),
            capability: schema["right"].as_str().unwrap(),
            input_schema: schema["input"].clone(),
            output_schema: schema["output"].clone(),
        };
        let principal = Principal::new("reader", [op.capability]);
        let doc = crate::document([&op]);
        assert_eq!(
            doc["paths"]["/v1/operations/trail.participation"]["post"]["x-capability"],
            op.capability
        );
        let mut input = json!({"quest":"beacon"});
        let first = Pages::new(&principal, &name, &input, None, &Limits::default()).unwrap();
        let mut output = json!({"active":128,"completed":0,"steps":[],"next_cursor":"next-page"});
        let (cursor, _) = first.finish(domain_page(&op), &mut output).unwrap();
        assert_ne!(output["next_cursor"], "next-page");
        let next = Pages::new(
            &principal,
            &name,
            &input,
            cursor.as_ref(),
            &Limits::default(),
        )
        .unwrap();
        next.prepare(&op, &mut input).unwrap();
        assert_eq!(input["cursor"], "next-page");
    }

    #[test]
    fn authenticated_but_expired_handles_are_rejected() {
        let principal = Principal::new("fixture", ["system.read"]);
        let limits = Limits {
            page_size: 2,
            ..Limits::default()
        };
        let pages = Pages::new(&principal, "list", &Value::Null, None, &limits).unwrap();
        let cursor = pages
            .encode(&Continuation {
                position: Position::Domain(Cursor::new("position")),
                expires: Timestamp::now(),
            })
            .unwrap();
        let result = Pages::new(&principal, "list", &Value::Null, Some(&cursor), &limits);
        assert!(
            matches!(result, Err(error) if error.code == ErrorCode::Conflict
            && error.field_paths() == ["cursor"])
        );
        let other = Pages::new(&principal, "another", &Value::Null, Some(&cursor), &limits);
        assert!(
            matches!(other, Err(error) if error.code == ErrorCode::Forbidden
            && error.field_paths() == ["cursor"])
        );
    }

    #[test]
    fn list_pages_fill_the_byte_budget_without_exceeding_it() {
        let principal = Principal::new("fixture", ["system.read"]);
        let items: Vec<String> = (0..40).map(|i| "x".repeat(10 + i * 7)).collect();
        let limits = Limits {
            page_bytes: 1200,
            ..Limits::default()
        };
        let mut cursor = None;
        let mut seen = Vec::new();
        loop {
            let pages =
                Pages::new(&principal, "list", &Value::Null, cursor.as_ref(), &limits).unwrap();
            let mut page = items.clone();
            let (next, _) = pages.slice(&mut page, 0).unwrap();
            assert!(!page.is_empty());
            let bytes = serde_json::to_vec(&(&page, &next)).unwrap().len() - 3;
            assert!(bytes <= limits.page_bytes, "{bytes} bytes");
            seen.extend(page.iter().cloned());
            let Some(next) = next else { break };
            // One more item would not have fit with its continuation or `null`.
            let grown = serde_json::to_vec(&items[seen.len() - page.len()..=seen.len()])
                .unwrap()
                .len();
            let tail = if seen.len() + 1 == items.len() {
                4
            } else {
                let revision = blake3::hash(&serde_json::to_vec(&items).unwrap()).to_hex();
                pages
                    .cursor_reserve(items.len(), revision.as_str())
                    .unwrap()
            };
            assert!(grown + tail > limits.page_bytes);
            cursor = Some(next);
        }
        assert_eq!(seen, items);
    }
}
