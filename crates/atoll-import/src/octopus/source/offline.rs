use std::io::Read;

use base64::{Engine, engine::general_purpose::STANDARD};
use bson::{RawDocument, raw::RawBsonRef, spec::BinarySubtype};
use flate2::read::MultiGzDecoder;
use serde::Deserialize;
use serde_json::{Map, Number, Value};
use uuid::Uuid;

use super::{
    MAX_BYTES, MAX_COLLECTIONS, MAX_ROWS, Record, SourceError, check_version, namespace_valid,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    api_version: u32,
    collections: Map<String, Value>,
}

pub(super) fn export(bytes: &[u8]) -> Result<Vec<Record>, SourceError> {
    if bytes.len() > MAX_BYTES {
        return Err(SourceError::Limit);
    }
    let export: Envelope =
        serde_json::from_value(super::unique_json(bytes)?).map_err(|_| SourceError::Invalid)?;
    check_version(export.api_version)?;
    if export.collections.is_empty() || export.collections.len() > MAX_COLLECTIONS {
        return Err(SourceError::Collection);
    }
    let mut records = Vec::new();
    for (name, rows) in export.collections {
        if !namespace_valid(&name) {
            return Err(SourceError::Collection);
        }
        let Value::Array(rows) = rows else {
            return Err(SourceError::Invalid);
        };
        if records.len() + rows.len() > MAX_ROWS {
            return Err(SourceError::Limit);
        }
        for row in rows {
            records.push(record(&name, row, true)?);
        }
    }
    Ok(records)
}

fn record(namespace: &str, row: Value, extended_json: bool) -> Result<Record, SourceError> {
    let Value::Object(mut fields) = row else {
        return Err(SourceError::Invalid);
    };
    let mut issue = None;
    let key = match fields.remove("key") {
        Some(Value::String(key)) => key,
        Some(key) => uuid(&key)
            .map(|id| format!("{namespace}.{id}"))
            .unwrap_or_default(),
        None => String::new(),
    };
    let mut value = fields.remove("data").unwrap_or_default();
    if extended_json && normalize(&mut value).is_none() {
        issue = Some("invalid extended JSON payload".into());
    }
    let cached = fields.remove("cached").unwrap_or(Value::Bool(false));
    if !cached.is_boolean() {
        issue = Some("invalid source storage indicator".into());
    }
    let transient = cached.as_bool() == Some(true)
        || ["expired_at", "deleted_at"]
            .iter()
            .any(|k| fields.get(*k).is_some_and(|v| !v.is_null()));
    let version = integer(fields.remove("version"));
    let revision = integer(fields.remove("revision"));
    let claimed = fields.remove("digest");
    for key in ["created_at", "expired_at", "deleted_at", "_id"] {
        fields.remove(key);
    }
    if !fields.is_empty() {
        issue = Some("unsupported source metadata".into());
    }
    Record {
        key,
        version,
        revision,
        value,
        digest: String::new(),
        transient,
        issue,
    }
    .verify(namespace, claimed.as_ref())
}

fn integer(value: Option<Value>) -> u64 {
    match value {
        Some(mut v) => normalize(&mut v)
            .and_then(|_| v.as_u64())
            .unwrap_or_default(),
        _ => 0,
    }
}

fn uuid(value: &Value) -> Option<Uuid> {
    if value.as_object()?.len() != 1 {
        return None;
    }
    let binary = value.as_object()?.get("$binary")?.as_object()?;
    if binary.get("subType")?.as_str()? != "04" || binary.len() != 2 {
        return None;
    }
    let bytes = STANDARD.decode(binary.get("base64")?.as_str()?).ok()?;
    Uuid::from_slice(&bytes).ok()
}

// Normalize MongoDB Extended JSON using the same scalar types as v1 reads.
fn normalize(value: &mut Value) -> Option<()> {
    match value {
        Value::Array(items) => items.iter_mut().try_for_each(normalize)?,
        Value::Object(fields) if fields.len() == 1 && fields.contains_key("$binary") => {
            *value = Value::String(uuid(value)?.to_string());
        }
        Value::Object(fields) if fields.len() == 1 && fields.contains_key("$numberDouble") => {
            let n = fields.get("$numberDouble")?.as_str()?.parse().ok()?;
            *value = Value::Number(Number::from_f64(n)?);
        }
        Value::Object(fields)
            if fields.len() == 1
                && (fields.contains_key("$numberInt") || fields.contains_key("$numberLong")) =>
        {
            *value = Value::from(fields.values().next()?.as_str()?.parse::<i64>().ok()?);
        }
        Value::Object(fields) => fields.values_mut().try_for_each(normalize)?,
        _ => {}
    }
    Some(())
}

pub(super) fn dump(namespace: &str, bytes: &[u8]) -> Result<Vec<Record>, SourceError> {
    if !namespace_valid(namespace) {
        return Err(SourceError::Collection);
    }
    if bytes.len() > MAX_BYTES {
        return Err(SourceError::Limit);
    }
    let mut plain = Vec::new();
    let mut remaining = bytes;
    if bytes.starts_with(&[0x1f, 0x8b]) {
        MultiGzDecoder::new(bytes)
            .take(MAX_BYTES as u64 + 1)
            .read_to_end(&mut plain)
            .map_err(|_| SourceError::Invalid)?;
        if plain.len() > MAX_BYTES {
            return Err(SourceError::Limit);
        }
        remaining = &plain;
    }
    let mut records = Vec::new();
    while !remaining.is_empty() {
        if records.len() >= MAX_ROWS {
            return Err(SourceError::Limit);
        }
        let (header, _) = remaining.split_first_chunk().ok_or(SourceError::Invalid)?;
        let len = u32::from_le_bytes(*header) as usize;
        let (bytes, tail) = remaining
            .split_at_checked(len)
            .ok_or(SourceError::Invalid)?;
        let doc = RawDocument::from_bytes(bytes).map_err(|_| SourceError::Invalid)?;
        let mut row = Map::new();
        for field in doc {
            let (name, scalar) = field.map_err(|_| SourceError::Invalid)?;
            let name = name.as_str();
            let value = match (name, scalar) {
                ("_id" | "created_at", _) => continue,
                ("expired_at" | "deleted_at", RawBsonRef::Null) => Value::Null,
                ("expired_at" | "deleted_at", _) => Value::Bool(true),
                ("key", RawBsonRef::Binary(bin)) if bin.subtype == BinarySubtype::Uuid => {
                    let uuid = Uuid::from_slice(bin.bytes).map_err(|_| SourceError::Invalid)?;
                    Value::String(format!("{namespace}.{uuid}"))
                }
                ("key", _) => Value::Null,
                _ => json(scalar, 0)?,
            };
            if row.insert(name.to_owned(), value).is_some() {
                return Err(SourceError::Invalid);
            }
        }
        records.push(record(namespace, Value::Object(row), false)?);
        remaining = tail;
    }
    Ok(records)
}

fn json(input: RawBsonRef<'_>, depth: usize) -> Result<Value, SourceError> {
    if depth > 64 {
        return Err(SourceError::Limit);
    }
    Ok(match input {
        RawBsonRef::Document(doc) => {
            let mut fields = Map::new();
            for pair in doc {
                let (name, value) = pair.map_err(|_| SourceError::Invalid)?;
                if fields
                    .insert(name.as_str().to_owned(), json(value, depth + 1)?)
                    .is_some()
                {
                    return Err(SourceError::Invalid);
                }
            }
            Value::Object(fields)
        }
        RawBsonRef::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|item| json(item.map_err(|_| SourceError::Invalid)?, depth + 1))
                .collect::<Result<_, _>>()?,
        ),
        RawBsonRef::Binary(bin) if bin.subtype == BinarySubtype::Uuid => Value::String(
            Uuid::from_slice(bin.bytes)
                .map_err(|_| SourceError::Invalid)?
                .to_string(),
        ),
        RawBsonRef::String(s) => Value::String(s.to_owned()),
        RawBsonRef::Int32(n) => Value::from(n),
        RawBsonRef::Int64(n) => Value::from(n),
        RawBsonRef::Double(n) => Value::Number(Number::from_f64(n).ok_or(SourceError::Invalid)?),
        RawBsonRef::Boolean(b) => Value::Bool(b),
        RawBsonRef::Null => Value::Null,
        _ => return Err(SourceError::Invalid),
    })
}

#[cfg(test)]
mod tests;
