//! Generate the HTTP contract from exactly the descriptors visible to a caller.

use atoll_ops::{
    Contract as OperationContract,
    auth::{ChangePassword, Contract, Login, Logout},
};
use atoll_types::{
    ApiError, CallRequest, CallResponse, CsrfToken, EventAck, EventFrame, EventSubscription,
    EventTicket, Impact, OperationDescriptor, OperationId, Page, Plan, Scope,
};
use schemars::{
    JsonSchema, Schema,
    generate::SchemaSettings,
    schema_for,
    transform::{RecursiveTransform, Transform},
};
use serde_json::{Value, json};

/// Render an OpenAPI 3.1 document. Use the current network catalogue at
/// the HTTP boundary. Reserve the complete catalog for offline publication.
pub fn document<'a, 's: 'a>(
    descriptors: impl IntoIterator<Item = &'a OperationContract<'s>>,
) -> Value {
    let mut components = components();
    let mut paths = paths();
    for op in descriptors {
        let path = format!("/v1/operations/{}", op.name);
        match op.name {
            "tiles.get" => paths[crate::tiles::TILE] = map_artifact(MapArtifact::Tile),
            "tiles.thumbnail" => {
                paths[crate::tiles::THUMBNAIL] = map_artifact(MapArtifact::Thumbnail)
            }
            "tiles.atlas" => paths[crate::tiles::ATLAS] = map_artifact(MapArtifact::Atlas),
            "upload.begin" => {
                paths[crate::uploads::UPLOADS] = upload_route(false);
                paths[crate::uploads::PARTS] = upload_route(true);
            }
            "discord.get" => paths[crate::discord::ROUTE] = interaction_route(),
            "asset.get" => paths[crate::uploads::ASSET] = asset_route(),
            _ => {}
        }
        if crate::access::node_operation(op.name) {
            components["securitySchemes"]["node"] = json!({
                "type": "http", "scheme": "bearer",
                "description": "Network-scoped node credential bound to the registered node."
            });
        }
        paths[path] = json!({"post": operation(&mut components["schemas"], op)});
    }
    json!({
        "openapi": "3.1.0",
        "info": {"title": "Atoll management API", "version": "1"},
        "jsonSchemaDialect": "https://json-schema.org/draft/2020-12/schema",
        "security": [{"bearer": []}, {"session": []}],
        "paths": paths,
        "components": components,
    })
}

// Binary representations have exactly the visibility of their registry reads.
enum MapArtifact {
    Tile,
    Thumbnail,
    Atlas,
}

fn map_artifact(kind: MapArtifact) -> Value {
    let tile = matches!(kind, MapArtifact::Tile);
    let (operation, summary) = match kind {
        MapArtifact::Tile => (
            "downloadMapTile",
            "Read an immutable tile from a pinned report",
        ),
        MapArtifact::Thumbnail => ("downloadMapThumbnail", "Read the latest revision thumbnail"),
        MapArtifact::Atlas => (
            "downloadMapAtlas",
            "Read the private Minecraft sprites for a pinned preview",
        ),
    };
    let mut params = vec![json!({"$ref":"#/components/parameters/Scope"})];
    let mut path = vec!["map", "revision"];
    if tile {
        path.extend(["report", "key"]);
        params.push(json!({"name":"If-None-Match","in":"header","schema":{"type":"string"}}));
    }
    if matches!(kind, MapArtifact::Atlas) {
        path.push("report");
    }
    if matches!(kind, MapArtifact::Thumbnail) {
        params.push(json!({"name":"preset","in":"query","schema":{"type":"string","enum":["overhead","isometric"],"default":"overhead"}}));
    }
    for name in path {
        params.push(json!({"name":name,"in":"path","required":true,"schema":{"type":"string"}}));
    }
    let mime = if !matches!(kind, MapArtifact::Thumbnail) {
        "application/octet-stream"
    } else {
        "image/png"
    };
    let mut headers = trace_header();
    headers["ETag"] = json!({"schema":{"type":"string"},"description":"Quoted BLAKE3 digest"});
    headers["Cache-Control"] = json!({"schema":{"type":"string"}});
    let mut responses = json!({
        "200":{"description":"Authorized map artifact", "headers":headers, "content":{(mime):{}}},
        "default":{"$ref":"#/components/responses/Failure"}
    });
    if tile {
        responses["304"] = json!({"description":"Cached tile is current", "headers":headers});
    }
    json!({"get":{
        "operationId":operation,
        "summary":summary,
        "x-capability":"maps.read", "parameters":params, "responses":responses
    }})
}

// Raw bodies stream into the upload namespace under the same browser checks.
fn upload_route(part: bool) -> Value {
    let mut params = vec![json!({"$ref":"#/components/parameters/Scope"})];
    if part {
        params
            .push(json!({"name":"upload","in":"path","required":true,"schema":{"type":"string"}}));
        params.push(json!({"name":"offset","in":"query","required":true,"schema":{"type":"integer","minimum":0}}));
    } else {
        params.push(json!({"name":"kind","in":"query","required":true,"schema":{"type":"string","enum":["asset","world","part"]}}));
        params.push(json!({"name":"name","in":"query","schema":{"type":"string","maxLength":255}}));
    }
    let ok = if part { "200" } else { "201" };
    json!({"post":{
        "operationId": if part { "appendUploadPart" } else { "uploadFile" },
        "summary": if part { "Append one raw part of up to 4 MiB to an open upload" } else { "Stream one file and return its upload handle, size and BLAKE3 digest" },
        "x-capability": "content.write, maps.write or parts.manage by kind",
        "security": [{"bearer": []}, {"session": [], "csrf": []}],
        "parameters": params,
        "requestBody": {"required": true, "content": {"application/octet-stream": {}}},
        "responses": {
            (ok): {"description": "Stored", "headers": trace_header(), "content": {"application/json": {"schema": {"type":"object"}}}},
            "413": {"$ref":"#/components/responses/Failure"},
            "default": {"$ref":"#/components/responses/Failure"}
        }
    }})
}

// Discord calls this route with its own signature instead of a credential.
fn interaction_route() -> Value {
    json!({"post":{
        "operationId": "discordInteraction",
        "summary": "Receive a signed interaction of the network's own Discord application",
        "description": "Only for Discord. Answers 404 until discord.configure sets the application's public key.",
        "security": [],
        "parameters": [
            {"name":"network","in":"path","required":true,"schema":{"type":"string"}},
            {"name":"X-Signature-Ed25519","in":"header","required":true,"schema":{"type":"string","pattern":"^[0-9a-fA-F]{128}$"}},
            {"name":"X-Signature-Timestamp","in":"header","required":true,"schema":{"type":"string"}}
        ],
        "requestBody": {"required": true, "content": {"application/json": {"schema": {"type":"object"}}}},
        "responses": {
            "200": {"description": "Interaction response", "content": {"application/json": {"schema": {"type":"object"}}}},
            "400": {"description": "Signed, but not a known interaction"},
            "401": {"description": "Missing or wrong signature, or an old timestamp"},
            "404": {"description": "No Discord application is configured for this network"},
            "408": {"description": "The body did not arrive in time"},
            "413": {"description": "Body too large"},
            "429": {"description": "Rate limit exceeded"},
            "503": {"description": "Unavailable or at capacity"}
        }
    }})
}

fn asset_route() -> Value {
    json!({"get":{
        "operationId": "downloadAsset",
        "summary": "Read the bytes of a library asset in the caller's scope",
        "x-capability": "content.read",
        "parameters": [
            {"$ref":"#/components/parameters/Scope"},
            {"name":"hash","in":"path","required":true,"schema":{"type":"string","pattern":"^[0-9a-f]{64}$"}}
        ],
        "responses": {
            "200": {"description": "Asset bytes", "headers": trace_header(),
                "content": {"image/png": {}, "audio/ogg": {}, "application/json": {}}},
            "default": {"$ref":"#/components/responses/Failure"}
        }
    }})
}

fn output<T: JsonSchema>() -> Value {
    SchemaSettings::default()
        .for_serialize()
        .into_generator()
        .into_root_schema_for::<T>()
        .into()
}

// Each descriptor starts out as a standalone JSON Schema. Preserve its own
// definitions (unrelated operations can reuse type names) and rebase local
// pointers to the new document root. Only visit schemas, never examples or defaults.
fn component(schemas: &mut Value, name: &str, mut value: Value) -> Value {
    let root = format!("#/components/schemas/{name}");
    if let Ok(schema) = <&mut Schema>::try_from(&mut value) {
        schema.remove("$schema");
        RecursiveTransform(|sub: &mut Schema| {
            if let Some(Value::String(reference)) = sub.get_mut("$ref")
                && (reference == "#" || reference.starts_with("#/"))
            {
                reference.replace_range(..1, &root);
            }
        })
        .transform(schema);
    }
    schemas[name] = value;
    json!({"$ref": root})
}

fn components() -> Value {
    let mut schemas = json!({});
    let mut call: Value = schema_for!(CallRequest).into();
    call["if"] = json!({"required": ["mode"], "properties": {"mode": {"const": "apply"}}});
    call["else"] = json!({"properties": {"idempotency_key": {"type": "null"}}});
    for (name, value) in [
        ("ApiError", output::<ApiError>()),
        ("CallRequest", call),
        ("CallResponse", output::<CallResponse<Value>>()),
        ("OperationPage", output::<Page<OperationDescriptor>>()),
        ("Scope", schema_for!(Scope).into()),
        ("OperationId", schema_for!(OperationId).into()),
        ("Impact", output::<Impact>()),
        ("Plan", output::<Plan>()),
        ("CsrfToken", output::<CsrfToken>()),
        ("EventSubscription", schema_for!(EventSubscription).into()),
        ("EventTicket", output::<EventTicket>()),
        ("EventFrame", output::<EventFrame>()),
        ("EventAck", schema_for!(EventAck).into()),
    ] {
        component(&mut schemas, name, value);
    }
    json!({
        "schemas": schemas,
        "securitySchemes": {
            "bearer": {"type": "http", "scheme": "bearer", "description": "API credentials only"},
            "session": {"type": "apiKey", "in": "cookie", "name": "atoll_session"},
            "csrf": {"type": "apiKey", "in": "header", "name": "x-atoll-csrf",
                "description": "Fetch the session-bound value from GET /v1/session/csrf."},
            "ticket": {"type": "apiKey", "in": "header", "name": "Sec-WebSocket-Protocol",
                "description": "Offer atoll.v1 and ticket.<ticket> using a single-use event ticket."}
        },
        "parameters": {
            "Scope": {"in": "header", "name": "x-atoll-scope",
                "description": "Exact resource scope. Omit for an installation-wide request.",
                "content": {"application/json": {"schema": {"$ref": "#/components/schemas/Scope"}}}},
            "Origin": {"in": "header", "name": "Origin", "schema": {"type": "string"},
                "description": "The configured trusted origin is required for cookie requests that POST or upgrade."},
            "Confirmation": {"in": "header", "name": "x-atoll-confirm-plan", "schema": {"type": "string"},
                "description": "Protected apply only. A staff reviewer must explicitly confirm the exact plan digest."},
            "ApprovalToken": {"in": "header", "name": "x-atoll-approval-token", "schema": {"type": "string"},
                "description": "Apply only. The single-use approval_token returned with a plan issued on an agent surface, such as the Studio assistant. Bound to that plan, its input and this caller."}
        },
        "headers": {"TraceId": {"required": true, "description": "Request correlation ID",
            "schema": {"$ref": "#/components/schemas/OperationId"}}},
        "responses": {"Failure": {
            "description": "Request rejected or execution failed. Inspect code, details and retryable.",
            "headers": trace_header(),
            "content": {"application/json": {"schema": {"$ref": "#/components/schemas/ApiError"}}}
        }}
    })
}

fn trace_header() -> Value {
    json!({"x-trace-id": {"$ref": "#/components/headers/TraceId"}})
}

fn responses(schema: Value) -> Value {
    json!({
        "200": {
            "description": "Success", "headers": trace_header(),
            "content": {"application/json": {"schema": schema}}
        },
        "default": {"$ref": "#/components/responses/Failure"}
    })
}

fn post_security() -> Value {
    json!([{"bearer": []}, {"session": [], "csrf": []}])
}

fn paths() -> Value {
    json!({
        "/packs/{digest}.zip": {
            "parameters": [
                {"in": "path", "name": "digest", "required": true,
                 "schema": {"type": "string", "pattern": "^[0-9a-f]{64}$"}},
                {"in": "header", "name": "If-None-Match", "schema": {"type": "string"}}
            ],
            "get": pack_download(false),
            "head": pack_download(true)
        },
        "/v1/operations": {"get": {
            "operationId": "discover", "summary": "List operations available to this principal",
            "parameters": [
                {"$ref": "#/components/parameters/Scope"},
                {"in": "query", "name": "cursor", "schema": {"type": "string"},
                 "description": "Opaque continuation returned by the previous page."}
            ],
            "responses": responses(json!({"$ref": "#/components/schemas/OperationPage"}))
        }},
        "/v1/openapi.json": {"get": {
            "operationId": "openapi", "summary": "Describe the authorized API surface",
            "parameters": [{"$ref": "#/components/parameters/Scope"}],
            "responses": responses(json!({"type": "object", "required": ["openapi", "info", "paths"]}))
        }},
        "/v1/session/csrf": {"get": {
            "operationId": "sessionCsrf", "summary": "Fetch the current session's CSRF proof",
            "security": [{"session": []}],
            "parameters": [{"$ref": "#/components/parameters/Scope"}],
            "responses": responses(json!({"$ref": "#/components/schemas/CsrfToken"}))
        }},
        "/v1/events/ticket": {"post": {
            "operationId": "eventTicket", "summary": "Authorize one WebSocket subscription",
            "security": post_security(),
            "parameters": [{"$ref": "#/components/parameters/Scope"}, {"$ref": "#/components/parameters/Origin"}],
            "requestBody": {"required": true, "content": {
                "application/json": {"schema": {"$ref": "#/components/schemas/EventSubscription"}}
            }},
            "responses": responses(json!({"$ref": "#/components/schemas/EventTicket"}))
        }},
        "/v1/events": {"get": {
            "operationId": "events", "summary": "Upgrade to a resumable event stream",
            "description": "Offer both subprotocols. Acknowledge each event cursor. Reconnect with a new ticket after a reset.",
            "security": [{"ticket": []}],
            "parameters": [{"$ref": "#/components/parameters/Origin"}],
            "responses": {
                "101": {"description": "WebSocket established using atoll.v1", "headers": trace_header()},
                "default": {"$ref": "#/components/responses/Failure"}
            },
            "x-server-message": {"$ref": "#/components/schemas/EventFrame"},
            "x-client-message": {"$ref": "#/components/schemas/EventAck"}
        }}
    })
}

fn pack_download(head: bool) -> Value {
    let mut op = json!({
        "operationId": if head { "statPack" } else { "downloadPack" },
        "summary": "Read an immutable published resource pack by BLAKE3 digest",
        "security": [],
        "responses": {
            "200": {"description": "Complete pack", "headers": {
                "ETag": {"schema": {"type": "string"}, "description": "Quoted ZIP digest"},
                "Content-Length": {"schema": {"type": "integer"}},
                "Cache-Control": {"schema": {"type": "string"}}
            }},
            "304": {"description": "Cached representation is current"},
            "404": {"description": "Unknown public ZIP"},
            "429": {"description": "Peer rate limit exceeded"},
            "503": {"description": "Pack host unavailable or at capacity"}
        }
    });
    if !head {
        op["parameters"] = json!([
            {"in": "header", "name": "Range", "schema": {"type": "string"}},
            {"in": "header", "name": "If-Range", "schema": {"type": "string"}}
        ]);
        let zip = json!({"application/zip": {}});
        op["responses"]["200"]["content"] = zip.clone();
        op["responses"]["206"] = json!({"description": "Single byte range", "content": zip,
            "headers": {"Content-Range": {"schema": {"type": "string"}}}});
        op["responses"]["416"] = json!({"description": "Unsatisfiable byte range"});
    }
    op
}

fn operation_access(op: &OperationContract<'_>) -> (Value, Vec<Value>) {
    if crate::access::node_operation(op.name) {
        let scope = json!({
            "in": "header", "name": "x-atoll-scope", "required": true,
            "description": "The network scope of the registered node.",
            "content": {"application/json": {"schema": {
                "$ref": "#/components/schemas/Scope", "required": ["network"]
            }}}
        });
        return (json!([{"node": []}]), vec![scope]);
    }

    let mut parameters = vec![json!({"$ref": "#/components/parameters/Origin"})];
    if op.name == Login::NAME {
        return (json!([]), parameters);
    }
    parameters.push(json!({"$ref": "#/components/parameters/Scope"}));
    if op.supports_plan {
        parameters.push(json!({"$ref": "#/components/parameters/Confirmation"}));
        parameters.push(json!({"$ref": "#/components/parameters/ApprovalToken"}));
    }
    (post_security(), parameters)
}

fn operation(schemas: &mut Value, op: &OperationContract<'_>) -> Value {
    // A changed password gives the session a new secret, like a login.
    let login = [Login::NAME, ChangePassword::NAME].contains(&op.name);
    let (security, parameters) = operation_access(op);
    let mut input = op.input_schema.clone();
    if crate::pages::domain_page(op) {
        input["properties"]["cursor"] = json!({
            "type": "null", "description": "Pass the continuation in the outer call envelope."
        });
    }
    let input = component(schemas, &format!("{}.Input", op.name), input);
    let mut result = op.output_schema.clone();
    if login && let Some(fields) = result["required"].as_array_mut() {
        // A browser gets an HttpOnly cookie and never sees the session secret.
        fields.retain(|field| field != "token");
        result["properties"]["token"]["description"] =
            json!("Returned once to non-browser callers without an Origin header.");
    }
    let output = component(schemas, &format!("{}.Output", op.name), result);
    let mut request = json!({"type": "object", "properties": {"input": input}});
    if op.input_schema["required"]
        .as_array()
        .is_some_and(|fields| !fields.is_empty())
        || op.input_schema["type"]
            .as_str()
            .is_some_and(|kind| kind != "object")
    {
        request["required"] = json!(["input"]);
    }
    let output = if op.supports_plan {
        request["if"] = json!({"required": ["mode"], "properties": {"mode": {"const": "apply"}}});
        request["then"] =
            json!({"required": ["plan_id"], "properties": {"plan_id": {"type": "string"}}});
        request["else"] = json!({"properties": {"plan_id": {"type": "null"}}});
        request["properties"]["cursor"] = json!({"type": "null"});
        json!({
            "description": "dry_run returns Impact, plan returns Plan and apply returns the operation output.",
            "anyOf": [{"$ref": "#/components/schemas/Impact"}, {"$ref": "#/components/schemas/Plan"}, output]
        })
    } else {
        output
    };
    let mut responses = responses(json!({"allOf": [
        {"$ref": "#/components/schemas/CallResponse"},
        {"type": "object", "properties": {"output": output}}
    ]}));
    if login || op.name == Logout::NAME {
        responses["200"]["headers"]["Set-Cookie"] = json!({
            "description": "Successful browser apply sets or expires the HttpOnly staff session cookie.",
            "schema": {"type": "string"}
        });
    }
    json!({
        "operationId": op.name, "summary": op.summary, "description": op.description,
        "x-version": op.version, "x-capability": op.capability, "x-risk": op.risk,
        "x-idempotent": op.idempotent, "x-supports-plan": op.supports_plan,
        "security": security,
        "parameters": parameters,
        "requestBody": {"required": true, "content": {"application/json": {
            "schema": {"allOf": [{"$ref": "#/components/schemas/CallRequest"}, request]}
        }}},
        "responses": responses
    })
}
