//! The five cases of MD-003 on the signed path. Keys are generated here and
//! nothing contacts Discord.

use atoll_ops::{Call, Mode, Plan, PrincipalKind};
use atoll_store::Store;
use atoll_types::{
    InstanceId, OperationId,
    players::{Destination, PlayerRef, Profile},
};
use ring::signature::{Ed25519KeyPair, KeyPair};

use super::*;
use crate::{
    Scope,
    players::{PlayerSession, game::Command, privacy::PrivacyRegistry},
};

const DISCORD: &str = "123456789012345678";
const OTHER: &str = "987654321098765432";
const NAME: &str = "Synthetic1";

fn application() -> Ed25519KeyPair {
    Ed25519KeyPair::from_seed_unchecked(&random::<32>().unwrap()).unwrap()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn clock(offset: i64) -> String {
    (Timestamp::now().into_jiff().as_second() + offset).to_string()
}

fn command(user: &str, code: &str) -> Vec<u8> {
    json!({
        "type": 2, "id": "1", "application_id": "2", "token": "synthetic", "version": 1,
        "guild_id": "3", "member": {"user": {"id": user, "username": "synthetic"}, "roles": []},
        "data": {"id": "4", "name": "link", "type": 1,
            "options": [{"name": "code", "type": 3, "value": code}]},
    })
    .to_string()
    .into_bytes()
}

/// The most careless verifier a host could install.
struct AcceptAll;

impl crate::players::ExternalVerifier for AcceptAll {
    fn verify(&self, _: NetworkId, _: &str, proof: &str) -> Result<String, ApiError> {
        Ok(proof.into())
    }
}

struct Fixture {
    auth: Authenticator,
    registry: Registry,
    owner: String,
    network: NetworkId,
    key: Ed25519KeyPair,
    _dir: tempfile::TempDir,
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let auth = Authenticator::new(Store::open(dir.path()).unwrap());
        let password = OperationId::generate().to_string();
        auth.bootstrap("owner", "Owner", &password).unwrap();
        let owner = auth.login("owner", &password, "fixture").unwrap().token;
        let f = Self {
            auth,
            registry: crate::registry().unwrap(),
            owner: owner.clone(),
            network: NetworkId::generate(),
            key: application(),
            _dir: dir,
        };
        f.configure(f.network, Some(&f.key)).await;
        f
    }

    fn staff(&self, network: NetworkId) -> Context {
        let scope = Some(Scope::Network(network));
        self.auth.context(
            self.auth
                .authenticate(&self.owner, PrincipalKind::Staff, scope)
                .unwrap(),
        )
    }

    async fn change(&self, network: NetworkId, name: &str, input: Value) -> Value {
        let ctx = self.staff(network);
        let mut call = Call {
            input,
            mode: Mode::Plan,
            plan_id: None,
        };
        let plan = self
            .registry
            .dispatch(&ctx.fresh(), name, call.clone())
            .await;
        let plan: Plan = serde_json::from_value(plan.unwrap()).unwrap();
        call.mode = Mode::Apply;
        call.plan_id = Some(plan.plan_id);
        let approved = ctx.fresh().with_approval(&plan, &ctx.principal);
        self.registry.dispatch(&approved, name, call).await.unwrap()
    }

    async fn configure(&self, network: NetworkId, key: Option<&Ed25519KeyPair>) -> Value {
        let key = key.map(|key| hex(key.public_key().as_ref()));
        self.change(network, "discord.configure", json!({ "public_key": key }))
            .await
    }

    fn player(&self, network: NetworkId, number: u32) -> PlayerSession {
        let subject = Subject {
            network,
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

    fn game(&self, game: &PlayerSession, command: Command) -> String {
        self.auth.game_command(game, command).unwrap()
    }

    fn code(&self, game: &PlayerSession) -> String {
        let answer = self.game(game, Command::LinkDiscord);
        let code = answer.strip_prefix("Your code is ").expect(&answer);
        code[..CODE_LEN].to_owned()
    }

    fn receive(
        &self,
        network: NetworkId,
        key: &Ed25519KeyPair,
        timestamp: &str,
        body: &[u8],
    ) -> Result<Interaction, ApiError> {
        let signature = key.sign(&[timestamp.as_bytes(), body].concat());
        let request = SignedInteraction {
            signature: &hex(signature.as_ref()),
            timestamp,
            body,
        };
        self.auth.verify_discord(network, &request)
    }

    /// The slash command as the network's own application delivers it.
    fn command(&self, user: &str, code: &str) -> LinkCommand {
        match self.receive(self.network, &self.key, &clock(0), &command(user, code)) {
            Ok(Interaction::Link(command)) => *command,
            _ => panic!("a signed command was not accepted"),
        }
    }

    fn confirm(&self, user: &str, code: &str) -> LinkReply {
        self.auth
            .confirm_discord(&self.command(user, code))
            .unwrap()
    }

    fn linked(&self, game: &PlayerSession) -> Option<String> {
        self.auth
            .store
            .read(|tx| Ok(linked(tx, game.subject())?))
            .unwrap()
            .map(|link| link.account.subject)
    }

    fn open_codes(&self) -> usize {
        self.auth
            .store
            .read(|tx| Ok(tx.scan(DISCORD_CODES)?.len()))
            .unwrap()
    }
}

fn code_of(error: Result<Interaction, ApiError>) -> ErrorCode {
    match error {
        Err(error) => error.code,
        Ok(_) => panic!("accepted"),
    }
}

#[tokio::test]
async fn a_code_from_the_game_and_a_signed_command_link_both_accounts_once() {
    let f = Fixture::new().await;
    let game = f.player(f.network, 1);
    // A newer code replaces the first, and typing is forgiving about case.
    let first = f.code(&game);
    let code = f.code(&game);
    assert_eq!(f.confirm(DISCORD, &first), LinkReply::Refused);
    assert_eq!(f.linked(&game), None);
    let typed = format!(" {} ", code.to_ascii_lowercase());
    assert_eq!(f.confirm(DISCORD, &typed), LinkReply::Linked(NAME.into()));
    assert_eq!(f.linked(&game).as_deref(), Some(DISCORD));
    assert_eq!(f.open_codes(), 0);

    // The player sees which account it is, and gets no second code.
    let answer = f.game(&game, Command::LinkDiscord);
    assert!(answer.contains("ends in 5678") && !answer.contains(DISCORD));

    // One Discord account holds one character per network. That answer comes
    // before the code is looked at, so a valid code gives the same one.
    let other = f.player(f.network, 2);
    let theirs = f.code(&other);
    assert_eq!(f.confirm(DISCORD, &theirs), LinkReply::AlreadyLinked);
    assert_eq!(f.confirm(DISCORD, "AAAAAAAAAA"), LinkReply::AlreadyLinked);
    assert_eq!(
        f.confirm(OTHER, &theirs),
        LinkReply::Linked("Synthetic2".into())
    );
    // A Discord link lets nobody act for staff.
    let Subject { network, player } = game.subject();
    assert!(f.auth.linked_staff(network, player.0).is_err());

    // Neither the code nor the account ID enters the outbox.
    let tail = f.auth.store.read(|tx| tx.outbox_tail()).unwrap();
    let mut stream = f.auth.store.subscribe_from(0);
    let mut linked = 0;
    for _ in 0..tail {
        use atoll_store::EventStream;
        let payload = stream.recv().await.unwrap().unwrap().payload.to_string();
        linked += usize::from(payload.contains("player.link.discord"));
        for private in [DISCORD, OTHER, &code, &theirs] {
            assert!(!payload.contains(private), "{payload}");
        }
    }
    assert_eq!(linked, 2);
}

#[tokio::test]
async fn racing_confirmations_of_one_code_link_exactly_one_account() {
    let f = Fixture::new().await;
    let game = f.player(f.network, 1);
    let code = f.code(&game);
    let commands = [f.command(DISCORD, &code), f.command(OTHER, &code)];
    let start = &std::sync::Barrier::new(2);
    let auth = &f.auth;
    let replies = std::thread::scope(|scope| {
        commands
            .each_ref()
            .map(|command| {
                scope.spawn(move || {
                    start.wait();
                    auth.confirm_discord(command).unwrap()
                })
            })
            .map(|thread| thread.join().unwrap())
    });
    let winner = replies
        .iter()
        .position(|reply| matches!(reply, LinkReply::Linked(name) if name == NAME))
        .unwrap();
    assert_eq!(replies[1 - winner], LinkReply::Refused);
    assert_eq!(f.linked(&game).as_deref(), Some([DISCORD, OTHER][winner]));
    assert_eq!(f.open_codes(), 0, "the winner consumed the code");
    // The loser holds nothing and can link another character.
    let other = f.player(f.network, 2);
    let code = f.code(&other);
    let loser = [DISCORD, OTHER][1 - winner];
    assert_eq!(
        f.confirm(loser, &code),
        LinkReply::Linked("Synthetic2".into())
    );
}

#[tokio::test]
async fn an_expired_code_gets_the_answer_of_an_unknown_one() {
    let f = Fixture::new().await;
    let game = f.player(f.network, 1);
    let code = f.code(&game);
    f.auth
        .store
        .write(|tx| {
            let mut row = tx.get(DISCORD_CODES, &game.subject())?.unwrap().value;
            row.expires_at = Timestamp::now();
            tx.put(DISCORD_CODES, &game.subject(), &row, None)?;
            Ok(())
        })
        .unwrap();
    assert_eq!(f.confirm(DISCORD, &code), LinkReply::Refused);
    assert_eq!(f.confirm(DISCORD, "AAAAAAAAAA"), LinkReply::Refused);
    assert_eq!(f.confirm(DISCORD, ""), LinkReply::Refused);
    assert_eq!(f.linked(&game), None);
    assert_eq!(f.open_codes(), 0, "expired codes are removed");
}

#[tokio::test]
async fn only_the_configured_application_with_a_fresh_signature_is_heard() {
    let f = Fixture::new().await;
    let game = f.player(f.network, 1);
    let code = f.code(&game);
    let body = command(DISCORD, &code);
    let denied = ErrorCode::Unauthorized;

    // Another application, and an application that signs for its own network.
    let foreign = application();
    let elsewhere = NetworkId::generate();
    f.configure(elsewhere, Some(&foreign)).await;
    assert_eq!(
        code_of(f.receive(f.network, &foreign, &clock(0), &body)),
        denied
    );
    // An old and a future timestamp under a correct signature.
    for offset in [-90, 90] {
        assert_eq!(
            code_of(f.receive(f.network, &f.key, &clock(offset), &body)),
            denied,
            "{offset}"
        );
    }
    assert!(
        f.receive(f.network, &f.key, "now", &body).is_err(),
        "a signed timestamp that is no number"
    );
    // A signature of another body, another timestamp or no signature at all.
    let now = clock(0);
    let good = hex(f.key.sign(&[now.as_bytes(), &body].concat()).as_ref());
    let swapped = command(OTHER, &code);
    let refused: [(&str, &str, &[u8]); 6] = [
        (&good, &now, &swapped),
        (&good, &clock(1), &body),
        (&good[2..], &now, &body),
        ("", &now, &body),
        (&"é".repeat(64), &now, &body),
        (&"0".repeat(128), &now, &body),
    ];
    for (signature, timestamp, body) in refused {
        let request = SignedInteraction {
            signature,
            timestamp,
            body,
        };
        assert_eq!(code_of(f.auth.verify_discord(f.network, &request)), denied);
    }
    // A code of this network means nothing in another one.
    let Ok(Interaction::Link(command)) = f.receive(elsewhere, &foreign, &clock(0), &body) else {
        panic!("signed for its own network");
    };
    assert_eq!(
        f.auth.confirm_discord(&command).unwrap(),
        LinkReply::Refused
    );
    // Nor can an installed verifier or a caller assert a Discord account.
    let host = f.auth.clone().with_external_verifier(AcceptAll);
    assert!(host.verify_external(f.network, "example", DISCORD).is_ok());
    assert!(host.verify_external(f.network, PROVIDER, DISCORD).is_err());
    // None of this consumed the code.
    assert_eq!(f.linked(&game), None);
    assert_eq!(f.confirm(DISCORD, &code), LinkReply::Linked(NAME.into()));
}

#[tokio::test]
async fn unlinking_ends_the_old_session_and_the_old_proof() {
    let f = Fixture::new().await;
    let game = f.player(f.network, 1);
    let code = f.code(&game);
    assert_eq!(f.confirm(DISCORD, &code), LinkReply::Linked(NAME.into()));

    let proof = f.command(DISCORD, "");
    let session = f.auth.linked_session(proof.external()).unwrap();
    assert!(f.auth.linked_context(&session).is_ok());
    let answer = f.game(&game, Command::RemoveDiscord);
    assert!(answer.contains("no longer linked"), "{answer}");
    assert!(f.auth.linked_context(&session).is_err());
    assert!(f.auth.linked_session(proof.external()).is_err());
    assert_eq!(f.confirm(DISCORD, &code), LinkReply::Refused);
    let answer = f.game(&game, Command::RemoveDiscord);
    assert!(answer.contains("not linked"), "{answer}");

    // Staff with the existing grant can do the same. A new link to the same
    // account does not revive the sessions of the old one.
    let code = f.code(&game);
    assert_eq!(f.confirm(DISCORD, &code), LinkReply::Linked(NAME.into()));
    assert!(f.auth.linked_context(&session).is_err());
    let proof = f.command(DISCORD, "");
    let session = f.auth.linked_session(proof.external()).unwrap();
    let reference: PlayerRef = serde_json::from_value(
        f.registry
            .dispatch(
                &f.staff(f.network),
                "player.lookup",
                Call {
                    input: json!({"name": "Synthetic1"}),
                    ..Call::default()
                },
            )
            .await
            .unwrap(),
    )
    .unwrap();
    let input = json!({"reference": reference, "provider": PROVIDER});
    f.change(f.network, "player.unlink", input).await;
    assert!(f.auth.linked_context(&session).is_err());
    assert_eq!(f.linked(&game), None);

    // Removing also withdraws a code nobody has used yet.
    let code = f.code(&game);
    f.game(&game, Command::RemoveDiscord);
    assert_eq!(f.confirm(DISCORD, &code), LinkReply::Refused);
}

#[tokio::test]
async fn nothing_is_accepted_or_issued_until_an_application_is_configured() {
    let f = Fixture::new().await;
    let network = NetworkId::generate();
    let game = f.player(network, 1);
    let body = command(DISCORD, "AAAAAAAAAA");
    let ping = br#"{"type":1}"#;
    assert!(f.game(&game, Command::LinkDiscord).contains("not set up"));
    let refused = |f: &Fixture| code_of(f.receive(network, &f.key, &clock(0), ping));
    assert_eq!(refused(&f), ErrorCode::NotFound);

    let saved = f.configure(network, Some(&f.key)).await;
    assert_eq!(saved["interactions_path"], interactions_path(network));
    assert!(matches!(
        f.receive(network, &f.key, &clock(0), ping),
        Ok(Interaction::Ping)
    ));
    assert!(matches!(
        f.receive(network, &f.key, &clock(0), &body),
        Ok(Interaction::Link(_))
    ));
    let other = br#"{"type":2,"data":{"name":"ban"},"user":{"id":"1"}}"#;
    assert!(matches!(
        f.receive(network, &f.key, &clock(0), other),
        Ok(Interaction::Unknown)
    ));

    // Turning it off stops the endpoint and new codes at once.
    let off = f.configure(network, None).await;
    assert_eq!(off["public_key"], Value::Null);
    assert_eq!(refused(&f), ErrorCode::NotFound);
    assert!(f.game(&game, Command::LinkDiscord).contains("not set up"));

    for wrong in ["", "abcd", &"0".repeat(64), &"g".repeat(64)] {
        let call = Call {
            input: json!({"public_key": wrong}),
            mode: Mode::Plan,
            plan_id: None,
        };
        let ctx = f.staff(network);
        let result = f.registry.dispatch(&ctx, "discord.configure", call).await;
        assert_eq!(result.unwrap_err().code, ErrorCode::InvalidInput, "{wrong}");
    }
}

#[tokio::test]
async fn an_open_code_is_player_data() {
    let f = Fixture::new().await;
    let game = f.player(f.network, 1);
    let code = f.code(&game);
    f.auth
        .store
        .read(|tx| {
            let found = PrivacyRegistry::default().discover(tx, game.subject())?;
            assert!(found.contains(&DISCORD_CODES.name));
            // The code itself is not stored.
            let rows = serde_json::to_string(&tx.scan(DISCORD_CODES)?[0].1.value).unwrap();
            assert!(!rows.contains(&code));
            Ok(())
        })
        .unwrap();
    f.auth
        .store
        .write(|tx| Ok(PrivacyRegistry::default().erase(tx, game.subject())?))
        .unwrap();
    assert_eq!(f.open_codes(), 0);
    assert_eq!(f.confirm(DISCORD, &code), LinkReply::Refused);
}

#[test]
fn the_clock_warning_comes_at_most_once_a_minute() {
    let (last, start) = (Mutex::new(None), Instant::now());
    let after = |seconds| due(&last, start + Duration::from_secs(seconds));
    assert!(after(0));
    assert!(!after(1));
    assert!(!after(59));
    assert!(after(60));
    assert!(!after(61));
}
