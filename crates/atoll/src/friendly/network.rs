//! Exercise the real network adapters against one live registry. Only the
//! service is a fixture. The three callers use the same scoped capability.

use std::{ffi::OsString, net::SocketAddr, path::Path, sync::Arc, time::Duration};

use atoll_api::Api;
use atoll_auth::Authenticator;
use atoll_ops::{
    Call, Context, Mode, PartCall, PartRuntime, Plan, PrincipalKind, Registry,
    uploads::{UploadKind, Uploads},
};
use atoll_store::{Store, View};
use atoll_types::{ApiError, NetworkId, OperationId, Scope, Timestamp};
use serde_json::{Value, json};

const NAME: &str = "trail.participation";

struct Service;

impl PartRuntime for Service {
    fn read(
        &self,
        _: &Context,
        call: PartCall<'_>,
        input: &Value,
        _: View<'_>,
    ) -> Result<Value, ApiError> {
        assert_eq!(call.name, NAME);
        assert_eq!(call.operation.uses, "trail.quests.participation");
        assert_eq!(input, &json!({"quest":"beacon"}));
        Ok(
            json!({"active":1, "completed":0, "steps":[{"step":"lighthouse","waiting":1,"abandoned":0}], "next_cursor":null}),
        )
    }
}

async fn approved(registry: &Registry, staff: &Context, name: &str, input: Value) -> Value {
    let mut call = Call {
        input,
        mode: Mode::Plan,
        plan_id: None,
    };
    let plan: Plan = serde_json::from_value(
        registry
            .dispatch(&staff.fresh(), name, call.clone())
            .await
            .unwrap(),
    )
    .unwrap();
    call.mode = Mode::Apply;
    call.plan_id = Some(plan.plan_id);
    registry
        .dispatch(
            &staff.fresh().with_approval(&plan, &staff.principal),
            name,
            call,
        )
        .await
        .unwrap()
}

async fn install(registry: &Registry, staff: &Context, store: &Store) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/parts/beacon-quests");
    let mut files = atoll_part::read_folder(&path).unwrap();
    files.remove("part.lock");
    // Use a right the bootstrap account can delegate to both credential kinds.
    // The operation registry tests also cover the original, part-owned right.
    let schema = files.get_mut("types/participation.json").unwrap();
    let mut declaration: Value = serde_json::from_slice(schema).unwrap();
    declaration["right"] = json!("content.read");
    *schema = serde_json::to_vec(&declaration).unwrap();
    let bytes = atoll_part::encode_folder(&files).unwrap();
    let receipt = Uploads::default()
        .receive(
            store,
            &staff.principal,
            UploadKind::Part,
            None,
            bytes.as_slice(),
        )
        .unwrap();
    approved(
        registry,
        staff,
        "part.install",
        json!({"upload":receipt.upload.unwrap()}),
    )
    .await;
}

#[tokio::test]
async fn one_part_operation_answers_the_terminal_http_and_mcp_and_leaves_all_three() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let registry = Arc::new(atoll_auth::registry().unwrap().with_part_runtime(Service));
    let auth = Authenticator::new(store.clone());
    let password = OperationId::generate().to_string();
    auth.bootstrap("owner", "Owner", &password).unwrap();
    let session = auth.login("owner", &password, "fixture").unwrap();
    let staff = |scope| {
        auth.context(
            auth.authenticate(&session.token, PrincipalKind::Staff, scope)
                .unwrap(),
        )
    };
    let local = staff(None);
    let scope = Scope::Network(NetworkId::generate());
    let network = staff(Some(scope.clone()));
    let issue = |kind: &str| {
        approved(
            &registry,
            &local,
            "token.create",
            json!({
                "kind":kind, "label":"test", "scope":scope, "capabilities":["content.read"],
                "expires_at":Timestamp::now().checked_add(Duration::from_secs(300)).unwrap()
            }),
        )
    };
    let api = issue("api").await;
    let agent = issue("agent").await;
    let token = api["token"].as_str().unwrap();
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    let origin = format!("http://{address}");
    let router = Api::new(registry.clone(), store.clone())
        .with_origin(origin.clone())
        .with_mcp(address, false)
        .unwrap()
        .router();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let client = atoll_client::Client::new(&origin)
        .unwrap()
        .bearer(token)
        .with_scope(scope.clone());
    assert!(
        !client
            .discover()
            .await
            .unwrap()
            .iter()
            .any(|op| op.name == NAME)
    );
    install(&registry, &network, &store).await;
    let descriptors = client.discover().await.unwrap();
    let op = descriptors.iter().find(|op| op.name == NAME).unwrap();
    assert_eq!(op.capability, "content.read");
    let input = json!({"quest":"beacon"});
    let rest = client.read::<Value>(NAME, &input).await.unwrap().output;
    assert_eq!(rest["steps"][0]["waiting"], 1);

    let scope_json = json!(scope).to_string();
    let argv = [
        "atoll",
        "trail",
        "participation",
        "--quest",
        "beacon",
        "--server",
        &origin,
        "--token",
        token,
        "--scope",
        &scope_json,
    ]
    .map(OsString::from);
    let ctx = Context::local();
    let cli = || crate::command(&registry, &ctx);
    let mut discovered = super::discover(cli(), &argv).await.unwrap();
    let matches = discovered.try_get_matches_from_mut(&argv).unwrap();
    crate::remote::check_leading(&discovered, &matches).unwrap();
    let terminal = crate::execute(&registry, &ctx, &matches).await.unwrap();
    assert_eq!(terminal, rest);

    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let call = || {
        http.post(format!("{origin}/v1/mcp"))
            .header("accept", "application/json, text/event-stream")
            .header("x-atoll-scope", &scope_json)
            .header("mcp-protocol-version", "2025-11-25")
            .bearer_auth(agent["token"].as_str().unwrap())
            .json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":op.tool_name(),"arguments":{"input":input}}
            }))
            .send()
    };
    let mcp: Value = call().await.unwrap().json().await.unwrap();
    assert_eq!(mcp["result"]["structuredContent"], rest);

    approved(
        &registry,
        &network,
        "part.disable",
        json!({"id":"trail.beacon_quests"}),
    )
    .await;
    assert!(client.read::<Value>(NAME, &input).await.is_err());
    assert!(
        super::discover(cli(), &argv)
            .await
            .unwrap()
            .find_subcommand("trail")
            .is_none()
    );
    let missing: Value = call().await.unwrap().json().await.unwrap();
    assert!(missing["error"].is_object());
    server.abort();
}
