//! CL-038. Exercise the real registry, sealed store and access audit. The
//! node supervision test separately checks both pipes and all instance files.

use super::*;
use atoll_ops::{audit::AuditRow, control::NODE_SECRETS};

fn client(host: &Host, principal: Principal) -> Client<'_> {
    Client {
        registry: &host.registry,
        ctx: Authenticator::new(host.store.clone()).context(principal),
    }
}

pub(super) fn manager(host: &Host) -> Client<'_> {
    client(
        host,
        Principal::new(
            AccountId::generate().to_string(),
            [
                "network.read",
                "network.write",
                "network.scale",
                "secrets.manage",
                "secrets.read",
                "audit.read",
                "ops.production",
                control::NODE_ASSIGNMENTS,
            ],
        )
        .authenticated(PrincipalKind::Staff, TokenId::generate(), TestAuthority),
    )
}

fn credential(network: NetworkId, env: &str, service: &str, value: &str) -> Value {
    json!({"network_id":network,"environment":env,"service":service,"name":"database","value":value})
}

async fn preparing(host: &Host, f: &Fixture) -> (Value, Value, Vec<Plan>) {
    let admin = manager(host);
    let mut revision = f.template.clone();
    revision["manifest"]["secrets"] = json!(["database"]);
    // Being able to publish code alone must not grant it credentials.
    host.operator()
        .denied("template.publish", revision.clone())
        .await;
    let publish = admin.plan("template.publish", &revision).await;
    assert_eq!(
        publish.impact.changes["manifest"]["secrets"],
        json!(["database"])
    );
    admin
        .apply("template.publish", revision, &publish)
        .await
        .unwrap();
    let group = json!({
        "network_id":f.network, "name":"scores", "environment":"dev", "kind":"lobby",
        "template_id":f.template["template_id"], "revision":2, "policy":{"fixed":{"replicas":1}}
    });
    host.operator().denied("group.create", group.clone()).await;
    for heartbeat in [false, true] {
        if heartbeat {
            f.node.inventory(host, json!({})).await;
        }
        let blocked = admin.plan("group.create", &group).await;
        assert!(
            blocked
                .impact
                .warnings
                .iter()
                .any(|w| w.contains("service secret support"))
        );
        assert!(
            admin
                .apply("group.create", group.clone(), &blocked)
                .await
                .is_err()
        );
    }
    f.node
        .inventory(host, json!({"service_secrets":true}))
        .await;
    let start = admin.plan("group.create", &group).await;
    assert_eq!(start.impact.changes["secrets"], json!(["database"]));
    admin.apply("group.create", group, &start).await.unwrap();
    let a = f.node.poll(host).await["assignments"][0].clone();
    assert_eq!(
        start.impact.changes["service_secrets"][a["id"].as_str().unwrap()],
        json!(["database"])
    );
    let request = json!({
        "network_id":f.network,"node_id":f.node.id,"instance_id":a["id"],"generation":a["generation"]
    });
    f.node
        .client(host)
        .denied(NODE_SECRETS, request.clone())
        .await;
    f.node.report(host, &a, "preparing").await;
    (a, request, vec![publish, start])
}

#[tokio::test]
async fn plain_assignments_omit_empty_secret_lists() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    let snapshot = f.node.poll(&host).await;
    let work = &snapshot["assignments"][0];
    assert!(work["manifest"].is_object());
    assert!(work.get("secrets").is_none());
    assert!(work["manifest"].get("secrets").is_none());
}

#[tokio::test]
async fn only_the_preparing_node_gets_its_groups_secrets_and_the_audit_never_gets_values() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host {
        registry: atoll_auth::registry().unwrap(),
        store: Store::open(dir.path()).unwrap(),
    };
    let f = Fixture::with_replicas(&host, json!({"players":20}), "lobby", 0).await;
    let admin = manager(&host);
    let node = client(&host, f.node.client(&host).ctx.principal);
    let (a, request, mut plans) = preparing(&host, &f).await;
    assert!(!host.registry.mcp_allowed(NODE_SECRETS));
    admin.denied(NODE_SECRETS, request.clone()).await;
    let other = FakeNode::register(&host, f.network, "other").await;
    other
        .client(&host)
        .denied(NODE_SECRETS, request.clone())
        .await;
    let mut wrong_host = request.clone();
    wrong_host["node_id"] = json!(other.id);
    other.client(&host).denied(NODE_SECRETS, wrong_host).await;
    let mut stale = request.clone();
    stale["generation"] = json!(2);
    node.denied(NODE_SECRETS, stale).await;
    for field in ["service", "environment", "name"] {
        let mut forged = request.clone();
        forged[field] = json!("prod");
        let denied = node.preview(NODE_SECRETS, forged).await.unwrap_err();
        assert_eq!(denied.code, ErrorCode::InvalidInput);
    }

    // Neither another environment of the same service nor another service
    // of this environment can satisfy the grant.
    let values = [
        "synthetic-other-environment",
        "synthetic-other-service",
        "synthetic-current",
        "synthetic-replacement",
    ];
    for (env, service, value) in [("prod", "scores", values[0]), ("dev", "hub", values[1])] {
        admin
            .change("secret.set", credential(f.network, env, service, value))
            .await;
        let error = node
            .preview(NODE_SECRETS, request.clone())
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::NotFound);
        assert!(error.message.contains("hub") && error.message.contains("database"));
    }
    let input = credential(f.network, "dev", "scores", values[2]);
    let create = admin.plan("secret.set", &input).await;
    admin.apply("secret.set", input, &create).await.unwrap();
    plans.push(create);
    let mut extra = credential(f.network, "dev", "scores", values[1]);
    extra["name"] = json!("undeclared");
    admin.change("secret.set", extra).await;

    let first = node.read(NODE_SECRETS, request.clone()).await;
    assert!(first == json!({"database":values[2]}));
    assert!(node.read(NODE_SECRETS, request.clone()).await == first);
    let input = credential(f.network, "dev", "scores", values[3]);
    let rotate = admin.plan("secret.set", &input).await;
    admin.apply("secret.set", input, &rotate).await.unwrap();
    plans.push(rotate);
    let race = node
        .preview(NODE_SECRETS, request.clone())
        .await
        .unwrap_err();
    assert_eq!(race.code, ErrorCode::Conflict);
    assert_eq!(race.details["reason"], "secret_rotated");
    let issued = admin
        .read(
            "secret.list",
            json!({"environment":"dev","service":"scores"}),
        )
        .await;
    assert_eq!(issued[0]["stale_generations"][0]["version"], 1);
    for phase in ["starting", "ready"] {
        f.node.report(&host, &a, phase).await;
        node.denied(NODE_SECRETS, request.clone()).await;
    }
    let listed = admin
        .read(
            "secret.list",
            json!({"service":"scores","environment":"dev"}),
        )
        .await;
    assert_eq!(listed[0]["version"], 2);
    assert_eq!(
        listed[0]["stale_generations"],
        json!([{
            "network_id":f.network,"instance_id":a["id"],"generation":1,"version":1
        }])
    );
    let exported = admin
        .read("template.list", json!({"network_id":f.network}))
        .await;
    assert_eq!(
        exported[0]["revisions"]["2"]["secrets"],
        json!(["database"])
    );
    let audit = admin
        .read("audit.query", json!({"operation":NODE_SECRETS}))
        .await;
    let rows = audit["items"].as_array().unwrap();
    let successes: Vec<_> = rows
        .iter()
        .filter(|row| row["outcome"] == "success")
        .collect();
    assert_eq!(successes.len(), 2);
    assert_eq!(successes[0]["delegation"], json!(f.node.credential));
    assert!(rows.iter().any(|row| row["outcome"] == "denied"));
    let mut dump = Vec::new();
    let summary = host.store.export_snapshot(&mut dump).unwrap();
    assert!(summary.events > 0);
    let dump = String::from_utf8(dump).unwrap();
    assert!(
        dump.lines()
            .any(|line| line.contains("operation.applied") && line.contains("secret.set"))
    );
    let visible = json!([plans, audit, listed, exported, f.node.poll(&host).await]).to_string();
    for value in values {
        assert!(!visible.contains(value));
        assert!(!dump.contains(value));
    }
}

struct AuditUnavailable;

impl AuditSink for AuditUnavailable {
    fn record(&self, _: &mut WriteTx, _: &AuditEvent<'_>) -> Result<(), ApiError> {
        unreachable!()
    }

    fn access(&self, _: &mut WriteTx, _: AuditRow) -> Result<(), ApiError> {
        Err(ApiError::new(ErrorCode::Unavailable, "Audit unavailable"))
    }
}

#[tokio::test]
async fn a_failed_audit_releases_and_pins_nothing_and_a_recreated_secret_has_a_new_version() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_replicas(&host, json!({"players":20}), "lobby", 0).await;
    let admin = manager(&host);
    let (a, request, _) = preparing(&host, &f).await;
    let input = |value| credential(f.network, "dev", "scores", value);
    admin
        .change("secret.set", input("synthetic-original"))
        .await;
    let mut broken = f.node.client(&host);
    broken.ctx = broken
        .ctx
        .with_service(WriteServices::new(host.store.clone(), AuditUnavailable));
    let failure = broken
        .preview(NODE_SECRETS, request.clone())
        .await
        .unwrap_err();
    assert_eq!(failure.code, ErrorCode::Unavailable);
    admin.change("secret.set", input("synthetic-next")).await;
    let node = f.node.client(&host);
    // Had the failed read left a version pin, this retry would conflict.
    let delivered = node.read(NODE_SECRETS, request.clone()).await;
    assert!(delivered["database"] == "synthetic-next");
    f.node.report(&host, &a, "starting").await;
    let key =
        json!({"network_id":f.network,"environment":"dev","service":"scores","name":"database"});
    admin.change("secret.delete", key).await;
    let listed = admin.read("secret.list", json!({})).await;
    assert_eq!(listed[0]["deleted"], true);
    assert_eq!(listed[0]["stale_generations"][0]["version"], 2);
    admin
        .change("secret.set", input("synthetic-recreated"))
        .await;
    let listed = admin.read("secret.list", json!({})).await;
    assert_eq!(listed[0]["version"], 3);
    assert_eq!(listed[0]["stale_generations"][0]["version"], 2);
    let mut failed = f.node.observation(&a, "failed");
    failed["restart"] = json!(true);
    node.change(control::NODE_REPORT, failed).await;
    let replacement = f.node.poll(&host).await["assignments"][0].clone();
    assert_eq!(replacement["generation"], 2);
    f.node.report(&host, &replacement, "preparing").await;
    node.denied(NODE_SECRETS, request.clone()).await;
    let mut retry = request;
    retry["generation"] = json!(2);
    assert!(node.read(NODE_SECRETS, retry.clone()).await["database"] == "synthetic-recreated");
    let scale = json!({"network_id":f.network,"group_id":a["group_id"],"replicas":0});
    admin.change("group.scale", scale).await;
    node.denied(NODE_SECRETS, retry).await;
    assert_eq!(
        admin.read("secret.list", json!({})).await[0]["stale_generations"],
        json!([])
    );
}

#[tokio::test]
async fn network_scopes_and_unbound_installation_credentials_are_isolated() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let admin = manager(&host);
    let unbound = json!({"environment":"dev","service":"scores","name":"database","value":"synthetic-unbound"});
    admin.change("secret.set", unbound.clone()).await;
    let f = Fixture::with_replicas(&host, json!({"players":20}), "lobby", 0).await;
    let (_, request, _) = preparing(&host, &f).await;
    let node = f.node.client(&host);
    let error = node
        .preview(NODE_SECRETS, request.clone())
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    let other = Fixture::named(&host, "other", json!({"players":20}), "lobby", 0).await;
    assert_eq!(
        admin.preview("secret.set", unbound).await.unwrap_err().code,
        ErrorCode::InvalidInput
    );
    let input = credential(other.network, "dev", "scores", "synthetic-other-network");
    admin.change("secret.set", input.clone()).await;
    let mut scoped = manager(&host);
    scoped.ctx.principal.scope = format!("network:{}", f.network);
    scoped.denied("secret.set", input).await;
    scoped
        .denied("secret.list", json!({"network_id":other.network}))
        .await;
    assert_eq!(scoped.read("secret.list", json!({})).await, json!([]));
    let error = node
        .preview(NODE_SECRETS, request.clone())
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    scoped
        .change(
            "secret.set",
            credential(f.network, "dev", "scores", "synthetic-bound"),
        )
        .await;
    assert!(node.read(NODE_SECRETS, request).await["database"] == "synthetic-bound");
    assert_eq!(
        scoped
            .read("secret.list", json!({}))
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let erase = json!({"unbound":true,"environment":"dev","service":"scores","name":"database"});
    scoped.denied("secret.delete", erase.clone()).await;
    admin.change("secret.delete", erase).await;
    assert_eq!(
        admin
            .read("secret.list", json!({}))
            .await
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[tokio::test]
async fn only_protected_secret_replacements_need_production_confirmation() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    let admin = manager(&host);
    admin
        .change(
            "environment.create",
            json!({"network_id": f.network, "name":"live", "production":true}),
        )
        .await;
    for env in ["live", "dev"] {
        let new = credential(f.network, env, "scores", "synthetic-original");
        let create = admin.plan("secret.set", &new).await;
        assert!(create.impact.approvals.is_empty());
        admin.apply("secret.set", new, &create).await.unwrap();
        let change = credential(f.network, env, "scores", "synthetic-replacement");
        let rotate = admin.plan("secret.set", &change).await;
        let result = host
            .registry
            .dispatch(
                &admin.ctx.fresh(),
                "secret.set",
                apply_call(change.clone(), &rotate),
            )
            .await;
        if env == "live" {
            assert_eq!(rotate.impact.approvals, ["ops.production"]);
            assert_eq!(result.unwrap_err().code, ErrorCode::Forbidden);
            let limited = host.client(Principal::new("manager", ["secrets.manage"]).authenticated(
                PrincipalKind::Staff,
                TokenId::generate(),
                TestAuthority,
            ));
            let plan = limited.plan("secret.set", &change).await;
            assert_eq!(
                limited
                    .apply("secret.set", change.clone(), &plan)
                    .await
                    .unwrap_err()
                    .code,
                ErrorCode::Forbidden
            );
            admin.apply("secret.set", change, &rotate).await.unwrap();
        } else {
            assert!(rotate.impact.approvals.is_empty());
            result.unwrap();
        }
    }
}

/// Whoever manages one network learns nothing about another one from the grants
/// that a change there would need.
#[tokio::test]
async fn a_refusal_in_another_network_does_not_tell_whether_a_template_has_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_replicas(&host, json!({"players":20}), "lobby", 0).await;
    let mut revision = f.template.clone();
    revision["manifest"]["secrets"] = json!(["database"]);
    manager(&host).change("template.publish", revision).await;

    let mut principal = Principal::new("neighbour", ["network.read", "network.write"])
        .authenticated(PrincipalKind::Staff, TokenId::generate(), TestAuthority);
    principal.scope = format!("network:{}", NetworkId::generate());
    let neighbour = host.client(principal);
    let refused = async |network: NetworkId| {
        let group = json!({
            "network_id":network, "name":"scores", "environment":"dev", "kind":"lobby",
            "template_id":f.template["template_id"], "revision":2,
            "policy":{"fixed":{"replicas":1}}
        });
        let error = neighbour.preview("group.create", group).await.unwrap_err();
        let guidance = error.guidance().map(str::to_owned);
        (error.code, error.message, guidance)
    };
    let known = refused(f.network).await;
    assert_eq!(known.0, ErrorCode::Forbidden);
    assert_eq!(known, refused(NetworkId::generate()).await);
}

#[tokio::test]
async fn secret_values_are_bounded_in_bytes_and_preserve_interior_whitespace() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let admin = manager(&host);
    let input = |value: &str| json!({"environment":"dev","service":"scores","name":"database","value":value});
    for value in [
        " ",
        "1234567",
        " 12345678",
        "12345678\n",
        "\u{2003}12345678",
        &"x".repeat(8193),
    ] {
        let err = admin.preview("secret.set", input(value)).await.unwrap_err();
        assert_eq!(err.details["path"], "/value");
        assert!(err.message.contains("8 bytes") && err.message.contains("whitespace"));
    }
    for value in ["12345678", "éééé", "first\nsecond", &"x".repeat(8192)] {
        admin.change("secret.set", input(value)).await;
        let scope = atoll_ops::secrets::SecretScope {
            environment: "dev".into(),
            service: "scores".into(),
        };
        assert!(
            atoll_ops::secrets::reveal(&host.store, &scope, "database")
                .unwrap()
                .as_str()
                == value
        );
    }
}

#[test]
fn credential_fields_are_masked_even_if_the_value_looks_like_an_opaque_identifier() {
    let registry = Registry::standard().unwrap();
    let set = registry
        .all_descriptors()
        .find(|op| op.name == "secret.set")
        .unwrap();
    let input = json!({"value":OperationId::generate()});
    assert_eq!(
        atoll_ops::audit::redact(&set.input_schema, &input)["value"],
        atoll_ops::audit::REDACTED
    );
}

#[tokio::test]
async fn a_missing_key_blocks_writes_without_replacing_the_key_or_ciphertext() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let admin = manager(&host);
    let input = json!({"environment":"dev","service":"scores","name":"database","value":"synthetic-original"});
    admin.change("secret.set", input.clone()).await;
    let key = host.store.data_dir().join("secrets.key");
    let saved = dir.path().join("saved.key");
    std::fs::rename(&key, &saved).unwrap();
    let mut another = input.clone();
    another["name"] = json!("other");
    let plan = admin.plan("secret.set", &another).await;
    let failed = admin.apply("secret.set", another, &plan).await.unwrap_err();
    assert_eq!(failed.code, ErrorCode::Unavailable);
    assert!(!key.exists());
    let foreign = tempfile::tempdir().unwrap();
    let other = Host::open(&foreign);
    manager(&other).change("secret.set", input.clone()).await;
    std::fs::copy(other.store.data_dir().join("secrets.key"), &key).unwrap();
    let mut rotate = input;
    rotate["value"] = json!("synthetic-replacement");
    let plan = admin.plan("secret.set", &rotate).await;
    let err = admin.apply("secret.set", rotate, &plan).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::Unavailable);
    assert!(err.message.contains("matching secrets.key"));
    std::fs::remove_file(&key).unwrap();
    std::fs::rename(saved, key).unwrap();
    let scope = atoll_ops::secrets::SecretScope {
        environment: "dev".into(),
        service: "scores".into(),
    };
    let value = atoll_ops::secrets::reveal(&host.store, &scope, "database").unwrap();
    assert!(value.as_str() == "synthetic-original");
}
