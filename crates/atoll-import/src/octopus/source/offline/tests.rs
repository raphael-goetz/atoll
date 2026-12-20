use std::io::Write;

use atoll_store::BlobId;
use bson::{Binary, doc};
use flate2::{Compression, write::GzEncoder};
use serde_json::json;

use super::*;
use crate::octopus::source::Source;

#[test]
fn duplicate_collections_and_nested_fields_cannot_overwrite_earlier_values() {
    for json in [
        r#"{"api_version":1,"collections":{"news":[],"news":[]}}"#,
        r#"{"api_version":1,"collections":{"news":[{"data":{"a":1,"\u0061":2}}]}}"#,
        r#"{"api_version":1,"collections":{"news":[{"data":{"items":[{"x":0,"x":1}]}}]}}"#,
    ] {
        assert_eq!(
            Source::export(json.as_bytes()).err(),
            Some(SourceError::Invalid)
        );
    }
}

#[test]
fn rejects_unknown_versions_truncation_and_invalid_namespaces() {
    assert_eq!(
        Source::export(br#"{"api_version":2,"collections":{}}"#).err(),
        Some(SourceError::Version)
    );
    assert_eq!(
        Source::dump(2, "news", &[]).err(),
        Some(SourceError::Version)
    );
    assert_eq!(
        Source::dump(1, "*", &[]).err(),
        Some(SourceError::Collection)
    );
    for bytes in [&[0, 0, 0, 0][..], &[5, 0, 0, 0], &[0x1f, 0x8b]] {
        assert_eq!(
            Source::dump(1, "news", bytes).err(),
            Some(SourceError::Invalid)
        );
    }
}

#[tokio::test]
async fn verifies_scope_version_and_claimed_digest_per_row()
-> Result<(), Box<dyn std::error::Error>> {
    let payload = json!({"title":"Festival"});
    let digest = BlobId::digest(br#"{"title":"Festival"}"#).to_string();
    let key = format!("news.{}", Uuid::from_u128(1));
    let export = json!({"api_version":1,"collections":{"news":[
        {"key":key, "version":3, "revision":2, "data":payload, "digest":digest},
        {"key":key, "version":1, "revision":2, "data":payload},
        {"key":key, "version":3, "revision":1, "data":payload, "digest":"mismatch"},
        {"key":format!("elsewhere.{}", Uuid::from_u128(2)), "version":1, "revision":1, "data":payload},
        {"key":"wrong", "version":1, "revision":1, "data":payload},
        {"key":key, "version":4, "revision":3, "data":payload, "expired_at":{"seconds":1}},
        {"key":key, "version":5, "revision":4, "data":payload, "deleted_at":{"$date":"tomorrow"}},
        {"key":key, "version":6, "revision":5, "data":payload, "cached":true}
    ]}});
    let rows = Source::export(&serde_json::to_vec(&export)?)?
        .scan()
        .await?;
    assert_eq!(rows.len(), 8);
    assert_eq!(rows[0].digest, digest);
    assert!(rows[0].issue.is_none());
    assert!(rows[1..5].iter().all(|row| row.issue.is_some()));
    assert!(rows[3..5].iter().all(|row| row.key.starts_with("invalid-")));
    assert!(rows[5..].iter().all(|row| row.transient));
    Ok(())
}

#[tokio::test]
async fn mongo_dumps_and_extended_json_have_the_same_digest()
-> Result<(), Box<dyn std::error::Error>> {
    let uuid = Uuid::from_u128(13);
    let binary = Binary {
        subtype: BinarySubtype::Uuid,
        bytes: uuid.as_bytes().to_vec(),
    };
    let doc = doc! {
        "key": binary.clone(),
        "revision": 1_i64,
        "version": 2_i64,
        "data": { "items": [binary, 5.0, true, "text"] }
    };
    let bytes = doc.to_vec()?;
    let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
    gzip.write_all(&bytes)?;
    let wrapped = json!({"$binary":{"base64":STANDARD.encode(uuid.as_bytes()),"subType":"04"}});
    let export = json!({"api_version":1,"collections":{"news":[{
        "key":wrapped, "version":{"$numberLong":"2"}, "revision":1,
        "data":{"items":[wrapped, {"$numberDouble":"5"}, true, "text"]}
    }]}});
    let records = Source::export(&serde_json::to_vec(&export)?)?
        .scan()
        .await?;
    assert_eq!(records[0].key, format!("news.{uuid}"));
    assert_eq!(records[0].value["items"][0], uuid.to_string());
    assert!(records[0].issue.is_none());
    for bytes in [bytes, gzip.finish()?] {
        assert!(Source::dump(1, "news", &bytes)?.scan().await? == records);
    }
    Ok(())
}
