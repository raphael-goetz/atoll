//! The public interaction endpoint: signature, limits and equal answers.
//! Keys are generated here and nothing contacts Discord.
#![cfg(test)]

use std::{
    net::{Ipv4Addr, SocketAddr},
    time::{Duration, Instant},
};

use atoll_api::Api;
use atoll_auth::{
    Authenticator, Scope,
    players::{PlayerSession, Subject, game::Command},
    registry,
};
use atoll_ops::{Call, Context, Mode, Plan, PrincipalKind, Registry};
use atoll_store::{ReadTransaction, Storage, Store, Table, WriteTransaction};
use atoll_types::{
    ErrorCode, InstanceId, NetworkId, OperationId, Timestamp, TokenId,
    players::{Destination, Profile},
};
use axum::{
    Router,
    body::{Body, to_bytes},
    extract::ConnectInfo,
    http::{Request, StatusCode},
    response::Response,
};
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{Value, json};
use tower::ServiceExt;

const DISCORD: &str = "123456789012345678";

struct Fixture {
    store: Store,
    owner: String,
    auth: Authenticator,
    app: Router,
    network: NetworkId,
    key: Ed25519KeyPair,
    _dir: tempfile::TempDir,
}

fn key() -> Ed25519KeyPair {
    let mut seed = [0; 32];
    getrandom::fill(&mut seed).unwrap();
    Ed25519KeyPair::from_seed_unchecked(&seed).unwrap()
}

fn command(user: &str, code: &str) -> String {
    json!({
        "type": 2, "member": {"user": {"id": user}},
        "data": {"name": "link", "options": [{"name": "code", "type": 3, "value": code}]},
    })
    .to_string()
}

async fn change(registry: &Registry, ctx: &Context, name: &str, input: Value) -> Value {
    let mut call = Call {
        input,
        mode: Mode::Plan,
        plan_id: None,
    };
    let plan = registry.dispatch(&ctx.fresh(), name, call.clone()).await;
    let plan: Plan = serde_json::from_value(plan.unwrap()).unwrap();
    call.mode = Mode::Apply;
    call.plan_id = Some(plan.plan_id);
    let approved = ctx.fresh().with_approval(&plan, &ctx.principal);
    registry.dispatch(&approved, name, call).await.unwrap()
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let auth = Authenticator::new(store.clone());
        let network = NetworkId::generate();
        let key = key();
        let password = OperationId::generate().to_string();
        auth.bootstrap("owner", "Owner", &password).unwrap();
        let owner = auth.login("owner", &password, "test").unwrap();
        let ctx = auth.context(
            auth.authenticate(
                &owner.token,
                PrincipalKind::Staff,
                Some(Scope::Network(network)),
            )
            .unwrap(),
        );
        let registry = registry().unwrap();
        let input = json!({"public_key": hex::encode(key.public_key().as_ref())});
        change(&registry, &ctx, "discord.configure", input).await;
        let app = Api::new(registry, store.clone())
            .with_authenticator(auth.clone())
            .router();
        Self {
            store,
            owner: owner.token,
            auth,
            app,
            network,
            key,
            _dir: dir,
        }
    }

    fn player(&self, number: u32) -> PlayerSession {
        let subject = Subject {
            network: self.network,
            player: format!("00000000-0000-4000-8000-{number:012}")
                .parse()
                .unwrap(),
        };
        let profile = Profile {
            name: format!("Synthetic{number}"),
            skin: None,
        };
        let destination = Destination {
            proxy: InstanceId::generate(),
            backend: InstanceId::generate(),
            world: "lobby".into(),
        };
        self.auth
            .player_login(subject, profile, destination)
            .unwrap()
    }

    fn code(&self, game: &PlayerSession) -> String {
        let answer = self.auth.game_command(game, Command::LinkDiscord).unwrap();
        let rest = answer.strip_prefix("Your code is ").expect(&answer);
        rest.split('.').next().unwrap().to_owned()
    }

    /// Send `body` with a signature by `key` made `age` seconds ago.
    async fn send(
        &self,
        network: &str,
        key: &Ed25519KeyPair,
        age: i64,
        body: String,
        source: u8,
    ) -> Response {
        let timestamp = (Timestamp::now().into_jiff().as_second() - age).to_string();
        let signature = key.sign(format!("{timestamp}{body}").as_bytes());
        let mut request = Request::post(format!("/v1/discord/interactions/{network}"))
            .header("content-type", "application/json")
            .header("x-signature-ed25519", hex::encode(signature.as_ref()))
            .header("x-signature-timestamp", timestamp)
            .body(Body::from(body))
            .unwrap();
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from((
                Ipv4Addr::new(192, 0, 2, source),
                40_000,
            ))));
        self.app.clone().oneshot(request).await.unwrap()
    }

    async fn signed(&self, body: String) -> Response {
        let network = self.network.to_string();
        self.send(&network, &self.key, 0, body, 1).await
    }

    async fn content(&self, user: &str, code: &str) -> String {
        let response = self.signed(command(user, code)).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["cache-control"], "no-store");
        let answer = json(response).await;
        assert_eq!(answer["type"], 4);
        assert_eq!(answer["data"]["flags"], 64, "only the sender sees it");
        answer["data"]["content"].as_str().unwrap().to_owned()
    }
}

async fn json(response: Response) -> Value {
    let body = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
    serde_json::from_slice(&body).unwrap()
}

#[tokio::test]
async fn a_signed_command_links_and_refused_codes_look_alike() {
    let f = Fixture::new().await;
    let pong = f.signed(r#"{"type":1}"#.into()).await;
    assert_eq!(pong.status(), StatusCode::OK);
    assert_eq!(json(pong).await, json!({"type": 1}));

    let game = f.player(1);
    let code = f.code(&game);
    let start = Instant::now();
    let unknown = f.content("1", "AAAAAAAAAA").await;
    assert!(start.elapsed() >= Duration::from_millis(250));
    assert!(unknown.contains("does not work"), "{unknown}");
    let linked = f.content(DISCORD, &code).await;
    assert!(linked.contains("now linked"), "{linked}");
    assert!(linked.contains("`Synthetic1`"), "{linked}");
    // A used code and one that never existed get one answer, at one time.
    let start = Instant::now();
    assert_eq!(f.content("2", &code).await, unknown);
    assert!(start.elapsed() >= Duration::from_millis(250));
    let again = f.content(DISCORD, "AAAAAAAAAA").await;
    assert!(again.contains("already linked"), "{again}");
}

#[tokio::test]
async fn unsigned_foreign_old_and_large_requests_are_refused() {
    let f = Fixture::new().await;
    let network = f.network.to_string();
    let game = f.player(1);
    let code = f.code(&game);
    let body = command(DISCORD, &code);
    let foreign = key();
    let status = async |network: &str, key: &Ed25519KeyPair, age, body: &str| {
        f.send(network, key, age, body.to_owned(), 1).await.status()
    };
    let refused = StatusCode::UNAUTHORIZED;
    assert_eq!(status(&network, &foreign, 0, &body).await, refused);
    assert_eq!(status(&network, &f.key, 90, &body).await, refused);
    assert_eq!(status(&network, &f.key, -90, &body).await, refused);
    let request = Request::post(format!("/v1/discord/interactions/{network}"))
        .body(Body::from(body.clone()))
        .unwrap();
    let unsigned = f.app.clone().oneshot(request).await.unwrap();
    assert_eq!(unsigned.status(), refused);

    // A network without an application, and one that does not exist or parse.
    let missing = StatusCode::NOT_FOUND;
    let other = NetworkId::generate().to_string();
    assert_eq!(status(&other, &f.key, 0, &body).await, missing);
    assert_eq!(status("nonsense", &f.key, 0, &body).await, missing);

    let large = "x".repeat(33 * 1024);
    assert_eq!(
        status(&network, &f.key, 0, &large).await,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    assert_eq!(
        status(&network, &f.key, 0, "[]").await,
        StatusCode::BAD_REQUEST
    );
    // None of these used the code up.
    assert!(f.content(DISCORD, &code).await.contains("now linked"));
}

#[tokio::test]
async fn attempts_are_limited_per_account_source_and_network() {
    let f = Fixture::new().await;
    // One Discord account cannot keep guessing.
    let mut limited = 0;
    for _ in 0..12 {
        let content = f.content("7", "AAAAAAAAAA").await;
        limited += usize::from(content.contains("Too many attempts"));
    }
    assert!((1..=2).contains(&limited), "{limited}");
    // Nor can it use up the budget of the network with further attempts.
    for _ in 0..300 {
        let response = f.signed(command("7", "AAAAAAAAAA")).await;
        assert_eq!(response.status(), StatusCode::OK);
    }
    assert!(f.content("8", "AAAAAAAAAA").await.contains("does not work"));

    // Unsigned floods are cut per source and spend nothing of the network.
    let network = f.network.to_string();
    let foreign = key();
    let mut last = StatusCode::OK;
    for _ in 0..700 {
        let body = r#"{"type":1}"#.to_owned();
        last = f.send(&network, &foreign, 0, body, 2).await.status();
        if last == StatusCode::TOO_MANY_REQUESTS {
            break;
        }
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
    let ping = || r#"{"type":1}"#.to_owned();
    assert_eq!(f.signed(ping()).await.status(), StatusCode::OK);

    // Signed requests share the budget of their network, whatever the source.
    let mut last = StatusCode::OK;
    for n in 0..400_u32 {
        let source = 3 + (n % 2) as u8;
        last = f.send(&network, &f.key, 0, ping(), source).await.status();
        if last == StatusCode::TOO_MANY_REQUESTS {
            break;
        }
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn no_token_names_the_discord_application() {
    const CREDENTIALS: Table<TokenId, Value> = Table::new("auth.credentials", 1);
    let f = Fixture::new().await;
    let registry = registry().unwrap();
    let staff = f.auth.context(
        f.auth
            .authenticate(&f.owner, PrincipalKind::Staff, None)
            .unwrap(),
    );
    let scope = json!(Scope::Network(f.network));
    // REST takes no agent token at all, so the registry is asked as well. MCP
    // calls it with the same principal.
    for (kind, audience, status) in [
        ("api", PrincipalKind::Api, StatusCode::FORBIDDEN),
        ("agent", PrincipalKind::Agent, StatusCode::UNAUTHORIZED),
    ] {
        let token = |grant: &str| {
            json!({"kind":kind, "label":"test", "scope":scope, "capabilities":[grant],
                "expires_at":Timestamp::now().checked_add(Duration::from_secs(600)).unwrap()})
        };
        let refused = Call {
            input: token("discord.manage"),
            mode: Mode::Plan,
            plan_id: None,
        };
        let refused = registry
            .dispatch(&staff.fresh(), "token.create", refused)
            .await;
        assert_eq!(refused.unwrap_err().code, ErrorCode::Forbidden);

        // Nor does a token that already names the grant.
        let issued = change(&registry, &staff, "token.create", token("network.read")).await;
        let id: TokenId = serde_json::from_value(issued["id"].clone()).unwrap();
        f.store
            .write(|tx| {
                let mut row = tx.get(CREDENTIALS, &id)?.unwrap().value;
                row["delegation"]["capabilities"] = json!(["discord.manage", "network.read"]);
                tx.put(CREDENTIALS, &id, &row, None)?;
                Ok(())
            })
            .unwrap();
        let secret = issued["token"].as_str().unwrap();
        let principal = f
            .auth
            .authenticate(secret, audience, Some(Scope::Network(f.network)))
            .unwrap();
        assert!(principal.allows("network.read"), "{kind}");
        let ctx = f.auth.context(principal);
        let off = json!({"public_key": null});
        let call = Call {
            input: off.clone(),
            mode: Mode::Plan,
            plan_id: None,
        };
        let denied = registry.dispatch(&ctx, "discord.configure", call).await;
        assert_eq!(denied.unwrap_err().code, ErrorCode::Forbidden, "{kind}");
        let plan = atoll_types::PlanId::generate();
        for (name, body) in [
            ("discord.configure", json!({"input":off, "mode":"plan"})),
            (
                "discord.configure",
                json!({"input":off, "mode":"apply", "plan_id":plan}),
            ),
            ("discord.get", json!({"input":{}})),
        ] {
            let request = Request::post(format!("/v1/operations/{name}"))
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {secret}"))
                .header("x-atoll-scope", scope.to_string())
                .body(Body::from(body.to_string()))
                .unwrap();
            let response = f.app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), status, "{kind} {body}");
        }
    }
    let ping = f.signed(r#"{"type":1}"#.into()).await;
    assert_eq!(ping.status(), StatusCode::OK, "the key is still there");
}
