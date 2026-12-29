use std::sync::Mutex;

use atoll_ops::{AuditEvent, AuditSink, Call, Mode, Plan, PrincipalKind, WriteServices};
use atoll_store::Store;
use atoll_types::{
    InstanceId, OperationId,
    players::{Destination, Profile},
};
use serde_json::Value;

use super::*;

#[derive(Clone, Default)]
struct Provider(Arc<Mutex<Option<String>>>);

impl Provider {
    fn assertion(&self) -> String {
        let proof = OperationId::generate().to_string();
        *self.0.lock().unwrap() = Some(proof.clone());
        proof
    }
}

impl ExternalVerifier for Provider {
    fn verify(&self, _: NetworkId, provider: &str, proof: &str) -> Result<String, ApiError> {
        if provider == "example" && self.0.lock().unwrap().take().as_deref() == Some(proof) {
            Ok("synthetic-external".into())
        } else {
            Err(denied())
        }
    }
}

struct Fixture {
    auth: Authenticator,
    registry: Registry,
    staff: Context,
    global: Context,
    provider: Provider,
    external: VerifiedExternal,
    game: PlayerSession,
    reference: PlayerRef,
    staff_token: String,
    _dir: tempfile::TempDir,
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let provider = Provider::default();
        let auth = Authenticator::new(Store::open(dir.path()).unwrap())
            .with_external_verifier(provider.clone());
        let password = OperationId::generate().to_string();
        auth.bootstrap("owner", "Owner", &password).unwrap();
        let staff = auth.login("owner", &password, "fixture").unwrap();
        let staff_token = staff.token.clone();
        let context = |scope| {
            auth.context(
                auth.authenticate(&staff.token, PrincipalKind::Staff, scope)
                    .unwrap(),
            )
        };
        let network = NetworkId::generate();
        let global = context(None);
        let staff = context(Some(crate::Scope::Network(network)));
        let registry = crate::registry().unwrap();
        let subject = Subject {
            network,
            player: "00000000-0000-4000-8000-000000000001".parse().unwrap(),
        };
        let game = auth
            .player_login(
                subject,
                Profile {
                    name: "Synthetic".into(),
                    skin: None,
                },
                Destination {
                    proxy: InstanceId::generate(),
                    backend: InstanceId::generate(),
                    world: "lobby".into(),
                },
            )
            .unwrap();
        let reference = registry
            .dispatch(
                &staff,
                "player.lookup",
                Call {
                    input: json!({"name":"Synthetic"}),
                    ..Call::default()
                },
            )
            .await
            .unwrap();
        let external = auth
            .verify_external(network, "example", &provider.assertion())
            .unwrap();
        Self {
            auth,
            registry,
            staff,
            global,
            provider,
            external,
            game,
            reference: serde_json::from_value(reference).unwrap(),
            staff_token,
            _dir: dir,
        }
    }

    fn provider(&self) -> Value {
        json!({"reference":self.reference,"provider":"example"})
    }

    fn verify(&self) -> VerifiedExternal {
        self.auth
            .verify_external(
                self.game.subject().network,
                "example",
                &self.provider.assertion(),
            )
            .unwrap()
    }

    fn decision(&self, token: &str, accept: bool) -> (Context, Value) {
        (
            self.staff
                .fresh()
                .with_service(self.game.link_decision(token, accept)),
            json!({"reference":self.reference,"confirmation":token,"accept":accept}),
        )
    }

    async fn plan(&self, ctx: &Context, op: &str, input: &Value) -> Result<Plan, ApiError> {
        let result = self
            .registry
            .dispatch(
                &ctx.fresh(),
                op,
                Call {
                    mode: Mode::Plan,
                    input: input.clone(),
                    plan_id: None,
                },
            )
            .await?;
        assert!(!result.to_string().contains("synthetic-external"));
        if let Some(token) = input["confirmation"].as_str() {
            assert!(!result.to_string().contains(token));
        }
        Ok(serde_json::from_value(result).unwrap())
    }

    async fn apply(
        &self,
        ctx: &Context,
        op: &str,
        input: &Value,
        plan: &Plan,
    ) -> Result<Value, ApiError> {
        self.registry
            .dispatch(
                ctx,
                op,
                Call {
                    input: input.clone(),
                    mode: Mode::Apply,
                    plan_id: Some(plan.plan_id),
                },
            )
            .await
    }

    async fn start(&self) -> String {
        let ctx = self.staff.fresh().with_service(self.verify());
        let input = self.provider();
        let plan = self.plan(&ctx, Start::NAME, &input).await.unwrap();
        let issued = self.apply(&ctx, Start::NAME, &input, &plan).await.unwrap();
        // No secret-bearing receipt is available on exact retry.
        assert_eq!(
            self.apply(&ctx, Start::NAME, &input, &plan)
                .await
                .unwrap_err()
                .code,
            ErrorCode::Conflict
        );
        issued["confirmation"].as_str().unwrap().into()
    }
}

#[tokio::test]
async fn an_existing_provider_string_cannot_assert_a_local_account() {
    let f = Fixture::new().await;
    let subject = f.game.subject();
    let account = ExternalAccount {
        provider: LOCAL_PROVIDER.into(),
        subject: f.staff.principal.id.clone(),
    };
    f.auth
        .store
        .write(|tx| {
            let link = AccountLink {
                account: account.clone(),
                generation: LinkId::generate(),
                linked_at: Timestamp::now(),
                acts: false,
            };
            tx.put(LINKS, &subject, &vec![link], None)?;
            tx.put(EXTERNAL, &(subject.network, account), &subject.player, None)?;
            assert!(
                crate::players::privacy::resolve_target(tx, subject.network, f.reference).is_err()
            );
            Ok(())
        })
        .unwrap();
    assert!(
        f.auth
            .verify_external(subject.network, LOCAL_PROVIDER, &f.staff_token)
            .is_err()
    );
    assert!(
        f.auth
            .verify_external(subject.network, LOCAL_PROVIDER, &f.provider.assertion())
            .is_err()
    );
}

#[tokio::test]
async fn linked_jobs_require_the_original_proof_and_cannot_cross_provider_boundaries() {
    use atoll_ops::jobs::JobOwner;

    let f = Fixture::new().await;
    let subject = f.game.subject();
    let challenge = f.start().await;
    let (ctx, input) = f.decision(&challenge, true);
    let plan = f.plan(&ctx, Confirm::NAME, &input).await.unwrap();
    f.apply(&ctx, Confirm::NAME, &input, &plan).await.unwrap();
    let social = f.auth.linked_session(&f.verify()).unwrap();
    let player = f.auth.linked_context(&social).unwrap().principal;
    assert!(player.allows("privacy.export"));
    let restarted = Authenticator::new(f.auth.store.clone());
    let mut owner = JobOwner::from(&player);
    assert!(restarted.job_context(&owner).is_ok());
    owner.policy_revision = format!("link-v1/{}", OperationId::generate());
    assert!(restarted.job_context(&owner).is_err());

    let assertion = f
        .auth
        .verify_external(subject.network, LOCAL_PROVIDER, &f.staff_token)
        .unwrap();
    let ctx = f.staff.fresh().with_service(assertion);
    let input = json!({"reference": f.reference, "provider": LOCAL_PROVIDER});
    let plan = f.plan(&ctx, Start::NAME, &input).await.unwrap();
    let issued = f.apply(&ctx, Start::NAME, &input, &plan).await.unwrap();
    let (ctx, input) = f.decision(issued["confirmation"].as_str().unwrap(), true);
    let plan = f.plan(&ctx, Confirm::NAME, &input).await.unwrap();
    f.apply(&ctx, Confirm::NAME, &input, &plan).await.unwrap();
    assert!(!player.allows("privacy.export"));
    assert!(f.auth.linked_context(&social).is_err());
    let social = f.auth.linked_session(&f.verify()).unwrap();
    assert!(f.auth.linked_context(&social).is_err());

    let assertion = f
        .auth
        .verify_external(subject.network, LOCAL_PROVIDER, &f.staff_token)
        .unwrap();
    let elsewhere = Subject {
        network: NetworkId::generate(),
        ..subject
    };
    f.auth
        .store
        .read(|tx| {
            assert!(available(tx, elsewhere, &assertion.account).is_err());
            Ok(())
        })
        .unwrap();
    let session = f.auth.linked_session(&assertion).unwrap();
    let local = f.auth.linked_context(&session).unwrap().principal;
    let owner = JobOwner::from(&local);
    assert!(restarted.job_context(&owner).is_ok());
    assert!(local.allows("privacy.erase"));
    assert!(!local.allows("auth.admin"));
    f.auth.rotate_session(&f.staff_token).unwrap();
    assert!(!local.allows("privacy.export"));
    assert!(restarted.job_context(&owner).is_err());
    assert!(f.auth.linked_session(&assertion).is_err());
}

struct RejectAudit;

impl AuditSink for RejectAudit {
    fn record(&self, _: &mut WriteTx, _: &AuditEvent<'_>) -> Result<(), ApiError> {
        Err(ApiError::new(ErrorCode::Unavailable, "Audit unavailable"))
    }
}

#[tokio::test]
async fn racing_confirmations_commit_one_link_and_unlink_revokes_its_generation() {
    let f = Fixture::new().await;
    let token = f.start().await;
    assert!(f.auth.linked_session(&f.external).is_err());
    let (ctx, input) = f.decision(&token, true);
    let first = f.plan(&ctx, Confirm::NAME, &input).await.unwrap();
    let second = f.plan(&ctx, Confirm::NAME, &input).await.unwrap();

    let failed = ctx
        .fresh()
        .with_service(WriteServices::new(f.auth.store.clone(), RejectAudit));
    assert_eq!(
        f.apply(&failed, Confirm::NAME, &input, &first)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Unavailable
    );
    assert!(f.auth.linked_session(&f.external).is_err());

    let other = ctx.fresh();
    let (left, right) = tokio::join!(
        f.apply(&ctx, Confirm::NAME, &input, &first),
        f.apply(&other, Confirm::NAME, &input, &second)
    );
    let (winner, loser) = if left.is_ok() {
        (left, right)
    } else {
        (right, left)
    };
    assert_eq!(winner.unwrap(), "linked");
    assert_eq!(loser.unwrap_err().code, ErrorCode::Conflict);
    assert!(f.auth.linked_session(&f.external).is_err());
    let verified = f.verify();
    let session = f.auth.linked_session(&verified).unwrap();
    let player = f.auth.linked_context(&session).unwrap();
    assert_eq!(player.principal.id, f.reference.to_string());
    assert_eq!(
        f.registry
            .dispatch(&player, "account.list", Call::default())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );

    let result = f
        .registry
        .dispatch(
            &f.staff.fresh(),
            "player.resolve",
            Call {
                input: json!({"reference": f.reference}),
                ..Call::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(result["links"].as_array().unwrap().len(), 1);
    assert_eq!(
        result["links"][0]["account"]["subject"],
        "synthetic-external"
    );
    let audit = f
        .registry
        .dispatch(&f.global, "audit.query", Call::default())
        .await
        .unwrap();
    for hidden in [
        &token,
        "synthetic-external",
        &f.game.subject().player.to_string(),
        &f.reference.to_string(),
    ] {
        assert!(!audit.to_string().contains(hidden));
    }
    assert_eq!(
        audit["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["operation"] == Confirm::NAME && row["outcome"] == "success")
            .count(),
        1
    );

    let input = f.provider();
    let plan = f.plan(&f.staff, Unlink::NAME, &input).await.unwrap();
    assert_eq!(
        f.apply(&f.staff.fresh(), Unlink::NAME, &input, &plan)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    let approved = f.staff.fresh().with_approval(&plan, &f.staff.principal);
    assert_eq!(
        f.apply(&approved, Unlink::NAME, &input, &plan)
            .await
            .unwrap(),
        "unlinked"
    );
    assert!(f.auth.linked_context(&session).is_err());
    assert!(f.auth.linked_session(&f.external).is_err());
    assert!(f.auth.player_context(&f.game).is_ok());

    let next = f.start().await;
    let (ctx, input) = f.decision(&next, true);
    let plan = f.plan(&ctx, Confirm::NAME, &input).await.unwrap();
    f.apply(&ctx, Confirm::NAME, &input, &plan).await.unwrap();
    assert!(f.auth.linked_context(&session).is_err());
    assert!(f.auth.linked_session(&verified).is_err());
    assert!(f.auth.linked_session(&f.verify()).is_ok());
}

#[tokio::test]
async fn racing_players_cannot_both_claim_one_provider_account() {
    let mut f = Fixture::new().await;
    let original = f.game.subject();
    let first = f.start().await;
    let (a, a_input) = f.decision(&first, true);
    let a_plan = f.plan(&a, Confirm::NAME, &a_input).await.unwrap();

    let other = Subject {
        player: "00000000-0000-4000-8000-000000000002".parse().unwrap(),
        ..original
    };
    f.game = f
        .auth
        .player_login(
            other,
            Profile {
                name: "Second".into(),
                skin: None,
            },
            f.game.session().destination.clone(),
        )
        .unwrap();
    f.reference = f
        .auth
        .player_context(&f.game)
        .unwrap()
        .principal
        .id
        .parse()
        .unwrap();
    let second = f.start().await;
    let (b, b_input) = f.decision(&second, true);
    assert_eq!(
        f.plan(&b, Confirm::NAME, &a_input).await.unwrap_err().code,
        ErrorCode::Forbidden
    );
    let b_plan = f.plan(&b, Confirm::NAME, &b_input).await.unwrap();
    let (left, right) = tokio::join!(
        f.apply(&a, Confirm::NAME, &a_input, &a_plan),
        f.apply(&b, Confirm::NAME, &b_input, &b_plan)
    );
    assert_ne!(left.is_ok(), right.is_ok());
    let (winner, loser) = if left.is_ok() {
        (original, other)
    } else {
        (other, original)
    };
    let session = f.auth.linked_session(&f.verify()).unwrap();
    assert!(session.subject == winner);
    f.auth
        .store
        .read(|tx| {
            assert_eq!(accounts(tx, winner)?.len(), 1);
            assert!(accounts(tx, loser)?.is_empty());
            Ok(())
        })
        .unwrap();
}

#[tokio::test]
async fn proofs_are_required_and_a_refusal_consumes_the_challenge() {
    let f = Fixture::new().await;
    assert!(
        f.auth
            .verify_external(f.game.subject().network, "example", "")
            .is_err()
    );
    assert_eq!(
        f.plan(&f.staff, Start::NAME, &f.provider())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    let mut cross_network = f.external.clone();
    cross_network.network = NetworkId::generate();
    let wrong = f.staff.fresh().with_service(cross_network);
    assert_eq!(
        f.plan(&wrong, Start::NAME, &f.provider())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    let token = f.start().await;
    let (refusal, no) = f.decision(&token, false);
    let (accept, yes) = f.decision(&token, true);
    for ctx in [&f.staff, &refusal] {
        assert_eq!(
            f.plan(ctx, Confirm::NAME, &yes).await.unwrap_err().code,
            ErrorCode::Forbidden
        );
    }
    let pending = f.plan(&accept, Confirm::NAME, &yes).await.unwrap();
    let plan = f.plan(&refusal, Confirm::NAME, &no).await.unwrap();
    assert_eq!(
        f.apply(&refusal, Confirm::NAME, &no, &plan).await.unwrap(),
        "refused"
    );
    assert_eq!(
        f.apply(&accept, Confirm::NAME, &yes, &pending)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    assert!(f.auth.linked_session(&f.external).is_err());
}

#[tokio::test]
async fn expiry_and_transfer_are_checked_again_at_commit() {
    let f = Fixture::new().await;
    let token = f.start().await;
    let (ctx, input) = f.decision(&token, true);
    let plan = f.plan(&ctx, Confirm::NAME, &input).await.unwrap();
    f.auth
        .store
        .write(|tx| {
            let subject = f.game.subject();
            let mut row = tx.get(PENDING, &subject)?.unwrap();
            let deadline = row.value.expires_at;
            assert!(
                confirmation(tx, &ctx, &serde_json::from_value(input.clone())?, deadline).is_err()
            );
            row.value.expires_at = Timestamp::now();
            tx.put(PENDING, &subject, &row.value, Some(row.version))?;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        f.apply(&ctx, Confirm::NAME, &input, &plan)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Unauthorized
    );
    let fresh = f.start().await;
    assert!(f.plan(&ctx, Confirm::NAME, &input).await.is_err());
    let (ctx, input) = f.decision(&fresh, true);
    let plan = f.plan(&ctx, Confirm::NAME, &input).await.unwrap();
    let moved = f
        .auth
        .player_transfer(&f.game, f.game.session().destination.clone())
        .unwrap();
    assert_eq!(
        f.apply(&ctx, Confirm::NAME, &input, &plan)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    let new_ctx = f
        .staff
        .fresh()
        .with_service(moved.link_decision(&fresh, true));
    assert!(f.plan(&new_ctx, Confirm::NAME, &input).await.is_err());
    assert!(f.auth.linked_session(&f.external).is_err());
}

impl Fixture {
    /// Bind the owner's account to the game character.
    fn link(&self) -> AccountId {
        let id: AccountId = self.global.principal.id.parse().unwrap();
        self.link_to(id);
        id
    }

    fn link_to(&self, id: AccountId) {
        let account = ExternalAccount {
            provider: LOCAL_PROVIDER.into(),
            subject: id.to_string(),
        };
        let store = &self.auth.store;
        store
            .write(|tx| {
                Ok(bind(
                    tx,
                    self.game.subject(),
                    account.clone(),
                    true,
                    Timestamp::now(),
                )?)
            })
            .unwrap();
    }

    fn unlink(&self) {
        let subject = self.game.subject();
        let removed = self
            .auth
            .store
            .write(|tx| Ok(unlink(tx, subject, LOCAL_PROVIDER)?));
        assert!(removed.unwrap());
    }

    fn change(&self, id: AccountId, edit: impl Fn(&mut crate::Account)) {
        self.auth
            .store
            .write(|tx| {
                let mut row = crate::accounts::account(tx, id)?;
                edit(&mut row.value);
                tx.put(crate::accounts::ACCOUNTS, &id, &row.value, None)?;
                Ok(())
            })
            .unwrap();
    }

    fn in_game(&self) -> Result<atoll_ops::Principal, ApiError> {
        let Subject { network, player } = self.game.subject();
        self.auth.linked_staff(network, player.0)
    }
}

fn builder(network: NetworkId) -> Vec<crate::Assignment> {
    vec![crate::Assignment {
        role: "builder".into(),
        scope: Some(Scope::Network(network)),
    }]
}

#[tokio::test]
async fn a_linked_character_gets_the_accounts_grants_without_a_staff_session() {
    let f = Fixture::new().await;
    assert_eq!(f.in_game().unwrap_err().code, ErrorCode::Unauthorized);
    let id = f.link();
    let Subject { network, player } = f.game.subject();

    let owner = f.in_game().unwrap();
    assert_eq!(owner.id, id.to_string());
    assert_eq!(owner.scope, format!("network:{network}"));
    assert_eq!(owner.kind(), PrincipalKind::Api);
    assert!(owner.allows("maps.write"));
    for grant in [
        "players.read",
        "privacy.erase",
        "auth.admin",
        "audit.read",
        atoll_ops::build::MAPS_AUDIT,
        "cms.audit",
        "discord.manage",
        atoll_ops::control::NODE_REPORT,
        atoll_ops::control::NODE_ASSIGNMENTS,
    ] {
        assert!(!owner.allows(grant), "{grant}");
    }
    let other = NetworkId::generate();
    assert!(f.auth.linked_staff(other, player.0).is_err());

    f.change(id, |account| account.assignments = builder(network));
    // Roles the account no longer has end for the issued principal as well.
    assert!(owner.allows("maps.write"));
    assert!(!owner.allows("network.write"));
    assert!(!f.in_game().unwrap().allows("network.write"));
}

#[tokio::test]
async fn an_auditors_character_reads_neither_content_nor_history() {
    let f = Fixture::new().await;
    let id = f.link();
    let network = f.game.subject().network;
    f.change(id, |account| {
        account.assignments = vec![crate::Assignment {
            role: "duty.audit".into(),
            scope: Some(Scope::Network(network)),
        }];
    });
    let auditor = f.in_game().unwrap();
    for grant in [
        "content.read",
        "cms.audit",
        "audit.read",
        atoll_ops::build::MAPS_AUDIT,
        "content.write",
        "cms.write",
    ] {
        assert!(!auditor.allows(grant), "{grant}");
    }
}

#[tokio::test]
async fn an_issued_character_principal_ends_with_its_link_role_or_account() {
    let f = Fixture::new().await;
    let id = f.link();
    let network = f.game.subject().network;
    f.change(id, |account| account.assignments = builder(network));
    let issued = f.in_game().unwrap();
    assert!(issued.allows("maps.write"));

    f.change(id, |account| account.assignments.clear());
    assert!(!issued.allows("maps.write"));
    f.change(id, |account| {
        account.assignments = builder(NetworkId::generate());
    });
    assert!(!issued.allows("maps.write"));
    f.change(id, |account| account.assignments = builder(network));
    assert!(issued.allows("maps.write"));

    f.change(id, |account| account.state = crate::AccountState::Disabled);
    assert!(!issued.allows("maps.write"));
    assert!(f.in_game().is_err());
    f.change(id, |account| account.state = crate::AccountState::Active);
    assert!(issued.allows("maps.write"));

    // The check inside a transaction sees that transaction's own changes.
    let subject = f.game.subject();
    f.auth
        .store
        .write(|tx| {
            let link = accounts(tx, subject)?.remove(0);
            let proof = staff::Proof {
                store: f.auth.store.clone(),
                subject,
                generation: link.generation,
            };
            let check =
                |tx: &WriteTx| atoll_ops::Authority::check(&proof, &issued, "maps.write", Some(tx));
            assert!(check(tx).is_ok());
            assert!(unlink(tx, subject, LOCAL_PROVIDER)?);
            assert!(check(tx).is_err());
            Ok(())
        })
        .unwrap();
    assert!(!issued.allows("maps.write"));

    // A new link to the same account does not revive the old principal.
    f.link();
    assert!(!issued.allows("maps.write"));
    assert!(f.in_game().unwrap().allows("maps.write"));
    f.unlink();
    assert!(f.in_game().is_err());
}

/// A thief with an open session can link a character of their own.
#[tokio::test]
async fn every_new_password_from_somebody_else_ends_the_link_of_a_character() {
    let f = Fixture::new().await;
    let owner: AccountId = f.global.principal.id.parse().unwrap();
    let password = || OperationId::generate().to_string();
    let change = async |name: &str, input: Value| {
        let plan = f.plan(&f.global, name, &input).await.unwrap();
        let approved = f.global.fresh().with_approval(&plan, &f.global.principal);
        let output = f.apply(&approved, name, &input, &plan).await.unwrap();
        (plan, output)
    };
    let input = json!({"handle":"lena", "display_name":"Lena", "password":password()});
    let (_, lena) = change("account.create", input).await;
    let lena: AccountId = serde_json::from_value(lena).unwrap();
    let network = f.game.subject().network;
    f.change(lena, |account| account.assignments = builder(network));
    let reset = || json!({"account_id":lena, "password":password()});

    f.link_to(lena);
    assert!(f.in_game().unwrap().allows("maps.write"));
    let (plan, _) = change("account.password.reset", reset()).await;
    let unlinked = |plan: &Plan| {
        let warnings = &plan.impact.warnings;
        warnings.iter().any(|text| text.contains("is unlinked"))
    };
    assert!(unlinked(&plan));
    assert!(f.in_game().is_err());
    // Without a link the review says nothing about one.
    let (plan, _) = change("account.password.reset", reset()).await;
    assert!(!unlinked(&plan));

    f.link_to(lena);
    change("account.disable", json!({"account_id":lena})).await;
    assert!(f.in_game().is_err());
    let (plan, _) = change("account.enable", reset()).await;
    assert!(unlinked(&plan));
    assert!(f.in_game().is_err(), "enabling revives no character");

    // The own review names it, because the person may not know about it.
    f.link_to(owner);
    let input = json!({"current_password":password(), "new_password":password()});
    let plan = f.plan(&f.global, "account.password.change", &input).await;
    let warnings = plan.unwrap().impact.warnings;
    assert!(
        warnings[0].contains("can still act for you"),
        "{warnings:?}"
    );
    assert!(f.in_game().is_ok());
    f.auth.reset_password("owner", &password()).unwrap();
    assert!(f.in_game().is_err());
    // The account and the character can be linked again.
    f.link_to(owner);
}

#[tokio::test]
async fn an_older_link_acts_for_nobody_until_its_owner_confirms_again() {
    let f = Fixture::new().await;
    let id = f.link();
    let subject = f.game.subject();
    f.auth
        .store
        .write(|tx| {
            // As rows are that were written before the field existed.
            let mut links = accounts(tx, subject)?;
            links[0].acts = false;
            tx.put(LINKS, &subject, &links, None)?;
            Ok(())
        })
        .unwrap();
    assert!(f.in_game().is_err());
    f.auth
        .store
        .read(|tx| {
            assert!(!acts(tx, id)?);
            // Observing still finds the character.
            assert!(staff_allows(tx, subject, "maps.write")?);
            Ok(())
        })
        .unwrap();
}
