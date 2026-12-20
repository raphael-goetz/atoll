//! Continuations are short-lived and bound to the credential, scope, query
//! and result revision. Every page still goes through live authorization.

use std::{sync::LazyLock, time::Duration};

use atoll_ops::{Descriptor, Principal};
use atoll_types::{ApiError, Cursor, ErrorCode, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{internal, invalid};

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
}

fn stale() -> ApiError {
    ApiError::new(
        ErrorCode::Conflict,
        "Continuation expired or result changed. Restart the query",
    )
}

impl Pages {
    pub(super) fn new(
        principal: &Principal,
        name: &str,
        input: &Value,
        cursor: Option<&Cursor>,
        size: usize,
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
                return Err(crate::access::denied());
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
            size: size.max(1),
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

    pub(super) fn slice<T: Serialize>(
        &self,
        items: &mut Vec<T>,
    ) -> Result<(Option<Cursor>, Option<String>), ApiError> {
        if self.position.is_none() && items.len() <= self.size {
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
        let end = offset.saturating_add(self.size).min(items.len());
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

    pub(super) fn prepare(&self, op: &Descriptor, input: &mut Value) -> Result<(), ApiError> {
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
        op: &Descriptor,
        output: &mut Value,
    ) -> Result<(Option<Cursor>, Option<String>), ApiError> {
        if let Some(items) = output.as_array_mut() {
            return self.slice(items);
        }
        if domain_page(op)
            && let Some(raw) = output["next_cursor"].as_str()
        {
            let next = self.sign(Position::Domain(Cursor::new(raw)))?;
            output["next_cursor"] = Value::String(next.as_str().into());
            return Ok((Some(next), None));
        }
        Ok((None, None))
    }
}

pub(super) fn domain_page(op: &Descriptor) -> bool {
    op.input_schema["properties"].get("cursor").is_some()
        && op.output_schema["properties"].get("next_cursor").is_some()
        && op.output_schema["properties"].get("items").is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authenticated_but_expired_handles_are_rejected() {
        let principal = Principal::new("fixture", ["system.read"]);
        let pages = Pages::new(&principal, "list", &Value::Null, None, 2).unwrap();
        let cursor = pages
            .encode(&Continuation {
                position: Position::Domain(Cursor::new("position")),
                expires: Timestamp::now(),
            })
            .unwrap();
        let result = Pages::new(&principal, "list", &Value::Null, Some(&cursor), 2);
        assert!(matches!(result, Err(error) if error.code == ErrorCode::Conflict));
    }
}
