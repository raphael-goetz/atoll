//! Live staff console over real REST and WebSocket boundaries: the player
//! directory channel and the chat stream, including revocation mid-stream.
#![cfg(test)]

use std::{
    net::{Ipv4Addr, SocketAddr},
    time::Duration,
};

use atoll_api::Api;
use atoll_auth::{Authenticator, players::Subject};
use atoll_chat::{Audience, Enforcement, Pipeline, Preference};
use atoll_client::Client;
use atoll_store::Store;
use atoll_types::{
    ErrorCode, InstanceId, NetworkId, OperationId, Scope, Timestamp,
    chat::{Configuration, Message, Origin, Route},
    moderation::{Check, CheckContext},
    players::{Destination, PlayerRef, Profile},
};
use serde_json::{Value, json};
use tokio::{net::TcpListener, time::timeout};

const WAIT: Duration = Duration::from_secs(5);

struct Everyone(Vec<PlayerRef>);

impl Audience for Everyone {
    fn candidates(&self, _: &Route) -> &[PlayerRef] {
        &self.0
    }
    fn reply_target(&self, _: PlayerRef) -> Option<PlayerRef> {
        None
    }
    fn member(&self, _: PlayerRef, _: &Route) -> bool {
        true
    }
    fn muted(&self, _: PlayerRef, _: &Route) -> bool {
        false
    }
    fn blocked(&self, _: PlayerRef, _: PlayerRef) -> bool {
        false
    }
    fn visible(&self, _: PlayerRef, _: PlayerRef) -> bool {
        true
    }
    fn preference(&self, _: PlayerRef, _: &Route) -> Preference {
        Preference::Receive
    }
}

struct Host {
    url: String,
    owner: Client,
    auth: Authenticator,
    network: NetworkId,
    pipeline: Pipeline,
    audience: Everyone,
    server: tokio::task::JoinHandle<()>,
    _dir: tempfile::TempDir,
}

impl Drop for Host {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Host {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let auth = Authenticator::new(store.clone());
        let password = OperationId::generate().to_string();
        auth.bootstrap("owner", "Owner", &password).unwrap();
        let session = auth.login("owner", &password, "fixture").unwrap().token;
        let network = NetworkId::generate();
        let pipeline = Pipeline::new(network, Configuration::default()).unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let router = Api::new(atoll_auth::registry().unwrap(), store.clone())
            .with_origin(url.clone())
            .with_chat_history(pipeline.history())
            .router();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        Self {
            owner: Client::new(&url).unwrap().cookie(&session),
            auth,
            url,
            network,
            pipeline,
            audience: Everyone(vec![PlayerRef::generate(), PlayerRef::generate()]),
            server,
            _dir: dir,
        }
    }

    async fn approved(&self, name: &str, input: Value) -> Value {
        let plan = self.owner.plan(name, &input).await.unwrap();
        self.owner
            .clone()
            .confirm(&plan.digest)
            .apply::<Value>(name, &input, plan.plan_id, None)
            .await
            .unwrap()
            .output
    }

    /// A staff account with one network-scoped role and its scoped client.
    async fn staff(&self, handle: &str, role: &str) -> (Client, Value) {
        let password = OperationId::generate().to_string();
        let account = self
            .approved(
                "account.create",
                json!({"handle":handle,"display_name":handle,"password":password}),
            )
            .await;
        let assignment = json!({"account_id":account,"role":role,"scope":{"network":self.network}});
        self.approved("role.assign", assignment.clone()).await;
        self.auth.reset_password(handle, &password).unwrap();
        let token = self.auth.login(handle, &password, "fixture").unwrap().token;
        let client = Client::new(&self.url)
            .unwrap()
            .cookie(token)
            .with_scope(Scope::Network(self.network));
        (client, assignment)
    }

    fn say(&mut self, text: &str) {
        let sender = self.audience.0[0];
        let message = Message {
            sender,
            route: Route::Public,
            raw: text.into(),
            origin: Origin::Unsigned,
            client_timestamp: None,
        };
        let context = CheckContext::new(
            sender,
            Check::Chat {
                channel: "public".into(),
            },
        );
        let sent = self.pipeline.dispatch(
            &message,
            &context,
            Enforcement::Snapshot(&[]),
            &self.audience,
            Timestamp::now(),
            |_| true,
        );
        assert!(sent.record.delivered > 0);
    }
}

async fn page(client: &Client, after: u64, extra: Value) -> Result<Value, atoll_types::ApiError> {
    let mut input = json!({"after":after,"limit":20});
    if let Value::Object(map) = extra {
        for (key, value) in map {
            input[key] = value;
        }
    }
    client
        .read::<Value>("chat.stream", &input)
        .await
        .map(|r| r.output)
}

#[tokio::test]
async fn revoked_chat_access_ends_the_live_stream_and_refuses_the_saved_cursor() {
    let mut host = Host::new().await;
    let (warden, mut assignment) = host.staff("warden", "moderator").await;
    let (helper, _) = host.staff("helper", "supporter").await;
    host.say("first line");
    let first = page(&warden, 0, json!({})).await.unwrap();
    assert_eq!(first["messages"][0]["texts"], json!(["first line"]));
    assert_eq!(first["messages"][0]["channel"], "public");
    let saved = first["next"].as_u64().unwrap();
    // Only public channels, checked on the server per channel.
    let private = page(&warden, 0, json!({"channel":"staff"})).await;
    assert_eq!(private.unwrap_err().code, ErrorCode::Forbidden);
    let filtered = page(&warden, 0, json!({"player":PlayerRef::generate()}))
        .await
        .unwrap();
    assert_eq!(filtered["messages"], json!([]));
    assert_eq!(filtered["next"], saved);
    // Supporters hold no chat grant at all.
    let denied = page(&helper, 0, json!({})).await;
    assert_eq!(denied.unwrap_err().code, ErrorCode::Forbidden);
    assert!(helper.events("chat.stream", 0).await.is_err());

    // The live channel announces new lines after the saved cursor.
    let mut stream = warden.events("chat.stream", saved).await.unwrap();
    host.say("second line");
    let event = timeout(WAIT, stream.recv()).await.unwrap().unwrap();
    assert!(event.cursor > saved);
    let next = page(&warden, saved, json!({})).await.unwrap();
    assert_eq!(next["messages"][0]["texts"], json!(["second line"]));
    let resume = next["next"].as_u64().unwrap();

    // A cursor from before a host restart. The page starts over and says so,
    // and the live channel sends the reader back to it.
    let restarted = page(&warden, resume + 100, json!({})).await.unwrap();
    assert_eq!(restarted["gap"], true);
    assert_eq!(restarted["next"], resume);
    assert_eq!(restarted["messages"][0]["texts"], json!(["first line"]));
    let mut old = warden.events("chat.stream", resume + 100).await.unwrap();
    let error = timeout(WAIT, old.recv()).await.unwrap().unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);

    // Reading chat is audited without the bodies.
    let audit = host
        .owner
        .read::<Value>(
            "audit.query",
            &json!({"limit":50,"operation":"chat.stream"}),
        )
        .await
        .unwrap()
        .output;
    assert!(!audit["items"].as_array().unwrap().is_empty(), "{audit}");
    let text = audit.to_string();
    assert!(!text.contains("first line") && !text.contains("second line"));

    // Revoke in the middle of the stream.
    assignment["remove"] = json!(true);
    host.approved("role.assign", assignment).await;
    let error = timeout(WAIT, stream.recv()).await.unwrap().unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    host.say("after revocation");
    let rest = page(&warden, resume, json!({})).await;
    assert_eq!(rest.unwrap_err().code, ErrorCode::Forbidden);
    let replay = warden.events("chat.stream", saved).await;
    assert_eq!(replay.err().unwrap().code, ErrorCode::Forbidden);
}

fn join(
    auth: &Authenticator,
    network: NetworkId,
    name: &str,
    player: &str,
) -> atoll_auth::players::PlayerSession {
    auth.player_login(
        Subject {
            network,
            player: player.parse().unwrap(),
        },
        Profile {
            name: name.into(),
            skin: None,
        },
        Destination {
            proxy: InstanceId::generate(),
            backend: InstanceId::generate(),
            world: "lobby".into(),
        },
    )
    .unwrap()
}

async fn directory(client: &Client) -> Value {
    client
        .read::<Value>("player.directory", &json!({"limit":50}))
        .await
        .unwrap()
        .output
}

#[tokio::test]
async fn two_roles_follow_join_transfer_and_leave_on_the_live_directory() {
    let host = Host::new().await;
    let (warden, _) = host.staff("warden", "moderator").await;
    let (helper, mut assignment) = host.staff("helper", "supporter").await;
    let mut watching = [
        warden.events("player.directory", 0).await.unwrap(),
        helper.events("player.directory", 0).await.unwrap(),
    ];
    let player = join(
        &host.auth,
        host.network,
        "Skipper",
        "00000000-0000-4000-8000-0000000000e1",
    );
    for stream in &mut watching {
        timeout(WAIT, stream.recv()).await.unwrap().unwrap();
    }
    let full = directory(&warden).await;
    let partial = directory(&helper).await;
    assert_eq!(
        full["players"][0]["session"]["epoch"],
        json!(player.session().epoch)
    );
    assert_eq!(full["players"][0]["actions"].as_array().unwrap().len(), 2);
    assert!(partial["players"][0]["session"].is_null());
    assert_eq!(partial["players"][0]["actions"], json!([]));

    // Another network's changes never reach these subscribers.
    join(
        &host.auth,
        NetworkId::generate(),
        "Elsewhere",
        "00000000-0000-4000-8000-0000000000e2",
    );
    for stream in &mut watching {
        assert!(
            timeout(Duration::from_millis(600), stream.recv())
                .await
                .is_err()
        );
    }

    let mut destination = player.session().destination.clone();
    destination.backend = InstanceId::generate();
    let moved = host
        .auth
        .player_transfer(&player, destination.clone())
        .unwrap();
    for stream in &mut watching {
        timeout(WAIT, stream.recv()).await.unwrap().unwrap();
    }
    assert_eq!(
        directory(&helper).await["players"][0]["server"],
        json!(destination.backend)
    );
    assert_eq!(
        directory(&warden).await["players"][0]["session"]["epoch"],
        json!(moved.session().epoch)
    );
    host.auth
        .player_disconnect(moved.subject(), moved.session().epoch)
        .unwrap();
    for stream in &mut watching {
        timeout(WAIT, stream.recv()).await.unwrap().unwrap();
    }
    assert_eq!(directory(&helper).await["total"], 0);

    // Revoking the supporter ends its directory channel too.
    assignment["remove"] = json!(true);
    host.approved("role.assign", assignment).await;
    let [_, helper_stream] = &mut watching;
    let error = timeout(WAIT, helper_stream.recv())
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
}
