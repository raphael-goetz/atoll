//! Check the distributed document and validate representative call envelopes.
#![cfg(test)]

use std::{fs, path::Path};

use atoll_api::document;
use atoll_ops::Principal;
use atoll_types::{ApiError, ErrorCode, Impact, OperationId, PlanId};
use serde_json::{Value, json};

#[test]
fn openapi_snapshot() {
    let registry = atoll_auth::registry().unwrap();
    let mut doc = document(registry.all_descriptors());
    // Unify the ordering with builds that enable serde_json/preserve_order.
    doc.sort_all_objects();
    let rendered = serde_json::to_string_pretty(&doc).unwrap() + "\n";
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/api/openapi.json");
    if std::env::var("ATOLL_BLESS_OPENAPI").as_deref() == Ok("1") {
        fs::write(&path, &rendered).unwrap();
    }
    let committed = fs::read_to_string(path).unwrap();
    let parsed: Value = serde_json::from_str(&committed).unwrap();
    assert!(
        committed == rendered,
        "OpenAPI drift. Review the registry and run ATOLL_BLESS_OPENAPI=1 cargo test -p atoll-api --test openapi openapi_snapshot"
    );
    assert_eq!(parsed["openapi"], "3.1.0");
    check_references(&parsed, &parsed);
    for op in registry.all_descriptors() {
        let post = &parsed["paths"][format!("/v1/operations/{}", op.name)]["post"];
        assert_eq!(post["operationId"], op.name);
        assert_eq!(post["x-capability"], op.capability);
        assert_eq!(post["x-version"], op.version);
        assert_eq!(post["x-risk"], json!(op.risk));
        assert_eq!(post["x-idempotent"], op.idempotent);
        for schema in [
            &post["requestBody"]["content"]["application/json"]["schema"],
            &post["responses"]["200"]["content"]["application/json"]["schema"],
        ] {
            validator(&parsed, schema);
        }
    }
}

fn check_references(root: &Value, value: &Value) {
    match value {
        Value::Array(values) => values.iter().for_each(|v| check_references(root, v)),
        Value::Object(map) => {
            if let Some(reference) = map.get("$ref") {
                let pointer = reference.as_str().unwrap().strip_prefix('#').unwrap();
                assert!(root.pointer(pointer).is_some(), "unresolved {reference}");
            }
            map.values().for_each(|v| check_references(root, v));
        }
        _ => {}
    }
}

fn validator(doc: &Value, schema: &Value) -> jsonschema::Validator {
    // OpenAPI 3.1 Schema Objects use JSON Schema with document-relative pointers.
    let root = json!({"components": doc["components"], "allOf": [schema]});
    jsonschema::validator_for(&root).unwrap()
}

#[test]
fn operation_schemas_check_input_mode_output_and_errors() {
    let registry = atoll_auth::registry().unwrap();
    let doc = document(registry.all_descriptors());
    let post = &doc["paths"]["/v1/operations/role.assign"]["post"];
    let request = validator(
        &doc,
        &post["requestBody"]["content"]["application/json"]["schema"],
    );
    let mut call = json!({"input": {
        "account_id": atoll_types::AccountId::generate(), "role": "viewer",
        "scope": {"network": atoll_types::NetworkId::generate()}
    }});
    assert!(request.is_valid(&call));
    call["idempotency_key"] = json!(OperationId::generate());
    assert!(!request.is_valid(&call));
    call["mode"] = json!("apply");
    assert!(!request.is_valid(&call));
    call["plan_id"] = json!(PlanId::generate());
    assert!(request.is_valid(&call));
    call["input"]["scope"]["network"] = json!(atoll_types::AccountId::generate());
    assert!(!request.is_valid(&call));

    let response = validator(
        &doc,
        &post["responses"]["200"]["content"]["application/json"]["schema"],
    );
    let trace = OperationId::generate();
    let mut result = json!({"trace_id": trace, "summary": "Assigned", "next_cursor": null,
        "output": Impact::default()});
    assert!(response.is_valid(&result));
    result["output"] = json!(atoll_types::AccountId::generate());
    assert!(response.is_valid(&result));
    result["output"] = json!(PlanId::generate());
    assert!(!response.is_valid(&result));
    let failure = validator(&doc, &json!({"$ref":"#/components/schemas/ApiError"}));
    let mut error = json!(ApiError::new(ErrorCode::Conflict, "Review again").with_trace(trace));
    assert!(failure.is_valid(&error));
    error["details"]["trace_id"] = json!(PlanId::generate());
    assert!(!failure.is_valid(&error));

    let audit = &doc["paths"]["/v1/operations/audit.query"]["post"];
    let request = validator(
        &doc,
        &audit["requestBody"]["content"]["application/json"]["schema"],
    );
    assert!(request.is_valid(&json!({"input": {}, "cursor": "opaque"})));
    assert!(!request.is_valid(&json!({"input": {"cursor": "opaque"}})));
}

#[test]
fn filtered_documents_exclude_restricted_paths_and_schema_components() {
    let registry = atoll_auth::registry().unwrap();
    let principal = Principal::new("reader", ["system.read"]);
    let doc = document(registry.descriptors(&principal));
    assert!(doc["paths"]["/v1/operations/system.info"].is_object());
    assert!(doc["paths"]["/v1/operations/account.create"].is_null());
    assert!(doc["components"]["schemas"]["account.create.Input"].is_null());
    assert!(doc["components"]["securitySchemes"]["node"].is_null());
    let tile = "/v1/maps/{map}/{revision}/tiles/{report}/{key}";
    let thumbnail = "/v1/maps/{map}/{revision}/thumbnail";
    let atlas = "/v1/maps/{map}/{revision}/atlas/{report}";
    assert!(doc["paths"][atlas].is_null());
    assert!(doc["paths"][tile].is_null() && doc["paths"][thumbnail].is_null());
    let reader = Principal::new("reader", ["maps.read"]);
    let maps = document(registry.descriptors(&reader));
    assert!(
        maps["paths"][atlas]["get"]["responses"]["200"]["content"]["application/octet-stream"]
            .is_object()
    );
    assert!(maps["paths"]["/v1/operations/map.pictures.configure"].is_null());
    assert!(maps["paths"][tile]["get"]["responses"]["304"].is_object());
    assert!(
        maps["paths"][thumbnail]["get"]["responses"]["200"]["content"]["image/png"].is_object()
    );
    assert!(!doc.to_string().contains("auth.admin"));
    check_references(&doc, &doc);
}

#[test]
fn agent_contract_requires_the_node_audience_and_network_header() {
    let registry = atoll_auth::registry().unwrap();
    let doc = document(registry.all_descriptors());
    assert_eq!(
        doc["components"]["securitySchemes"]["node"]["scheme"],
        "bearer"
    );
    for name in [
        "node.assignments",
        "node.report",
        "node.enroll",
        "node.heartbeat",
        "node.artifact",
        "node.secrets",
        "node.map",
    ] {
        let post = &doc["paths"][format!("/v1/operations/{name}")]["post"];
        assert_eq!(post["security"], json!([{"node":[]}]));
        let header = &post["parameters"][0];
        assert_eq!(header["name"], "x-atoll-scope");
        assert_eq!(header["required"], true);
        let scope = validator(&doc, &header["content"]["application/json"]["schema"]);
        assert!(scope.is_valid(&json!({"network":atoll_types::NetworkId::generate()})));
        assert!(!scope.is_valid(&json!({"group":atoll_types::GroupId::generate()})));
    }
}
