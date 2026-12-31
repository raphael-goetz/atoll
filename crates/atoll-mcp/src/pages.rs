//! Stateless handles work across Streamable HTTP requests. They authorize no
//! data by themselves. Each read is repeated under live authority and a changed
//! snapshot invalidates its offset. Never repeat a mutation to page its result.

use std::{sync::LazyLock, time::Duration};

use atoll_ops::{Context, Contract, Principal, Risk, insights::SnapshotTime};
use atoll_types::{ApiError, ErrorCode, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(super) const MAX_ITEMS: usize = 32;
// Reserve room for MCP framing, the summary, trace, digest and handle.
pub(super) const PAGE_BYTES: usize = 4800;
// Discovery pages carry whole descriptors with their schemas. Keep a full
// catalog to a few round trips while staying below the stdio frame limit
// and the relay's response limit.
pub(super) const CATALOG_ITEMS: usize = 128;
pub(super) const CATALOG_BYTES: usize = 192 * 1024;
pub(super) const TTL_SECONDS: u64 = 300;

#[derive(Default, Serialize, Deserialize)]
struct Position {
    // When the operation already supports paged reads, this is its own cursor.
    domain: Option<String>,
    offset: usize,
    revision: Option<String>,
    // Pin clock-derived ages and bucket boundaries, never data or authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    as_of: Option<Timestamp>,
}

pub(super) struct Pager {
    key: [u8; 32],
    position: Position,
}

fn stale() -> ApiError {
    ApiError::new(
        ErrorCode::Conflict,
        "Continuation expired or result changed. Restart the query",
    )
}

fn unavailable() -> ApiError {
    ApiError::new(ErrorCode::Unavailable, "Cannot prepare a result page")
}

fn encoded(value: &impl Serialize) -> Result<Vec<u8>, ApiError> {
    serde_json::to_vec(value).map_err(|_| unavailable())
}

impl Pager {
    pub(super) fn new(
        principal: &Principal,
        source: &str,
        query: &Value,
        cursor: Option<&str>,
    ) -> Result<Self, ApiError> {
        static SECRET: LazyLock<Result<[u8; 32], getrandom::Error>> = LazyLock::new(|| {
            let mut key = [0; 32];
            getrandom::fill(&mut key)?;
            Ok(key)
        });
        let mut query = query.clone();
        query.sort_all_objects();
        let binding = encoded(&(
            principal.credential(),
            principal.generation(),
            principal.policy_revision(),
            principal.kind(),
            &principal.id,
            &principal.scope,
            source,
            &query,
        ))?;
        let key =
            *blake3::keyed_hash(SECRET.as_ref().map_err(|_| unavailable())?, &binding).as_bytes();
        let position = if let Some(cursor) = cursor {
            let denied = || ApiError::new(ErrorCode::Forbidden, "Invalid continuation");
            let (mac, body) = cursor.split_once('.').ok_or_else(denied)?;
            let mac = blake3::Hash::from_hex(mac).map_err(|_| denied())?;
            if mac != blake3::keyed_hash(&key, body.as_bytes()) {
                return Err(denied());
            }
            let bytes = hex::decode(body).map_err(|_| denied())?;
            let (expires, position): (Timestamp, Position) =
                serde_json::from_slice(&bytes).map_err(|_| denied())?;
            if expires <= Timestamp::now() {
                return Err(stale());
            }
            position
        } else {
            Position::default()
        };
        Ok(Self { key, position })
    }

    // Both tools and resources resolve to the same operation before dispatch.
    pub(super) fn pin_clock(&mut self, op: &Contract<'_>, ctx: &mut Context) {
        if op.name == "insights.activity" {
            let at = *self.position.as_of.get_or_insert_with(Timestamp::now);
            *ctx = ctx.clone().with_service(SnapshotTime(at));
        }
    }

    fn sign(&self, position: Position, now: Timestamp) -> Result<String, ApiError> {
        let expires = now
            .checked_add(Duration::from_secs(TTL_SECONDS))
            .ok_or_else(unavailable)?;
        let body = hex::encode(encoded(&(expires, position))?);
        Ok(format!(
            "{}.{body}",
            blake3::keyed_hash(&self.key, body.as_bytes())
        ))
    }

    fn revision(&self, bytes: &[u8]) -> Result<String, ApiError> {
        let revision = format!("blake3:{}", blake3::hash(bytes));
        if self
            .position
            .revision
            .as_ref()
            .is_some_and(|expected| *expected != revision)
        {
            return Err(stale());
        }
        Ok(revision)
    }

    fn next(
        &self,
        end: usize,
        total: usize,
        revision: &str,
        next_domain: Option<String>,
    ) -> Result<Option<String>, ApiError> {
        let next = if end < total {
            Position {
                domain: self.position.domain.clone(),
                offset: end,
                revision: Some(revision.into()),
                as_of: self.position.as_of,
            }
        } else if let Some(domain) = next_domain {
            Position {
                domain: Some(domain),
                ..Default::default()
            }
        } else {
            return Ok(None);
        };
        self.sign(next, Timestamp::now()).map(Some)
    }

    /// Bound MCP protocol discovery without ever splitting a single descriptor.
    pub(super) fn catalog<T: Serialize>(
        &self,
        items: &mut Vec<T>,
    ) -> Result<Option<String>, ApiError> {
        let revision = self.revision(&encoded(items)?)?;
        let start = self.position.offset;
        let rest = items.get(start..).ok_or_else(stale)?;
        let end = start + page_len(rest, CATALOG_BYTES, CATALOG_ITEMS)?;
        let next = self.next(end, items.len(), &revision, None)?;
        items.truncate(end);
        items.drain(..start);
        Ok(next)
    }

    pub(super) fn prepare(&self, op: &Contract<'_>, input: &mut Value) -> Result<(), ApiError> {
        if domain_page(op) {
            if !input["cursor"].is_null() {
                return Err(ApiError::new(
                    ErrorCode::InvalidInput,
                    "Use the outer cursor argument",
                ));
            }
            if let Some(cursor) = &self.position.domain {
                let obj = input.as_object_mut().ok_or_else(|| {
                    ApiError::new(ErrorCode::InvalidInput, "Expected an input object")
                })?;
                obj.insert("cursor".into(), json!(cursor));
            }
        }
        Ok(())
    }

    pub(super) fn read(
        &self,
        mut output: Value,
        domain: bool,
        budget: usize,
    ) -> Result<Value, ApiError> {
        let next_domain = if domain {
            output
                .get_mut("next_cursor")
                .map(Value::take)
                .and_then(|v| v.as_str().map(String::from))
        } else {
            None
        };
        output.sort_all_objects();
        let bytes = encoded(&output)?;
        let revision = self.revision(&bytes)?;
        let start = self.position.offset;
        let items = if domain {
            output["items"].as_array()
        } else {
            output.as_array()
        };
        // What a domain page says besides its items, such as the summary of a
        // comparison, belongs on each page.
        let mut page = serde_json::Map::new();
        if domain && let Some(fields) = output.as_object() {
            page.extend(
                fields
                    .iter()
                    .filter(|(name, _)| !matches!(name.as_str(), "items" | "next_cursor"))
                    .map(|(name, value)| (name.clone(), value.clone())),
            );
        }
        let room = if page.is_empty() {
            budget
        } else {
            budget.saturating_sub(encoded(&page)?.len())
        };
        if let Some(items) = items {
            // A single oversize element needs a lossless byte continuation.
            // Decide for the whole revision so offsets keep a single meaning.
            let mut fits = true;
            if bytes.len() > budget {
                for item in items {
                    if encoded(item)?.len() > room {
                        fits = false;
                        break;
                    }
                }
            }
            if fits {
                let rest = items.get(start..).ok_or_else(stale)?;
                let end = start + page_len(rest, room, MAX_ITEMS)?;
                let next = self.next(end, items.len(), &revision, next_domain)?;
                page.insert("items".into(), json!(&items[start..end]));
                page.insert("next_cursor".into(), json!(next));
                page.insert("result_ref".into(), json!(revision));
                return Ok(Value::Object(page));
            }
        }
        if bytes.len() <= budget {
            if domain && next_domain.is_some() {
                output["next_cursor"] =
                    json!(self.next(bytes.len(), bytes.len(), &revision, next_domain)?);
            }
            return Ok(output);
        }
        let text = std::str::from_utf8(&bytes).map_err(|_| unavailable())?;
        // Escaping quotes and backslashes in a JSON string can double its size.
        let end = text.floor_char_boundary((start + budget / 2).min(text.len()));
        let chunk = text.get(start..end).ok_or_else(stale)?;
        let next = self.next(end, bytes.len(), &revision, next_domain)?;
        Ok(json!({
            "json_chunk": chunk, "byte_offset": start, "next_cursor": next, "result_ref": revision,
        }))
    }
}

pub(super) fn mutation(output: Value) -> Result<Value, ApiError> {
    let bytes = encoded(&output)?;
    if bytes.len() <= PAGE_BYTES {
        return Ok(output);
    }
    let mut result = json!({
        "result_ref": format!("blake3:{}", blake3::hash(&bytes)), "bytes": bytes.len(),
    });
    if let Some(id) = output["plan_id"].as_str() {
        result["plan_id"] = json!(id);
        result["resource"] = json!(format!("atoll://v1/plans/{id}"));
        result["digest"] = output["digest"].clone();
        result["expires_at"] = output["expires_at"].clone();
        // The token is issued once. Never make the caller replan to see it.
        if output["approval_token"].is_string() {
            result["approval_token"] = output["approval_token"].clone();
        }
        result["requires_approval"] = json!(
            output["impact"]["approvals"]
                .as_array()
                .is_some_and(|items| !items.is_empty())
        );
    }
    // Keep operation-issued references usable even if an apply receipt is
    // larger than the response budget. Details need another authorized read.
    for key in ["batch_id", "job_id"] {
        if let Some(id) = output[key].as_str() {
            result[key] = json!(id);
        }
    }
    Ok(result)
}

pub(super) fn domain_page(op: &Contract<'_>) -> bool {
    op.risk == Risk::Read
        && op.input_schema["properties"].get("cursor").is_some()
        && op.output_schema["properties"].get("next_cursor").is_some()
}

fn page_len<T: Serialize>(items: &[T], budget: usize, max: usize) -> Result<usize, ApiError> {
    let mut bytes = 0;
    for (index, item) in items.iter().take(max).enumerate() {
        bytes += encoded(item)?.len() + 1;
        if bytes > budget && index > 0 {
            return Ok(index);
        }
    }
    Ok(items.len().min(max))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_diff_keeps_the_full_summary_on_each_detail_page() {
        let principal = Principal::new("reader", ["content.read"]);
        let summary = json!({
            "added": 1, "changed": 0, "removed": 0, "counts": {"field": 3},
            "total": 3, "build_pending": false
        });
        let items = [
            json!({"path":"a".repeat(90)}),
            json!({"path":"b".repeat(90)}),
        ];
        let output = json!({"items":items, "summary":summary, "next_cursor":"more"});
        let mut cursor = None;
        for item in items {
            let pager = Pager::new(
                &principal,
                "kraken.release.diff",
                &Value::Null,
                cursor.as_deref(),
            )
            .unwrap();
            let page = pager.read(output.clone(), true, 250).unwrap();
            assert_eq!(page["summary"], summary);
            assert_eq!(page["items"], json!([item]));
            cursor = Some(page["next_cursor"].as_str().unwrap().to_owned());
        }
        let next = Pager::new(
            &principal,
            "kraken.release.diff",
            &Value::Null,
            cursor.as_deref(),
        )
        .unwrap();
        assert_eq!(next.position.domain.as_deref(), Some("more"));
    }

    #[test]
    fn rejects_expired_handles() {
        let principal = Principal::new("reader", ["system.read"]);
        let pager = Pager::new(&principal, "list", &Value::Null, None).unwrap();
        let old = Timestamp::now()
            .checked_sub(Duration::from_secs(TTL_SECONDS))
            .unwrap();
        let cursor = pager.sign(Position::default(), old).unwrap();
        assert!(
            matches!(Pager::new(&principal, "list", &Value::Null, Some(&cursor)),
            Err(e) if e.code == ErrorCode::Conflict)
        );
    }

    #[test]
    fn oversized_unicode_reads_round_trip_and_changed_revisions_conflict() {
        let principal = Principal::new("reader", ["system.read"]);
        let query = json!({"view":"full"});
        let original = json!({"diff":"⛵".repeat(12_000)});
        let mut cursor = None;
        let mut text = String::new();
        loop {
            let pager = Pager::new(&principal, "inspect", &query, cursor.as_deref()).unwrap();
            if cursor.is_some() {
                let changed = pager
                    .read(json!({"diff":"changed"}), false, PAGE_BYTES)
                    .unwrap_err();
                assert_eq!(changed.code, ErrorCode::Conflict);
                assert!(Pager::new(&principal, "inspect", &json!({}), cursor.as_deref()).is_err());
            }
            let page = pager.read(original.clone(), false, PAGE_BYTES).unwrap();
            assert_eq!(page["byte_offset"], text.len());
            text.push_str(page["json_chunk"].as_str().unwrap());
            cursor = page["next_cursor"].as_str().map(String::from);
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), original);
    }
}
