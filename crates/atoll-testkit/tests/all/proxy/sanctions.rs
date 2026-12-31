//! Sanction decisions cross the registry, durable feed, proxy and Java socket.

#[path = "sanctions/appeals.rs"]
mod appeals;
#[path = "sanctions/chat.rs"]
mod chat;
#[path = "sanctions/door.rs"]
mod door;
#[path = "sanctions/relay.rs"]
mod relay;
#[path = "sanctions/support.rs"]
mod support;

use std::{
    collections::BTreeMap,
    net::{Ipv4Addr, SocketAddr},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering::SeqCst},
    },
    time::{Duration, Instant},
};

use atoll_auth::{Authenticator, Scope};
use atoll_moderation::{
    decisions::{NetworkPolicy, RoleLimits, configure},
    edge::Status,
    policy::address_range,
};
use atoll_ops::{Call, Context, Mode, Plan, PrincipalKind, Registry};
use atoll_proxy::{
    Backend, Profile, Proxy, ProxyError, StaticDirectory, SwitchError, SwitchHandle,
    packs::{Change, PackConfig},
    sanctions::{ClusterHandle, EdgeConfig, EdgeStatus, authority, cluster_authority},
};
use atoll_pumpkin::RunningEngine;
use atoll_store::{Storage, Store};
use atoll_testkit::{Bot, BotError, BotEvent, BotOptions};
use atoll_types::{
    CaseId, GroupId, InstanceId, NetworkId, OperationId, Timestamp, TokenId,
    moderation::{Explanation, SanctionId, SanctionKind, SanctionScope},
    players::PlayerRef,
    sanctions::{Details, Issue, Receipt},
};
use atoll_wire::{
    LoginPacket, PROTOCOL_VERSION, decode_login, read_frame, serverbound, write_frame,
};
use axum::{
    body::{Body, to_bytes},
    extract::Request,
    http::StatusCode,
    middleware::{Next, from_fn},
    response::IntoResponse,
};
use serde_json::{Value, json};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::oneshot,
    task::JoinHandle,
    time::{sleep, timeout},
};

use super::{
    Result, Sessions, WAIT, chat_echo, forwarded, forwarded_config, forwarded_engine, offline,
    secret, switched,
};

struct Control {
    store: Store,
    listeners: Vec<InstanceId>,
    cluster: Option<ClusterHandle>,
    partition: Arc<AtomicBool>,
    lost_logins: Arc<AtomicU64>,
    lose_hold: Arc<AtomicBool>,
    lose_receipt: Arc<AtomicBool>,
    rolled_back: Arc<AtomicBool>,
    registry: Registry,
    staff: Context,
    shutdown: oneshot::Sender<()>,
    task: JoinHandle<std::io::Result<()>>,
    first_cursor: Arc<AtomicU64>,
}

impl Control {
    async fn start<const N: usize>(root: &Path) -> Result<(Self, [EdgeConfig; N])> {
        Self::open(root, None).await
    }

    async fn open<const N: usize>(
        root: &Path,
        shared: Option<Arc<dyn atoll_proxy::BackendDirectory>>,
    ) -> Result<(Self, [EdgeConfig; N])> {
        Self::open_with(root, shared, |_, _| {
            atoll_control::admission::Authority::standalone()
        })
        .await
    }

    async fn open_with<const N: usize>(
        root: &Path,
        shared: Option<Arc<dyn atoll_proxy::BackendDirectory>>,
        seats: impl FnOnce(Store, NetworkId) -> atoll_control::admission::Authority,
    ) -> Result<(Self, [EdgeConfig; N])> {
        let network = NetworkId::generate();
        let store = Store::open(root.join("control"))?;
        let auth = Authenticator::new(store.clone());
        let password = OperationId::generate().to_string();
        let owner = auth.bootstrap("owner", "Owner", &password)?;
        let session = auth.login("owner", &password, "fixture")?;
        let admin = auth.context(auth.authenticate(&session.token, PrincipalKind::Staff, None)?);
        let staff = auth.context(auth.authenticate(
            &session.token,
            PrincipalKind::Staff,
            Some(Scope::Network(network)),
        )?);
        let policy = NetworkPolicy {
            staff: [(
                owner,
                RoleLimits {
                    address_ranges: true,
                    ..RoleLimits::network(1, 3600)
                },
            )]
            .into(),
            ..NetworkPolicy::default()
        };
        store.write(|tx| Ok(configure(tx, network, &policy, 0)?))?;
        let kept = store.clone();
        let registry = atoll_auth::registry()?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let addr = listener.local_addr()?;
        let mut address_key = [0; 32];
        getrandom::fill(&mut address_key).map_err(|_| "test key generation failed")?;
        let mut bindings = BTreeMap::new();
        let mut configs = Vec::new();
        let mut listeners = Vec::new();
        for index in 0..N {
            let input = json!({
                "kind": "server", "label": format!("edge-{index}"),
                "scope": Scope::Network(network), "capabilities": ["moderation.read"],
                "expires_at": Timestamp::now().checked_add(Duration::from_secs(3600))
            });
            let (_, result) = confirmed(&registry, &admin, "token.create", input).await?;
            let id: TokenId = serde_json::from_value(result["id"].clone())?;
            let listener = InstanceId::generate();
            bindings.insert(id, listener);
            listeners.push(listener);
            configs.push(EdgeConfig {
                network,
                endpoint: format!("http://{addr}"),
                token: result["token"]
                    .as_str()
                    .ok_or("missing edge credential")?
                    .into(),
                data_dir: root.join(format!("edge-{index}")),
                freshness: Duration::from_secs(10),
                address_key,
                channels: [("trade".into(), "game:trade".into())].into(),
            });
        }
        // Observe the first replay request, independently of what the proxy
        // reports. Rebuilding the entire cache would otherwise pass on restart.
        let first_cursor = Arc::new(AtomicU64::new(u64::MAX));
        let cursor = first_cursor.clone();
        let (router, cluster) = match shared {
            Some(directory) => {
                let seats = seats(store.clone(), network);
                let (router, cluster) =
                    cluster_authority(auth, store, network, bindings, seats, directory)?;
                (router, Some(cluster))
            }
            None => (authority(store, network, bindings), None),
        };
        let partition = Arc::new(AtomicBool::new(false));
        let lost = partition.clone();
        let lost_logins = Arc::new(AtomicU64::new(0));
        let losses = lost_logins.clone();
        let lose_hold = Arc::new(AtomicBool::new(false));
        let hold = lose_hold.clone();
        let lose_receipt = Arc::new(AtomicBool::new(false));
        let receipt = lose_receipt.clone();
        let rolled_back = Arc::new(AtomicBool::new(false));
        let older = rolled_back.clone();
        let router = router.layer(from_fn(move |request: Request, next: Next| {
            let cursor = cursor.clone();
            let losses = losses.clone();
            let hold = hold.clone();
            let receipt = receipt.clone();
            let older = older.load(SeqCst);
            let unavailable = lost.load(SeqCst);
            async move {
                if unavailable {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                if (cursor.load(SeqCst) != u64::MAX
                    && losses.load(SeqCst) == 0
                    && !hold.load(SeqCst)
                    && !receipt.load(SeqCst)
                    && !older)
                    || request.uri().path() != "/sanctions"
                {
                    return next.run(request).await;
                }
                let (parts, body) = request.into_parts();
                let Ok(bytes) = to_bytes(body, 65536).await else {
                    return StatusCode::BAD_REQUEST.into_response();
                };
                let mut login = false;
                let mut reserve = false;
                let mut survey = false;
                if let Ok(input) = serde_json::from_slice::<Value>(&bytes) {
                    if let Some(after) = input["read"]["after"].as_u64() {
                        let _ = cursor.compare_exchange(u64::MAX, after, SeqCst, SeqCst);
                    }
                    login = input["login"].is_object();
                    reserve = input["cluster"]["reserve"].is_object();
                    survey = input["cluster"]["survey"].is_object();
                    if input["cluster"]["accept_queue"].is_object() && receipt.swap(false, SeqCst) {
                        return StatusCode::SERVICE_UNAVAILABLE.into_response();
                    }
                    // The version before receipts cannot read this request.
                    if older && input["cluster"]["abandon_hold"].is_object() {
                        return StatusCode::BAD_REQUEST.into_response();
                    }
                }
                let response = next
                    .run(Request::from_parts(parts, Body::from(bytes)))
                    .await;
                if older && survey && response.status().is_success() {
                    return without_receipts(response).await;
                }
                if reserve && response.status().is_success() && hold.swap(false, SeqCst) {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                if login
                    && response.status().is_success()
                    && losses
                        .try_update(SeqCst, SeqCst, |n| n.checked_sub(1))
                        .is_ok()
                {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                response
            }
        }));
        let (shutdown, stop) = oneshot::channel();
        let task = tokio::spawn(async move {
            axum::serve(listener, router)
                .with_graceful_shutdown(async {
                    let _ = stop.await;
                })
                .await
        });
        Ok((
            Self {
                store: kept,
                listeners,
                cluster,
                partition,
                lost_logins,
                lose_hold,
                lose_receipt,
                rolled_back,
                registry,
                staff,
                shutdown,
                task,
                first_cursor,
            },
            configs.try_into().map_err(|_| "incorrect edge count")?,
        ))
    }

    async fn issue(&self, mut terms: Issue) -> Result<(Instant, Receipt)> {
        // sanction.issue needs a case about the subject in this network.
        let network: NetworkId = self
            .staff
            .principal
            .scope
            .strip_prefix("network:")
            .ok_or("staff outside a network")?
            .parse()?;
        let staff = self.staff.principal.id.parse()?;
        let filed = self.store.write(|tx| {
            Ok(atoll_moderation::cases::open(
                tx,
                network,
                staff,
                terms.subject,
                "Internal case".into(),
                &[],
                Timestamp::now(),
            )?)
        })?;
        terms.case_id = filed.case_id;
        let (start, value) = confirmed(
            &self.registry,
            &self.staff,
            "sanction.issue",
            serde_json::to_value(&terms)?,
        )
        .await?;
        let receipt: Receipt = serde_json::from_value(value)?;
        assert_eq!(receipt.revision, terms.expected_revision + 1);
        Ok((start, receipt))
    }

    async fn decided_at(&self, id: SanctionId) -> Result<Timestamp> {
        let call = Call {
            input: json!({"id": id}),
            ..Call::default()
        };
        let value = self
            .registry
            .dispatch(&self.staff.fresh(), "sanction.explain", call)
            .await?;
        let details: Details = serde_json::from_value(value)?;
        Ok(details.sanction.issuance.decided_at)
    }

    async fn stop(self) -> Result {
        self.shutdown
            .send(())
            .map_err(|_| "authority already stopped")?;
        timeout(WAIT, self.task).await???;
        Ok(())
    }
}

async fn without_receipts(response: axum::response::Response) -> axum::response::Response {
    let (parts, body) = response.into_parts();
    let answer = to_bytes(body, 1 << 20)
        .await
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
    let Some(mut answer) = answer else {
        return StatusCode::BAD_GATEWAY.into_response();
    };
    if let Some(survey) = answer.get_mut("Ok").and_then(Value::as_object_mut) {
        survey.remove("receipts");
    }
    (parts.status, axum::Json(answer)).into_response()
}

async fn confirmed(
    registry: &Registry,
    actor: &Context,
    operation: &str,
    input: Value,
) -> Result<(Instant, Value)> {
    let mut call = Call {
        input,
        mode: Mode::Plan,
        plan_id: None,
    };
    let plan: Plan = serde_json::from_value(
        registry
            .dispatch(&actor.fresh(), operation, call.clone())
            .await?,
    )?;
    let approved = actor.fresh().with_approval(&plan, &actor.principal);
    call.mode = Mode::Apply;
    call.plan_id = Some(plan.plan_id);
    // Include the complete apply transaction in the propagation budget.
    // Starting after the receipt would miss delivery concurrent with its return.
    let start = Instant::now();
    let receipt = registry.dispatch(&approved, operation, call).await?;
    Ok((start, receipt))
}

fn route(name: &str, engine: &RunningEngine) -> Backend {
    Backend {
        group: Some(GroupId::generate()),
        instance: Some(InstanceId::generate()),
        ..Backend::ready(name, 1, engine.local_addr(), 20)
    }
}

struct Gateway {
    chat: Option<atoll_proxy::ChatHandle>,
    seats: atoll_control::admission::Authority,
    addr: SocketAddr,
    progress: EdgeStatus,
    switches: SwitchHandle,
    metrics: Arc<atoll_observe::Registry>,
    task: JoinHandle<std::result::Result<(), ProxyError>>,
}

impl Gateway {
    async fn start(config: EdgeConfig, key: &str, routes: Vec<Backend>) -> Result<Self> {
        Self::start_with_packs(config, key, routes, None).await
    }

    async fn start_with_packs(
        config: EdgeConfig,
        key: &str,
        routes: Vec<Backend>,
        packs: Option<PackConfig>,
    ) -> Result<Self> {
        Self::open(config, key, routes, packs, false).await
    }

    async fn open(
        config: EdgeConfig,
        key: &str,
        routes: Vec<Backend>,
        packs: Option<PackConfig>,
        cluster: bool,
    ) -> Result<Self> {
        Self::build(config, key, routes, packs, cluster, None, None).await
    }

    async fn build(
        config: EdgeConfig,
        key: &str,
        routes: Vec<Backend>,
        packs: Option<PackConfig>,
        cluster: bool,
        online: Option<Arc<dyn atoll_proxy::SessionVerifier>>,
        chat: Option<atoll_types::chat::Configuration>,
    ) -> Result<Self> {
        let network = config.network;
        let mut settings = offline();
        settings.online_mode = online.is_some();
        settings.switch_staff.push(Profile::offline("Visitor").id);
        settings.switch_staff.push(Profile::offline("Staffer").id);
        let listener = TcpListener::bind(settings.listen).await?;
        let addr = listener.local_addr()?;
        let directory = StaticDirectory::new(routes)?;
        let seats = atoll_control::admission::Authority::standalone();
        let proxy = Proxy::new(
            settings,
            key.into(),
            Arc::new(directory),
            online.unwrap_or_else(|| Arc::new(Sessions::default())),
        )
        .await?
        .with_authority(seats.clone())
        .with_sanctions(config)
        .await?;
        let proxy = if cluster {
            proxy.with_cluster().await?
        } else {
            proxy
        };
        let proxy = match packs {
            Some(packs) => proxy.with_packs(packs)?,
            None => proxy,
        };
        let proxy = match chat {
            Some(chat) => proxy.with_chat(network, chat)?,
            None => proxy,
        };
        let progress = proxy.sanctions().ok_or("missing edge status")?;
        let switches = proxy.switches();
        let metrics = proxy.metrics();
        let proxy_chat = proxy.chat();
        let task = tokio::spawn(proxy.serve(listener));
        let edge = Self {
            chat: proxy_chat,
            seats,
            addr,
            progress,
            switches,
            metrics,
            task,
        };
        edge.synced(0).await?;
        Ok(edge)
    }

    async fn synced(&self, through: u64) -> Result {
        timeout(WAIT, async {
            while self.progress.cursor() < through || self.progress.status() != Status::Synchronized
            {
                sleep(Duration::from_millis(1)).await;
            }
        })
        .await?;
        Ok(())
    }

    async fn connect(&self, name: &str) -> std::result::Result<Bot, BotError> {
        Bot::connect(self.addr, BotOptions::named(name)).await
    }

    async fn rejected(&self, name: &str, message: &str) {
        match self.connect(name).await {
            Err(BotError::Disconnected(reason)) => assert_eq!(reason, message, "{name}"),
            other => panic!("{name} was not refused: {:?}", other.map(|_| "connected")),
        }
    }

    async fn transfer_rejected(&self, name: &str, message: &str) -> Result {
        let mut client = TcpStream::connect(self.addr).await?;
        let request =
            serverbound::transfer_handshake("localhost", self.addr.port(), PROTOCOL_VERSION)?;
        write_frame(&mut client, request, None).await?;
        let login = serverbound::login_start(name, uuid::Uuid::nil())?;
        write_frame(&mut client, login, None).await?;
        let response = timeout(WAIT, read_frame(&mut client, None)).await??;
        assert_eq!(
            decode_login(&response)?,
            LoginPacket::Disconnect(message.into())
        );
        Ok(())
    }

    async fn departed(&self, bot: &Bot, engine: &RunningEngine) -> Result {
        timeout(WAIT, async {
            while engine.online_players().iter().any(|p| p.uuid == bot.uuid())
                || self.switches.identity(bot.uuid()).is_some()
            {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        Ok(())
    }

    async fn stop(self) {
        self.task.abort();
        assert!(self.task.await.is_err_and(|e| e.is_cancelled()));
        assert!(timeout(WAIT, self.progress.closed()).await.is_ok());
    }
}

fn decision(
    subject: PlayerRef,
    expected_revision: u64,
    kind: SanctionKind,
    message: &str,
) -> Issue {
    Issue {
        subject,
        expected_revision,
        case_id: CaseId::generate(),
        reason: "Internal case note".into(),
        address: None,
        kind,
        scope: SanctionScope::Network,
        explanation: Explanation::plain(message),
        starts_at: Timestamp::now(),
        expires_at: None,
    }
}

async fn notice(bot: &mut Bot, expected: &str) -> Result {
    bot.wait_for(
        |event| matches!(event, BotEvent::SystemMessage(text) if text == expected),
        WAIT,
    )
    .await?;
    Ok(())
}

async fn disconnected(bot: &mut Bot, expected: &str) -> Result {
    bot.wait_for(
        |event| matches!(event, BotEvent::Disconnect { reason } if reason == expected),
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sanction_admission_precedes_resource_pack_offers() -> Result {
    use atoll_pack::{host::PackHost, offer::Action};

    forwarded(async |server, key| {
        let dir = tempfile::tempdir()?;
        let (control, [config]) = Control::start::<1>(dir.path()).await?;
        let store = Store::open(dir.path().join("packs"))?;
        let mut lobby = route("lobby", server);
        lobby.release = Some(super::packs::publish_base(&store, true)?.to_string());
        let mut packs = PackConfig::new(PackHost::new(store), "test", Default::default());
        let offers = Arc::new(AtomicU64::new(0));
        let observed = offers.clone();
        packs.observe = Some(Arc::new(move |event| {
            if matches!(event.change, Change::Action(Action::Push(_))) {
                observed.fetch_add(1, SeqCst);
            }
        }));
        let edge = Gateway::start_with_packs(config, &key, vec![lobby], Some(packs)).await?;
        let mut options = BotOptions::named("Visitor");
        options.pack_responses = vec![vec![atoll_wire::packs::Status::Loaded]];
        let mut bot = Bot::connect(edge.addr, options).await?;
        bot.wait_for(
            |e| matches!(e, BotEvent::PackPush { in_play: false, pack } if pack.required),
            WAIT,
        )
        .await?;
        assert_eq!(offers.load(SeqCst), 1);
        let (player, _) = edge.switches.identity(bot.uuid()).ok_or("missing player")?;
        control
            .issue(decision(player, 0, SanctionKind::Ban, "Access suspended"))
            .await?;
        disconnected(&mut bot, "Access suspended").await?;
        edge.departed(&bot, server).await?;
        edge.rejected("Visitor", "Access suspended").await;
        edge.transfer_rejected("Visitor", "Access suspended")
            .await?;
        assert_eq!(offers.load(SeqCst), 1);
        assert!(server.online_players().is_empty());
        edge.stop().await;
        control.stop().await
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn warnings_and_kicks_follow_the_session_epoch() -> Result {
    forwarded(async |server, key| {
        let dir = tempfile::tempdir()?;
        let (control, [config]) = Control::start::<1>(dir.path()).await?;
        let edge = Gateway::start(config, &key, vec![route("lobby", server)]).await?;
        let mut bot = edge.connect("Visitor").await?;
        let (player, epoch) = edge
            .switches
            .identity(bot.uuid())
            .ok_or("missing session")?;

        let mut warning = decision(player, 0, SanctionKind::Warn, "Default warning");
        warning
            .explanation
            .translations
            .insert("en-US".into(), "Review the rules".into());
        control.issue(warning).await?;
        notice(&mut bot, "Review the rules").await?;
        control
            .issue(decision(
                player,
                1,
                SanctionKind::Kick { epoch },
                "Session ended",
            ))
            .await?;
        disconnected(&mut bot, "Session ended").await?;
        edge.departed(&bot, server).await?;

        let mut next = edge.connect("Visitor").await?;
        let (same, current) = edge
            .switches
            .identity(next.uuid())
            .ok_or("missing reconnect")?;
        assert_eq!(same, player);
        assert_ne!(current, epoch);
        // A kick for the old session is refused and changes nothing.
        let old = decision(player, 2, SanctionKind::Kick { epoch }, "Old session");
        let error = control
            .issue(old)
            .await
            .err()
            .ok_or("a kick for an old session was accepted")?;
        assert!(
            error.to_string().contains("has a new connection"),
            "{error}"
        );
        control
            .issue(decision(player, 2, SanctionKind::Warn, "Current session"))
            .await?;
        next.wait_for(
            |event| {
                assert!(
                    !matches!(event, BotEvent::SystemMessage(text) if text == "Review the rules")
                );
                matches!(event, BotEvent::SystemMessage(text) if text == "Current session")
            },
            WAIT,
        )
        .await?;
        chat_echo(&mut next, "still connected").await?;
        next.disconnect().await?;
        edge.stop().await;
        control.stop().await
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn muted_routes_cannot_dispatch_and_expire_locally_during_an_outage() -> Result {
    forwarded(async |server, key| {
        let dir = tempfile::tempdir()?;
        let (control, [mut config]) = Control::start::<1>(dir.path()).await?;
        config.freshness = Duration::from_secs(1);
        let edge = Gateway::start(config, &key, vec![route("lobby", server)]).await?;
        let mut bot = edge.connect("Speaker").await?;
        let mut listener = edge.connect("Listener").await?;
        let (speaker, _) = edge
            .switches
            .identity(bot.uuid())
            .ok_or("missing speaker")?;
        let direct = SanctionKind::Mute {
            channels: ["direct".into()].into(),
        };
        control
            .issue(decision(speaker, 0, direct, "Private chat muted"))
            .await?;
        edge.synced(1).await?;
        let private = "You can’t write in private chat: Private chat muted";
        // Once by itself, then for every attempt.
        notice(&mut bot, private).await?;
        for alias in ["msg", "tell", "w", "minecraft:tell", "reply", "r"] {
            bot.command(&format!("/{alias} Listener forbidden")).await?;
            notice(&mut bot, private).await?;
        }
        bot.chat("/w Listener forbidden").await?;
        notice(&mut bot, private).await?;
        chat_echo(&mut bot, "public still works").await?;

        // Keep a known banned profile in the cache while the authority is down.
        let mut banned = edge.connect("Excluded").await?;
        let (subject, _) = edge
            .switches
            .identity(banned.uuid())
            .ok_or("missing player")?;
        control
            .issue(decision(subject, 0, SanctionKind::Ban, "Access suspended"))
            .await?;
        disconnected(&mut banned, "Access suspended").await?;
        edge.departed(&banned, server).await?;
        edge.rejected("Excluded", "Access suspended").await;
        let channels = ["public", "game:trade", "party", "clan"]
            .map(String::from)
            .into();
        let mut mute = decision(
            speaker,
            1,
            SanctionKind::Mute { channels },
            "Chat suspended",
        );
        let expiry = mute
            .starts_at
            .checked_add(Duration::from_secs(3))
            .ok_or("invalid expiry")?;
        mute.expires_at = Some(expiry);
        control.issue(mute).await?;
        edge.synced(3).await?;
        control.stop().await?;
        edge.rejected("Excluded", "Access suspended").await;
        assert_eq!(
            edge.switches.switch(bot.uuid(), "another").await,
            Err(SwitchError::Denied)
        );
        notice(&mut bot, "Unable to verify access").await?;
        for alias in ["trade", "pc", "clan chat"] {
            bot.command(&format!("/{alias} forbidden")).await?;
            let place = if alias == "trade" {
                "the channel “game:trade”"
            } else if alias == "pc" {
                "party chat"
            } else {
                "clan chat"
            };
            let line = format!("You can’t write in {place} for 1 minute: Chat suspended");
            notice(&mut bot, &line).await?;
        }
        timeout(WAIT, async {
            while edge.progress.status() != Status::Stale {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        edge.rejected("Newcomer", "Unable to verify access").await;
        bot.chat("forbidden").await?;
        notice(
            &mut bot,
            "You can’t write in public chat for 1 minute: Chat suspended",
        )
        .await?;
        sleep(expiry.duration_since(Timestamp::now()).unwrap_or_default()).await;
        bot.chat("delivery restored").await?;
        // Inspect every message until the successful delivery, including
        // private command responses. A denial notice alone is insufficient.
        listener
            .wait_for(
                |event| {
                    if let BotEvent::Chat { text, .. } | BotEvent::SystemMessage(text) = event {
                        assert!(!text.contains("forbidden"));
                        return text.contains("delivery restored");
                    }
                    false
                },
                WAIT,
            )
            .await?;
        bot.disconnect().await?;
        listener.disconnect().await?;
        edge.stop().await;
        Ok(())
    })
    .await
}

/// The player gets the first world only after the resource pack. The ban does
/// not wait for that, and a ban for another group changes nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_ban_ends_a_player_who_is_still_loading() -> Result {
    use atoll_pack::{host::PackHost, offer::Action};
    use atoll_wire::packs::Status as Reply;

    forwarded(async |server, key| {
        let dir = tempfile::tempdir()?;
        let (control, [config]) = Control::start::<1>(dir.path()).await?;
        let store = Store::open(dir.path().join("packs"))?;
        let mut lobby = route("lobby", server);
        lobby.release = Some(super::packs::publish_base(&store, true)?.to_string());
        let mut packs = PackConfig::new(PackHost::new(store), "test", Default::default());
        let offers = Arc::new(AtomicU64::new(0));
        let observed = offers.clone();
        packs.observe = Some(Arc::new(move |event| {
            if matches!(event.change, Change::Action(Action::Push(_))) {
                observed.fetch_add(1, SeqCst);
            }
        }));
        let edge = Gateway::start_with_packs(config, &key, vec![lobby], Some(packs)).await?;
        let options = |delay| BotOptions {
            pack_responses: vec![vec![Reply::Accepted, Reply::Loaded]],
            pack_delay: delay,
            ..BotOptions::named("Loading")
        };
        let bot = Bot::connect(edge.addr, options(Duration::ZERO)).await?;
        let (player, _) = edge.switches.identity(bot.uuid()).ok_or("missing player")?;
        let id = bot.uuid();
        bot.disconnect().await?;
        timeout(WAIT, async {
            while edge.switches.identity(id).is_some() {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        let mut elsewhere = decision(player, 0, SanctionKind::Ban, "Group unavailable");
        elsewhere.scope = SanctionScope::Group(GroupId::generate());
        control.issue(elsewhere).await?;
        edge.synced(1).await?;
        let mut login = tokio::spawn(Bot::connect(edge.addr, options(Duration::from_secs(60))));
        timeout(WAIT, async {
            while offers.load(SeqCst) < 2 {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        let early = timeout(Duration::from_millis(500), &mut login).await;
        assert!(early.is_err(), "the other group's ban ended the login");
        control
            .issue(decision(player, 1, SanctionKind::Ban, "Access suspended"))
            .await?;
        match timeout(WAIT, login).await?? {
            Err(BotError::Disconnected(reason)) => assert_eq!(reason, "Access suspended"),
            Err(error) => return Err(error.into()),
            Ok(_) => return Err("the banned player joined".into()),
        }
        edge.stop().await;
        control.stop().await
    })
    .await
}

/// The player has lost the server and waits for a control plane that does not
/// answer. A ban from that time ends them with its own text once it does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_ban_from_the_silence_reaches_a_player_without_a_server() -> Result {
    let dir = tempfile::tempdir()?;
    let world = tempfile::tempdir()?;
    let key = secret()?;
    let server = forwarded_engine(world.path(), &key, Ipv4Addr::LOCALHOST.into()).await?;
    let (control, [config]) = Control::start::<1>(dir.path()).await?;
    let edge = Gateway::start(config, &key, vec![route("lobby", &server)]).await?;
    let mut bot = edge.connect("Unanswered").await?;
    let (player, _) = edge.switches.identity(bot.uuid()).ok_or("missing player")?;
    control.partition.store(true, SeqCst);
    timeout(Duration::from_secs(10), server.shutdown()).await??;
    let ended = |event: &BotEvent| matches!(event, BotEvent::Disconnect { .. });
    let early = bot.wait_for(ended, Duration::from_secs(2)).await;
    assert!(matches!(early, Err(BotError::Timeout(_))), "{early:?}");
    control
        .issue(decision(player, 0, SanctionKind::Ban, "Access suspended"))
        .await?;
    let early = bot.wait_for(ended, Duration::from_secs(1)).await;
    assert!(matches!(early, Err(BotError::Timeout(_))), "{early:?}");
    control.partition.store(false, SeqCst);
    match bot.wait_for(ended, Duration::from_secs(15)).await? {
        BotEvent::Disconnect { reason } => assert_eq!(reason, "Access suspended"),
        event => return Err(format!("unexpected {event:?}").into()),
    }
    edge.stop().await;
    control.stop().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_banned_player_who_stalled_never_reads_a_general_reason() -> Result {
    use tokio::{io::copy_bidirectional, net::TcpSocket};

    forwarded(async |server, key| {
        let dir = tempfile::tempdir()?;
        let (control, [config]) = Control::start::<1>(dir.path()).await?;
        let edge = Gateway::start(config, &key, vec![route("lobby", server)]).await?;
        // The player connects through a relay that can stop reading.
        let relay = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let login = tokio::spawn(Bot::connect(
            relay.local_addr()?,
            BotOptions::named("Stalled"),
        ));
        let (mut client, _) = relay.accept().await?;
        let socket = TcpSocket::new_v4()?;
        socket.set_recv_buffer_size(16 * 1024)?;
        let mut proxy = socket.connect(edge.addr).await?;
        let mut bot = tokio::select! {
            result = login => result??,
            result = copy_bidirectional(&mut client, &mut proxy) => {
                result?;
                return Err("relay closed before play".into());
            }
        };
        let (player, _) = edge.switches.identity(bot.uuid()).ok_or("missing player")?;

        // A backlog at the server shows that the proxy waits for its client.
        let mut bytes = [0; 8192];
        getrandom::fill(&mut bytes).map_err(|_| "random bytes")?;
        let text: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        let commands = server.commands();
        let mut stalled = false;
        // Linux can buffer more than sixteen rounds before applying
        // backpressure. Stop as soon as the server queue grows.
        for _ in 0..128 {
            let message = text.clone();
            commands
                .try_enqueue(move |ctx| {
                    for _ in 0..64 {
                        ctx.broadcast(message.clone());
                    }
                })?
                .wait()
                .await?;
            commands.try_enqueue(|_| ())?.wait().await?;
            if server.sample_runtime_metrics().await?.outbound_queue_bytes >= 64 * 1024 {
                stalled = true;
                break;
            }
        }
        assert!(stalled, "the proxy never waited for its client");

        control
            .issue(decision(player, 0, SanctionKind::Ban, "Access suspended"))
            .await?;
        edge.synced(1).await?;
        // The first attempt to give the reason ends after 250 ms, the second
        // one 250 ms later. Read on in between.
        sleep(Duration::from_millis(300)).await;
        let resumed = tokio::spawn(async move {
            let _ = copy_bidirectional(&mut client, &mut proxy).await;
        });
        let event = bot
            .wait_for(|event| matches!(event, BotEvent::Disconnect { .. }), WAIT)
            .await?;
        // On a slow machine the connection may close without any reason.
        if let BotEvent::Disconnect { reason } = event {
            assert!(!reason.contains("was interrupted"), "{reason}");
            println!("read: {reason}");
        }
        resumed.abort();
        edge.stop().await;
        control.stop().await
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scoped_ban_skips_the_first_lobby_on_reconnect_switch_and_fallback() -> Result {
    let dir = tempfile::tempdir()?;
    let key = secret()?;
    let trusted = Ipv4Addr::LOCALHOST.into();
    let first = forwarded_engine(&dir.path().join("first"), &key, trusted).await?;
    let second = forwarded_engine(&dir.path().join("second"), &key, trusted).await?;
    let third = forwarded_engine(&dir.path().join("third"), &key, trusted).await?;
    let (control, [config]) = Control::start::<1>(dir.path()).await?;
    let blocked = route("first", &first);
    let group = blocked.group.ok_or("missing group")?;
    let allowed = route("second", &second);
    let destination = allowed.instance.ok_or("missing destination")?;
    let routes = vec![blocked, allowed, route("third", &third)];
    let edge = Gateway::start(config, &key, routes).await?;
    let mut bot = edge.connect("Visitor").await?;
    let (player, _) = edge.switches.identity(bot.uuid()).ok_or("missing player")?;
    assert!(matches!(&*first.online_players(), [p] if p.uuid == bot.uuid()));
    let mut ban = decision(player, 0, SanctionKind::Ban, "Group unavailable");
    ban.scope = SanctionScope::Group(group);
    control.issue(ban).await?;
    disconnected(&mut bot, "Group unavailable").await?;
    edge.departed(&bot, &first).await?;
    let mut bot = edge.connect("Visitor").await?;
    assert!(matches!(&*second.online_players(), [p] if p.uuid == bot.uuid()));
    let (_, second_epoch) = edge
        .switches
        .identity(bot.uuid())
        .ok_or("missing lobby epoch")?;
    assert_eq!(
        timeout(WAIT, edge.switches.switch(bot.uuid(), "first")).await?,
        Err(SwitchError::Denied)
    );
    assert_eq!(
        timeout(WAIT, edge.switches.quick_join(bot.uuid(), "first")).await?,
        Err(SwitchError::Denied)
    );
    assert_eq!(
        timeout(WAIT, edge.switches.party_move(bot.uuid(), "first")).await?,
        Err(SwitchError::Denied)
    );
    assert_eq!(
        timeout(WAIT, edge.switches.follow(bot.uuid(), "first")).await?,
        Err(SwitchError::Denied)
    );
    chat_echo(&mut bot, "allowed lobby").await?;

    // The third lobby is available, but a temporary confinement holds the
    // player on the second. Help remains usable through the same command path.
    let mut confine = decision(
        player,
        1,
        SanctionKind::Confine { destination },
        "Stay here",
    );
    let expiry = confine
        .starts_at
        .checked_add(Duration::from_secs(2))
        .ok_or("invalid expiry")?;
    confine.expires_at = Some(expiry);
    control.issue(confine).await?;
    edge.synced(2).await?;
    assert_eq!(
        timeout(WAIT, edge.switches.switch(bot.uuid(), "third")).await?,
        Err(SwitchError::Denied)
    );
    bot.command("/server third").await?;
    notice(&mut bot, "Stay here").await?;
    bot.command("/help").await?;
    bot.wait_for(
        |event| matches!(event, BotEvent::SystemMessage(text) if text.contains("Help - Page")),
        WAIT,
    )
    .await?;
    sleep(expiry.duration_since(Timestamp::now()).unwrap_or_default()).await;
    timeout(Duration::from_secs(10), second.shutdown()).await??;
    switched(&mut bot, &third).await?;
    let (same, fallback_epoch) = edge
        .switches
        .identity(bot.uuid())
        .ok_or("missing fallback epoch")?;
    assert_eq!(same, player);
    assert_ne!(second_epoch, fallback_epoch);
    assert!(first.online_players().is_empty());
    chat_echo(&mut bot, "fallback lobby").await?;
    bot.disconnect().await?;
    edge.stop().await;
    control.stop().await?;
    tokio::try_join!(first.shutdown(), third.shutdown())?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn server_ban_keeps_direct_and_staff_moves_in_limbo_until_expiry() -> Result {
    forwarded(async |server, key| {
        let dir = tempfile::tempdir()?;
        let (control, [config]) = Control::start::<1>(dir.path()).await?;
        let lobby = route("lobby", server);
        let instance = lobby.instance.ok_or("missing lobby")?;
        let edge = Gateway::start(config, &key, vec![lobby]).await?;
        let mut bot = edge.connect("Visitor").await?;
        let (player, _) = edge.switches.identity(bot.uuid()).ok_or("missing player")?;
        let mut ban = decision(player, 0, SanctionKind::Ban, "Lobby suspended");
        ban.scope = SanctionScope::Server(instance);
        ban.expires_at = ban.starts_at.checked_add(Duration::from_secs(2));
        control.issue(ban).await?;
        disconnected(&mut bot, "Lobby suspended").await?;
        edge.departed(&bot, server).await?;
        let mut waiting = edge.connect("Visitor").await?;
        waiting.wait_for(|event| matches!(event, BotEvent::SystemMessage(text) if text.contains("Waiting for a lobby")), WAIT).await?;
        assert_eq!(edge.switches.quick_join(waiting.uuid(), "lobby").await, Err(SwitchError::Denied));
        notice(&mut waiting, "Lobby suspended").await?;
        waiting.command("/server lobby").await?;
        notice(&mut waiting, "Lobby suspended").await?;
        assert!(server.online_players().is_empty());
        switched(&mut waiting, server).await?;
        chat_echo(&mut waiting, "released").await?;
        waiting.disconnect().await?;
        edge.stop().await;
        control.stop().await
    }).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn proxy_restarts_at_its_disk_cursor_and_replays_a_ban_before_login() -> Result {
    forwarded(async |server, key| {
        let dir = tempfile::tempdir()?;
        let (control, [config]) = Control::start::<1>(dir.path()).await?;
        let lobby = route("lobby", server);
        let edge = Gateway::start(config.clone(), &key, vec![lobby.clone()]).await?;
        let mut bot = edge.connect("Traveler").await?;
        let (player, _) = edge.switches.identity(bot.uuid()).ok_or("missing player")?;
        control
            .issue(decision(player, 0, SanctionKind::Warn, "Before restart"))
            .await?;
        notice(&mut bot, "Before restart").await?;
        edge.synced(1).await?;
        bot.disconnect().await?;
        edge.stop().await;
        control.first_cursor.store(u64::MAX, SeqCst);
        let mut ban = decision(player, 1, SanctionKind::Ban, "Packaged fallback");
        ban.explanation
            .translations
            .insert("en".into(), "Review your case".into());
        let expiry = ban
            .starts_at
            .checked_add(Duration::from_secs(3))
            .ok_or("invalid expiry")?;
        ban.expires_at = Some(expiry);
        control.issue(ban).await?;
        let restarted = Gateway::start(config, &key, vec![lobby]).await?;
        assert_eq!(control.first_cursor.load(SeqCst), 1);
        assert_eq!(restarted.progress.cursor(), 2);
        restarted.rejected("Traveler", "Review your case").await;
        restarted
            .transfer_rejected("Traveler", "Review your case")
            .await?;
        assert!(server.online_players().is_empty());
        assert!(restarted.seats.inspect_queues()?.tickets.is_empty());
        let metrics = restarted.metrics.render_prometheus();
        assert!(metrics.contains("atoll_routing_decisions_total 0\n"));
        sleep(expiry.duration_since(Timestamp::now()).unwrap_or_default()).await;
        let mut released = restarted.connect("Traveler").await?;
        chat_echo(&mut released, "ban expired").await?;
        let metrics = restarted.metrics.render_prometheus();
        assert!(metrics.contains("atoll_routing_decisions_total 1\n"));
        released.disconnect().await?;
        restarted.stop().await;
        control.stop().await
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_scheduled_ban_reaches_direct_and_indirect_matches_on_different_proxies() -> Result {
    forwarded(async |server, key| {
        let dir = tempfile::tempdir()?;
        let (control, [a, b]) = Control::start::<2>(dir.path()).await?;
        let selector = address_range(&a.address_key, a.network, Ipv4Addr::LOCALHOST.into(), 32)?;
        let lobby = route("lobby", server);
        let first = Gateway::start(a, &key, vec![lobby.clone()]).await?;
        let second = Gateway::start(b, &key, vec![lobby]).await?;
        let mut direct = first.connect("FirstBot").await?;
        let mut indirect = second.connect("SecondBot").await?;
        let (player, _) = first
            .switches
            .identity(direct.uuid())
            .ok_or("missing player")?;
        let mut ban = decision(player, 0, SanctionKind::Ban, "Scheduled suspension");
        ban.address = Some(selector);
        let start = ban
            .starts_at
            .checked_add(Duration::from_secs(1))
            .ok_or("invalid start")?;
        ban.starts_at = start;
        control.issue(ban).await?;
        tokio::try_join!(first.synced(1), second.synced(1))?;
        // No further feed changes or client packets are needed at activation.
        tokio::try_join!(
            disconnected(&mut direct, "Scheduled suspension"),
            disconnected(&mut indirect, "Scheduled suspension"),
        )?;
        assert!(Timestamp::now() >= start);
        tokio::try_join!(
            first.departed(&direct, server),
            second.departed(&indirect, server)
        )?;
        for gateway in [&first, &second] {
            let metrics = gateway.metrics.render_prometheus();
            assert!(metrics.contains("atoll_proxy_sanction_feed_lag 0\n"));
            assert!(metrics.contains("atoll_proxy_sanction_cache_age_seconds "));
            assert!(metrics.contains("atoll_proxy_sanction_synchronized 1\n"));
            assert!(metrics.contains("atoll_proxy_sanction_disconnect_seconds_count 1\n"));
        }
        first.stop().await;
        second.stop().await;
        control.stop().await
    })
    .await
}

/// Run alone to keep unrelated engine scenarios out of the latency sample.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "100 loopback logins, decisions, disconnects and two durable acknowledgements per decision"]
async fn live_ban_p99_across_two_proxies() -> Result {
    let dir = tempfile::tempdir()?;
    let key = secret()?;
    let trusted = Ipv4Addr::LOCALHOST.into();
    let lobby = forwarded_engine(&dir.path().join("lobby"), &key, trusted).await?;
    let (control, [a, b]) = Control::start::<2>(dir.path()).await?;
    let route = route("lobby", &lobby);
    let first = Gateway::start(a, &key, vec![route.clone()]).await?;
    let second = Gateway::start(b, &key, vec![route]).await?;
    let mut through_last_ack = Vec::new();
    let mut to_disconnect = Vec::new();
    for cursor in 1..=100 {
        let edge = if cursor % 2 == 0 { &first } else { &second };
        let mut bot = edge.connect(&format!("Trial{cursor}")).await?;
        let (player, _) = edge
            .switches
            .identity(bot.uuid())
            .ok_or("missing live subject")?;
        let action = decision(player, 0, SanctionKind::Ban, "Access suspended");
        let (start, receipt) = control.issue(action).await?;
        let (closed_at, (), ()) = tokio::try_join!(
            async {
                disconnected(&mut bot, "Access suspended").await?;
                Result::<_>::Ok(Timestamp::now())
            },
            first.synced(cursor),
            second.synced(cursor),
        )?;
        through_last_ack.push(start.elapsed());
        // Read the immutable decision timestamp after both timers stop.
        // All processes in this loopback test share the same wall clock.
        let decided_at = control.decided_at(receipt.id).await?;
        to_disconnect.push(
            closed_at
                .duration_since(decided_at)
                .ok_or("clock moved backwards")?,
        );
    }
    println!("100 live bans, 2 proxies, 200 durable acknowledgements, 100 socket disconnects");
    for (name, mut samples) in [
        ("Decision to Java disconnect", to_disconnect),
        ("Apply through last response", through_last_ack),
    ] {
        samples.sort_unstable();
        println!(
            "{name} p50 {:?}, p99 {:?}, max {:?}",
            samples[49], samples[98], samples[99]
        );
        assert!(samples[98] < Duration::from_secs(1));
    }
    first.stop().await;
    second.stop().await;
    control.stop().await?;
    lobby.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cross_proxy_commands_deliver_an_exact_offer_and_follow_a_confirmed_move() -> Result {
    async fn apply(bot: &mut Bot, command: &str) -> Result {
        bot.command(command).await?;
        notice(bot, "Social request completed.").await
    }
    async fn offer(bot: &mut Bot) -> Result<String> {
        let event=bot.wait_for(
            |event| matches!(event,BotEvent::SystemMessage(text) if text.starts_with("Visitor invited you to a party.")), WAIT,
        ).await?;
        let BotEvent::SystemMessage(text) = event else {
            return Err("no party offer".into());
        };
        Ok(text
            .split("/party accept ")
            .nth(1)
            .and_then(|s| s.split_ascii_whitespace().next())
            .ok_or("missing offer")?
            .to_owned())
    }
    let dir = tempfile::tempdir()?;
    let key = secret()?;
    let trusted = Ipv4Addr::LOCALHOST.into();
    let first = forwarded_engine(&dir.path().join("first"), &key, trusted).await?;
    let second = forwarded_engine(&dir.path().join("second"), &key, trusted).await?;
    let (control, [a, b]) = Control::start::<2>(dir.path()).await?;
    let routes = vec![route("first", &first), route("second", &second)];
    let edge_a = Gateway::start(a, &key, routes.clone()).await?;
    let edge_b = Gateway::start(b, &key, routes).await?;
    let mut leader = edge_a.connect("Visitor").await?;
    let mut member = edge_b.connect("Member").await?;
    assert_eq!(first.online_players().len(), 2);
    apply(&mut leader, "/friend request Member").await?;
    notice(
        &mut member,
        "Visitor sent a friend request. Use /friend accept Visitor or /friend refuse Visitor",
    )
    .await?;
    apply(&mut member, "/friend accept Visitor").await?;
    apply(&mut leader, "/party create").await?;
    apply(&mut leader, "/party invite Member").await?;
    let expired = offer(&mut member).await?;
    apply(&mut member, "/friend block Visitor").await?;
    member.command(&format!("/party accept {expired}")).await?;
    notice(&mut member, "Social action unavailable").await?;
    leader.command("/friend lookup Member").await?;
    notice(&mut leader, "Social action unavailable").await?;
    apply(&mut member, "/friend unblock Visitor").await?;
    apply(&mut member, "/friend request Visitor").await?;
    apply(&mut leader, "/friend accept Member").await?;
    apply(&mut leader, "/party invite Member").await?;
    let current = offer(&mut member).await?;
    assert_ne!(expired, current);
    apply(&mut member, &format!("/party accept {current}")).await?;
    member.command("/party list").await?;
    notice(
        &mut member,
        "Party leader: Visitor. Members: Visitor, Member. Muted: none.",
    )
    .await?;

    let old = edge_b
        .switches
        .identity(member.uuid())
        .ok_or("missing member")?;
    leader.command("/server second").await?;
    for bot in [&mut leader, &mut member] {
        bot.wait_for(|event| matches!(event, BotEvent::Reconfigured { .. }), WAIT)
            .await?;
    }
    let new = edge_b
        .switches
        .identity(member.uuid())
        .ok_or("missing moved member")?;
    assert_eq!(old.0, new.0);
    assert_ne!(old.1, new.1);
    assert_eq!(second.online_players().len(), 2);
    apply(&mut member, "/party leave").await?;
    drop((leader, member));
    edge_a.stop().await;
    edge_b.stop().await;
    control.stop().await?;
    first.shutdown().await?;
    second.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn two_idle_proxies_reconcile_after_a_store_failure_without_a_first_login() -> Result {
    use atoll_control::admission::Authority;
    use atoll_store::{Table, WriteTransaction};

    const ROW: Table<NetworkId, Value> = Table::new("control.seats", 1);
    let dir = tempfile::tempdir()?;
    let key = secret()?;
    let routes = StaticDirectory::new(Vec::new())?;
    let mut ledger = None;
    let (control, [a, b]) =
        Control::open_with::<2>(dir.path(), Some(Arc::new(routes)), |store, network| {
            let seats = Authority::managed(store, network);
            ledger = Some(seats.clone());
            seats
        })
        .await?;
    let network = a.network;
    let ledger = ledger.ok_or("missing managed ledger")?;
    let a = Gateway::open(a, &key, vec![], None, true).await?;
    let b = Gateway::open(b, &key, vec![], None, true).await?;
    let cluster = control.cluster.as_ref().ok_or("missing cluster")?;
    assert_eq!(cluster.counts()?.total(), 0);

    // Let an ordinary idle survey encounter an unreadable ledger row.
    // No listener has an occupant who could trigger a nonempty renewal.
    control.store.write(|tx| {
        tx.put(ROW, &network, &Value::Null, None)?;
        Ok(())
    })?;
    let wait = async |failed| {
        timeout(Duration::from_secs(30), async {
            while ledger.needs_reconciliation() != failed {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
    };
    wait(true).await?;
    assert!(ledger.available().is_err());
    control.store.write(|tx| {
        tx.delete(ROW, &network, None)?;
        Ok(())
    })?;
    wait(false).await?;
    ledger.available()?;
    assert_eq!(cluster.counts()?.total(), 0);
    a.stop().await;
    b.stop().await;
    control.stop().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn two_proxies_recover_and_cancel_lost_login_answers() -> Result {
    let dir = tempfile::tempdir()?;
    let key = secret()?;
    let lobby =
        forwarded_engine(&dir.path().join("lobby"), &key, Ipv4Addr::LOCALHOST.into()).await?;
    let routes = StaticDirectory::new(vec![route("first", &lobby)])?;
    let (control, [a, b]) = Control::open::<2>(dir.path(), Some(Arc::new(routes))).await?;
    let cluster = control.cluster.as_ref().ok_or("missing cluster")?;
    let a = Gateway::open(a, &key, vec![], None, true).await?;
    let b = Gateway::open(b, &key, vec![], None, true).await?;

    // Only the HTTP answer disappears. Registration has already committed.
    control.lost_logins.store(1, SeqCst);
    let visitor = a.connect("Visitor").await?;
    assert_eq!(control.lost_logins.load(SeqCst), 0);
    wait_for_players(cluster, 1).await?;
    control.lost_logins.store(2, SeqCst);
    assert!(b.connect("Guest").await.is_err());
    assert_eq!(control.lost_logins.load(SeqCst), 0);
    wait_for_players(cluster, 1).await?;
    let guest = a.connect("Guest").await?;
    let friend = b.connect("Friend").await?;
    wait_for_players(cluster, 3).await?;
    drop((visitor, guest, friend));
    wait_for_players(cluster, 0).await?;
    a.stop().await;
    b.stop().await;
    control.stop().await?;
    lobby.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_lost_remote_seat_reply_keeps_the_source_and_releases_the_destination() -> Result {
    let dir = tempfile::tempdir()?;
    let key = secret()?;
    let trusted = Ipv4Addr::LOCALHOST.into();
    let first = forwarded_engine(&dir.path().join("first"), &key, trusted).await?;
    let second = forwarded_engine(&dir.path().join("second"), &key, trusted).await?;
    let routes = StaticDirectory::new(vec![route("first", &first), route("second", &second)])?;
    let ledger = atoll_control::admission::Authority::standalone();
    let (control, [config]) =
        Control::open_with::<1>(dir.path(), Some(Arc::new(routes)), |_, _| ledger.clone()).await?;
    let cluster = control.cluster.as_ref().ok_or("missing cluster")?;
    let edge = Gateway::open(config, &key, vec![], None, true).await?;
    let mut bot = edge.connect("Visitor").await?;
    wait_for_players(cluster, 1).await?;
    let id = bot.uuid();
    assert!(matches!(&*first.online_players(), [p] if p.uuid == id));
    control.lose_hold.store(true, SeqCst);
    assert_eq!(
        timeout(WAIT, edge.switches.quick_join(id, "second")).await?,
        Err(SwitchError::Unavailable)
    );
    assert!(!control.lose_hold.load(SeqCst));
    let seats = ledger.inspect()?;
    assert_eq!((seats.held, seats.occupied), (0, 1));
    assert_eq!(cluster.counts()?.playing, 1);
    assert!(second.online_players().is_empty());
    chat_echo(&mut bot, "still in the first lobby").await?;
    drop(bot);
    wait_for_players(cluster, 0).await?;
    edge.stop().await;
    control.stop().await?;
    first.shutdown().await?;
    second.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_lost_queue_receipt_keeps_the_place_in_line() -> Result {
    let waits = |event: &BotEvent| matches!(event, BotEvent::SystemMessage(text) if text.contains("Waiting for a lobby"));
    let dir = tempfile::tempdir()?;
    let nothing_open = Arc::new(StaticDirectory::new(Vec::new())?);
    let ledger = atoll_control::admission::Authority::standalone();
    let (control, [config]) =
        Control::open_with::<1>(dir.path(), Some(nothing_open), |_, _| ledger.clone()).await?;
    let edge = Gateway::open(config, &secret()?, vec![], None, true).await?;
    let mut first = edge.connect("Visitor").await?;
    first.wait_for(waits, WAIT).await?;
    control.lose_receipt.store(true, SeqCst);
    let mut second = edge.connect("Guest").await?;
    second.wait_for(waits, WAIT).await?;
    assert!(!control.lose_receipt.load(SeqCst));
    // A second ticket for the same player would have a later arrival number.
    let tickets = ledger.inspect_queues()?.tickets;
    assert!(
        matches!(&tickets[..], [a, b] if b.sequence == a.sequence + 1),
        "{tickets:?}"
    );
    drop((first, second));
    edge.stop().await;
    control.stop().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_lost_hold_does_not_close_the_listener_after_a_rollback() -> Result {
    let dir = tempfile::tempdir()?;
    let key = secret()?;
    let trusted = Ipv4Addr::LOCALHOST.into();
    let first = forwarded_engine(&dir.path().join("first"), &key, trusted).await?;
    let second = forwarded_engine(&dir.path().join("second"), &key, trusted).await?;
    let routes = StaticDirectory::new(vec![route("first", &first), route("second", &second)])?;
    let (control, [config]) = Control::open::<1>(dir.path(), Some(Arc::new(routes))).await?;
    let cluster = control.cluster.as_ref().ok_or("missing cluster")?;
    let edge = Gateway::open(config, &key, vec![], None, true).await?;
    let bot = edge.connect("Visitor").await?;
    wait_for_players(cluster, 1).await?;
    // The hold is committed, its answer lost, and the control plane that
    // answers from now on knows nothing about taking it back.
    control.lose_hold.store(true, SeqCst);
    control.rolled_back.store(true, SeqCst);
    assert_eq!(
        timeout(WAIT, edge.switches.quick_join(bot.uuid(), "second")).await?,
        Err(SwitchError::Unavailable)
    );
    let guest = timeout(WAIT, async {
        loop {
            match edge.connect("Guest").await {
                Ok(guest) => return guest,
                Err(_) => sleep(Duration::from_millis(200)).await,
            }
        }
    })
    .await?;
    drop((bot, guest));
    edge.stop().await;
    control.stop().await?;
    first.shutdown().await?;
    second.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn remote_edges_share_a_directory_and_survive_control_loss_without_duplicate_ownership()
-> Result {
    use atoll_proxy::{DirectoryPublisher, Snapshot};
    let dir = tempfile::tempdir()?;
    let key = secret()?;
    let trusted = Ipv4Addr::LOCALHOST.into();
    let first = forwarded_engine(&dir.path().join("first"), &key, trusted).await?;
    let next = forwarded_engine(&dir.path().join("next"), &key, trusted).await?;
    let lobby = route("first", &first);
    let another = route("next", &next);
    let (mut publisher, reader) = DirectoryPublisher::new(Snapshot::new(1, vec![lobby.clone()])?);
    let (control, [a, b]) = Control::open::<2>(dir.path(), Some(Arc::new(reader))).await?;
    let cluster = control.cluster.as_ref().ok_or("missing cluster")?;
    // Each listener starts with an empty directory and an independent local
    // ledger. Only the authenticated HTTP path can lead to this backend.
    let a = Gateway::open(a, &key, vec![], None, true).await?;
    let b = Gateway::open(b, &key, vec![], None, true).await?;
    let (left, right) = tokio::join!(a.connect("Visitor"), b.connect("Visitor"));
    let (mut visitor, owner, other) = match (left, right) {
        (Ok(bot), Err(BotError::Disconnected(_))) => (bot, &a, &b),
        (Err(BotError::Disconnected(_)), Ok(bot)) => (bot, &b, &a),
        _ => return Err("duplicate login did not yield exactly one owner".into()),
    };
    wait_for_players(cluster, 1).await?;
    let mut guest = other.connect("Guest").await?;
    wait_for_players(cluster, 2).await?;
    control.partition.store(true, SeqCst);
    other.rejected("Visitor", "Backend unavailable").await;
    other.rejected("Newcomer", "Backend unavailable").await;
    chat_echo(&mut visitor, "present during partition").await?;
    chat_echo(&mut guest, "other proxy remains live").await?;
    // Skip an entire revision while the control transport is unavailable.
    publisher.replace(Snapshot::new(3, vec![lobby, another])?)?;
    assert!(
        timeout(WAIT, owner.switches.quick_join(visitor.uuid(), "next"))
            .await?
            .is_err()
    );
    assert_eq!(cluster.counts()?.playing, 2);
    control.partition.store(false, SeqCst);
    let switches = owner.switches.clone();
    let id = visitor.uuid();
    let attempt = async {
        timeout(WAIT, async {
            while switches.quick_join(id, "next").await.is_err() {
                sleep(Duration::from_millis(100)).await;
            }
        })
        .await
    };
    let (moved, proof) = tokio::join!(attempt, switched(&mut visitor, &next));
    moved?;
    proof?;
    assert_eq!(cluster.counts()?.playing, 2);
    assert_eq!(first.online_players().len(), 1);
    drop((visitor, guest));
    wait_for_players(cluster, 0).await?;
    a.stop().await;
    b.stop().await;
    control.stop().await?;
    first.shutdown().await?;
    next.shutdown().await?;
    Ok(())
}

// Join Game may reach the bot just before the seat receipt is stored.
async fn wait_for_players(cluster: &ClusterHandle, players: u32) -> Result {
    timeout(WAIT, async {
        while !cluster
            .counts()
            .is_ok_and(|counts| counts.playing == players && counts.total() == players)
        {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    Ok(())
}

#[derive(Default)]
struct Transfers(std::sync::Mutex<Option<String>>);

impl Transfers {
    fn join(&self, digest: &str) {
        let old = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .replace(digest.into());
        assert!(old.is_none());
    }
}

impl atoll_proxy::SessionVerifier for Transfers {
    fn verify<'a>(&'a self, username: &'a str, hash: &'a str) -> atoll_proxy::Verification<'a> {
        Box::pin(async move {
            let joined = self
                .0
                .lock()
                .map_err(|_| super::AuthError::Rejected)?
                .take();
            if username != "Verified" || joined.as_deref() != Some(hash) {
                return Err(super::AuthError::Rejected);
            }
            Ok(Profile {
                id: super::ACCOUNT,
                name: username.into(),
                properties: Vec::new(),
            })
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn planned_drain_transfers_an_encrypted_player_and_reoffers_the_pinned_release() -> Result {
    use atoll_pack::host::PackHost;
    use atoll_proxy::sanctions::Endpoint;
    use atoll_wire::packs::Status as Response;

    let dir = tempfile::tempdir()?;
    let key = secret()?;
    let server =
        forwarded_engine(&dir.path().join("lobby"), &key, Ipv4Addr::LOCALHOST.into()).await?;
    let store = Store::open(dir.path().join("packs"))?;
    let mut lobby = route("lobby", &server);
    lobby.release = Some(super::packs::publish_base(&store, true)?.to_string());
    // A transfer handshake advertises localhost. Only the original virtual
    // host can enter this lobby, so a plain second login cannot pass the test.
    let mut rules = atoll_routing::RuleSet::default();
    rules.rules[0].when.host = Some("127.0.0.1".into());
    let policy =
        atoll_routing::CompiledPolicy::compile(1, &rules).map_err(|_| "virtual host policy")?;
    let snapshot = atoll_proxy::Snapshot::new(1, vec![lobby])?.with_policy(Arc::new(policy));
    let (_publisher, directory) = atoll_proxy::DirectoryPublisher::new(snapshot);
    let (control, [a, b]) = Control::open::<2>(dir.path(), Some(Arc::new(directory))).await?;
    let cluster = control.cluster.as_ref().ok_or("missing cluster")?;
    let [source, target] = control.listeners[..] else {
        return Err("listeners".into());
    };
    let left = Arc::new(Transfers::default());
    let right = Arc::new(Transfers::default());
    let packs = || {
        Some(PackConfig::new(
            PackHost::new(store.clone()),
            "test",
            Default::default(),
        ))
    };
    let a = Gateway::build(a, &key, vec![], packs(), true, Some(left.clone()), None).await?;
    let b = Gateway::build(b, &key, vec![], packs(), true, Some(right.clone()), None).await?;
    let options = || BotOptions {
        pack_responses: vec![vec![Response::Loaded]],
        ..BotOptions::named("Verified")
    };
    let mut bot = Bot::connect_encrypted(a.addr, options(), |hash| left.join(hash)).await?;
    let player = bot.uuid();
    let BotEvent::PackPush { pack: original, .. } = bot
        .wait_for(|e| matches!(e, BotEvent::PackPush { .. }), WAIT)
        .await?
    else {
        return Err("missing initial pack".into());
    };
    wait_for_players(cluster, 1).await?;
    chat_echo(&mut bot, "before migration").await?;
    let old = a.switches.identity(player).ok_or("initial identity")?;
    assert_eq!(a.switches.start_drain(), vec![player]);
    assert_eq!(
        a.switches.migrate(player, target, true).await,
        Err(SwitchError::Unavailable)
    );
    chat_echo(&mut bot, "unlisted target refused").await?;
    let endpoint = |addr: SocketAddr| Endpoint {
        host: "localhost".into(),
        port: addr.port(),
    };
    cluster.set_destinations([(target, endpoint(b.addr)), (source, endpoint(a.addr))].into())?;
    timeout(WAIT, a.switches.migrate(player, target, true)).await??;
    let BotEvent::Handoff(cookie) = bot
        .wait_for(|e| matches!(e, BotEvent::Handoff(_)), WAIT)
        .await?
    else {
        return Err("missing handoff".into());
    };
    let BotEvent::Transfer { host, port } = bot
        .wait_for(|e| matches!(e, BotEvent::Transfer { .. }), WAIT)
        .await?
    else {
        return Err("missing transfer".into());
    };
    assert_eq!(host, "localhost");
    assert_eq!(port, b.addr.port());
    drop(bot);
    // Promotion affects new content only. This backend still names the old release.
    super::packs::publish(&store, true, "promoted", None)?;
    let reconnect = |cookie| {
        Bot::connect_transferred(b.addr, options(), &host, cookie, |hash| right.join(hash))
    };
    let mut moved = reconnect(Some(cookie)).await?;
    assert_eq!(moved.uuid(), player);
    moved
        .wait_for(
            |e| {
                matches!(e, BotEvent::PackPush { in_play: false, pack }
            if pack.required && pack.url == original.url && pack.sha1 == original.sha1)
            },
            WAIT,
        )
        .await?;
    wait_for_players(cluster, 1).await?;
    chat_echo(&mut moved, "after migration").await?;
    let new = b.switches.identity(player).ok_or("destination identity")?;
    assert_eq!(old.0, new.0);
    assert_ne!(old.1, new.1);
    // An unsupported client gets only the reconnect reason, no redirect.
    timeout(WAIT, b.switches.migrate(player, source, false)).await??;
    let first = moved
        .wait_for(
            |e| {
                matches!(
                    e,
                    BotEvent::Disconnect { .. } | BotEvent::Transfer { .. } | BotEvent::Handoff(_)
                )
            },
            WAIT,
        )
        .await?;
    assert!(
        matches!(&first, BotEvent::Disconnect { reason } if reason.contains("reconnect")),
        "unexpected unsupported-client outcome: {first:?}"
    );
    drop(moved);
    wait_for_players(cluster, 0).await?;
    assert!(matches!(
        reconnect(Some(cookie)).await,
        Err(BotError::Disconnected(_))
    ));
    let mut ordinary = Bot::connect_transferred(b.addr, options(), "127.0.0.1", None, |hash| {
        right.join(hash)
    })
    .await?;
    chat_echo(&mut ordinary, "ordinary admission").await?;
    drop(ordinary);
    wait_for_players(cluster, 0).await?;
    a.stop().await;
    b.stop().await;
    control.stop().await?;
    server.shutdown().await?;
    Ok(())
}
