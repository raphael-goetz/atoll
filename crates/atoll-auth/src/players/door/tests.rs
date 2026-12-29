use std::time::Duration;

use atoll_ops::{Call, Mode, Plan};
use atoll_store::{Store, WriteTransaction};
use atoll_types::{
    InstanceId, OperationId,
    players::{AccountLink, Destination, ExternalAccount, LinkId, Profile},
};

use super::*;
use crate::players::{LINKS, LoginAttempt, PlayerSession, privacy::PrivacyRegistry};

struct Bench {
    auth: Authenticator,
    store: Store,
    registry: Registry,
    /// The owner's Studio session.
    token: String,
    owner: AccountId,
    staff: Context,
    network: NetworkId,
    _dir: tempfile::TempDir,
}

impl Bench {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let auth = Authenticator::new(store.clone());
        let password = OperationId::generate().to_string();
        let owner = auth.bootstrap("owner", "Owner", &password).unwrap();
        let token = auth.login("owner", &password, "fixture").unwrap().token;
        let network = NetworkId::generate();
        let staff = auth.context(
            auth.authenticate(&token, PrincipalKind::Staff, Some(Scope::Network(network)))
                .unwrap(),
        );
        Self {
            registry: crate::registry().unwrap(),
            auth,
            store,
            token,
            owner,
            staff,
            network,
            _dir: dir,
        }
    }

    fn subject(&self, index: u8) -> Subject {
        Subject {
            network: self.network,
            player: format!("00000000-0000-4000-8000-{index:012}")
                .parse()
                .unwrap(),
        }
    }

    fn arrive(&self, index: u8, name: &str, arrival: Arrival) -> Result<PlayerSession, ApiError> {
        self.auth.player_login_attempt(
            self.subject(index),
            Profile {
                name: name.into(),
                skin: None,
            },
            Destination {
                proxy: InstanceId::generate(),
                backend: InstanceId::generate(),
                world: "lobby".into(),
            },
            LoginAttempt::issue(),
            arrival,
        )
    }

    fn login(&self, index: u8, name: &str) -> Result<PlayerSession, ApiError> {
        self.arrive(index, name, Arrival::New)
    }

    fn leave(&self, session: &PlayerSession) {
        self.auth
            .player_disconnect(session.subject(), session.session().epoch)
            .unwrap();
    }

    /// Link the owner's Studio account to a Minecraft account.
    fn link(&self, subject: Subject) {
        let link = AccountLink {
            account: ExternalAccount {
                provider: links::LOCAL_PROVIDER.into(),
                subject: self.owner.to_string(),
            },
            generation: LinkId::generate(),
            linked_at: Timestamp::now(),
            acts: true,
        };
        self.store
            .write(|tx| {
                tx.put(
                    STAFF_LINKS,
                    &self.owner,
                    &(subject, link.generation),
                    Some(0),
                )?;
                tx.put(LINKS, &subject, &vec![link.clone()], Some(0))?;
                Ok(())
            })
            .unwrap();
    }

    async fn read(&self, name: &str) -> Value {
        self.registry
            .dispatch(&self.staff.fresh(), name, Call::default())
            .await
            .unwrap()
    }

    async fn plan(&self, name: &str, input: Value) -> Result<Plan, ApiError> {
        let call = Call {
            input,
            mode: Mode::Plan,
            plan_id: None,
        };
        let plan = self
            .registry
            .dispatch(&self.staff.fresh(), name, call)
            .await?;
        Ok(serde_json::from_value(plan).unwrap())
    }

    async fn change(&self, name: &str, input: Value) -> Result<Value, ApiError> {
        self.change_as(&self.staff, name, input).await
    }

    /// Plan and apply. The caller confirms the plan as well as it can.
    async fn change_as(&self, who: &Context, name: &str, input: Value) -> Result<Value, ApiError> {
        let mut call = Call {
            input,
            mode: Mode::Plan,
            plan_id: None,
        };
        let plan = self
            .registry
            .dispatch(&who.fresh(), name, call.clone())
            .await?;
        let plan: Plan = serde_json::from_value(plan).unwrap();
        call.mode = Mode::Apply;
        call.plan_id = Some(plan.plan_id);
        let ctx = who.fresh().with_approval(&plan, &who.principal);
        self.registry.dispatch(&ctx, name, call).await
    }

    async fn set(&self, input: Value) {
        self.change("network.access.set", input).await.unwrap();
    }

    async fn invite(&self, names: &[&str]) -> Value {
        self.change("network.guest.add", json!({ "names": names }))
            .await
            .unwrap()
    }

    async fn names(&self) -> Vec<String> {
        self.read("network.guest.list").await["guests"]
            .as_array()
            .unwrap()
            .iter()
            .map(|guest| guest["name"].as_str().unwrap().to_owned())
            .collect()
    }

    fn refused(&self, index: u8, name: &str) -> bool {
        let first = self
            .auth
            .door_refusal(self.subject(index), name)
            .unwrap()
            .is_some();
        let login = self.login(index, name);
        assert_eq!(first, login.is_err(), "the two decisions differ for {name}");
        match login {
            Ok(session) => self.leave(&session),
            Err(error) => assert_eq!(error.code, ErrorCode::Forbidden),
        }
        first
    }
}

#[tokio::test]
async fn each_setting_lets_in_its_own_people_and_a_refused_one_leaves_no_trace() {
    let b = Bench::new();
    let team = b.login(1, "Boss").unwrap();
    b.leave(&team);
    // A link made in another network of the installation is the same person.
    b.link(Subject {
        network: NetworkId::generate(),
        ..b.subject(1)
    });
    b.invite(&["Friend"]).await;
    for (access, friend, stranger) in [
        ("everyone", false, false),
        ("invited", false, true),
        ("team", true, true),
    ] {
        b.set(json!({ "access": access })).await;
        assert!(!b.refused(1, "Boss"), "{access}");
        assert_eq!(b.refused(2, "friend"), friend, "{access}");
        // A new account every time, because everyone lets one of them in.
        let index = 10 + access.len() as u8;
        assert_eq!(b.refused(index, access), stranger, "{access}");
        let known = b
            .store
            .read(|tx| tx.get(PROFILES, &b.subject(index)))
            .unwrap();
        assert_eq!(known.is_none(), stranger, "{access}");
    }
    let audit = b
        .store
        .read(|tx| {
            let mut logins = 0;
            tx.visit(crate::audit::ROWS, |_, row| {
                logins += usize::from(row.value.operation == "player.login");
                Ok(())
            })?;
            Ok(logins)
        })
        .unwrap();
    assert_eq!(audit, 7, "only admitted people are in the audit log");
    // An account that loses its role is no longer the team.
    b.store
        .write(|tx| {
            let mut row = tx.get(crate::accounts::ACCOUNTS, &b.owner)?.unwrap();
            row.value.assignments.clear();
            tx.put(crate::accounts::ACCOUNTS, &b.owner, &row.value, None)?;
            Ok(())
        })
        .unwrap();
    assert!(b.refused(1, "Boss"));
}

#[tokio::test]
async fn an_invitation_belongs_to_the_first_account_and_survives_a_rename() {
    let b = Bench::new();
    let old = b.login(3, "Regular").unwrap();
    b.leave(&old);
    b.set(json!({"access": "invited"})).await;
    let receipt = b.invite(&["Newbie", "nEWBIE", "regular"]).await;
    assert_eq!(
        (&receipt["added"], &receipt["already"], &receipt["guests"]),
        (&json!(2), &json!(1), &json!(2))
    );
    // Somebody who took the name of a known person does not get their place.
    assert!(b.login(4, "Regular").is_err());

    // Two accounts can only have the same name one after the other, but both
    // answers of the account server can be on their way at once.
    let first = std::thread::scope(|scope| {
        let tries = [5, 6].map(|index| {
            let b = &b;
            scope.spawn(move || b.login(index, "Newbie").map(|session| (index, session)))
        });
        let mut admitted: Vec<_> = tries
            .into_iter()
            .filter_map(|result| result.join().unwrap().ok())
            .collect();
        assert_eq!(admitted.len(), 1);
        admitted.remove(0)
    });
    let (winner, session) = first;
    b.leave(&session);
    let loser = 11 - winner;

    // The friend renames. Somebody else takes the old name.
    assert!(!b.refused(winner, "Renamed"));
    assert!(b.refused(loser, "Newbie"));
    assert_eq!(b.names().await, ["Regular", "Renamed"]);
    assert_eq!(b.invite(&["renamed"]).await["already"], 1);

    b.change("network.guest.remove", json!({"name": "RENAMED"}))
        .await
        .unwrap();
    assert!(b.refused(winner, "Renamed"));
    let again = b
        .change("network.guest.remove", json!({"name": "Renamed"}))
        .await;
    assert_eq!(again.unwrap_err().code, ErrorCode::NotFound);
}

#[tokio::test]
async fn wrong_names_are_told_apart_and_the_list_has_an_end() {
    let b = Bench::new();
    let error = b
        .change(
            "network.guest.add",
            json!({"names": ["Good", "two words", "way_too_long_for_a_name"]}),
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message.contains("two words, way_too_long_for_a_name"));
    assert!(!error.message.contains("Good"));
    for names in [
        vec![],
        (0..=GUEST_BATCH)
            .map(|n| format!("p{n}"))
            .collect::<Vec<_>>(),
    ] {
        let result = b.plan("network.guest.add", json!({ "names": names })).await;
        assert_eq!(result.unwrap_err().code, ErrorCode::InvalidInput);
    }
    b.store
        .write(|tx| {
            for index in 1..GUEST_LIMIT {
                let name = format!("p{index}");
                let row = Invitation {
                    id: OperationId::generate(),
                    name: name.clone(),
                    invited_at: Timestamp::now(),
                };
                tx.put(INVITED, &(b.network, name), &row, Some(0))?;
            }
            Ok(())
        })
        .unwrap();
    let result = b
        .plan("network.guest.add", json!({"names": ["one", "two"]}))
        .await;
    assert_eq!(result.unwrap_err().code, ErrorCode::Conflict);
    assert_eq!(b.invite(&["one", "p1"]).await["guests"], 1000);
}

#[tokio::test]
async fn the_plan_counts_who_could_not_come_back_and_warns_the_person_who_closes() {
    let b = Bench::new();
    let guest = b.login(1, "Friend").unwrap();
    let stranger = b.login(2, "Stranger").unwrap();
    let hidden = b.login(3, "Hidden").unwrap();
    let hidden = b.auth.player_context(&hidden).unwrap().principal.id;
    b.change("social.hide", json!({"target": hidden, "hidden": true}))
        .await
        .unwrap();
    b.invite(&["Friend"]).await;

    let team = json!({"access": "team"});
    let plan = b.plan("network.access.set", team.clone()).await.unwrap();
    assert_eq!(plan.impact.changes["online_refused"], 2);
    assert_eq!(plan.impact.changes["you_can_join"], false);
    assert_eq!(plan.impact.warnings.len(), 1);
    let invited = json!({"access": "invited"});
    let plan = b.plan("network.access.set", invited).await.unwrap();
    assert_eq!(plan.impact.changes["online_refused"], 1);

    // Closing alone ends nobody's visit, also not on the way to another proxy.
    b.set(team).await;
    assert!(b.auth.door(b.network).unwrap().1.is_empty());
    assert!(b.arrive(2, "Stranger", Arrival::Continued).is_ok());

    b.set(json!({"access": "invited", "send_home": true})).await;
    let (door, home) = b.auth.door(b.network).unwrap();
    assert_eq!(door.access, Access::Invited);
    assert_eq!(home.len(), 2);
    assert!(!home.contains(&guest.session().epoch));
    assert!(
        !home.contains(&stranger.session().epoch),
        "a replaced visit"
    );
    assert!(b.auth.sent_home(b.subject(2)).unwrap().is_some());
    assert!(b.arrive(2, "Stranger", Arrival::Continued).is_err());
    // An invitation in the last moment lets them stay.
    b.invite(&["Stranger"]).await;
    assert_eq!(b.auth.door(b.network).unwrap().1.len(), 1);
    // So does a new setting.
    b.set(json!({"access": "everyone"})).await;
    assert!(b.auth.door(b.network).unwrap().1.is_empty());

    b.link(b.subject(1));
    let plan = b
        .plan("network.access.set", json!({"access": "team"}))
        .await;
    let plan = plan.unwrap();
    assert_eq!(plan.impact.changes["you_can_join"], true);
    assert!(plan.impact.warnings.is_empty());
}

/// Who may join is a permission. A script or an assistant can prepare a
/// change, and a person applies it.
#[tokio::test]
async fn a_token_cannot_open_the_network_or_let_somebody_in_on_its_own() {
    let b = Bench::new();
    b.set(json!({"access": "team"})).await;
    let everywhere = b.auth.context(
        b.auth
            .authenticate(&b.token, PrincipalKind::Staff, None)
            .unwrap(),
    );
    for kind in ["api", "agent"] {
        let expires = Timestamp::now().checked_add(Duration::from_secs(3600));
        let scope = Scope::Network(b.network);
        let input = json!({"kind": kind, "label": kind, "scope": scope,
            "capabilities": ["network.write"], "expires_at": expires});
        let issued = b.change_as(&everywhere, "token.create", input).await;
        let kind = match kind {
            "api" => PrincipalKind::Api,
            _ => PrincipalKind::Agent,
        };
        let secret = issued.unwrap()["token"].as_str().unwrap().to_owned();
        let token = b
            .auth
            .context(b.auth.authenticate(&secret, kind, Some(scope)).unwrap());
        for (name, input) in [
            (
                "network.access.set",
                json!({"access": "everyone", "send_home": false}),
            ),
            ("network.guest.add", json!({"names": ["Stranger"]})),
        ] {
            let error = b.change_as(&token, name, input).await.unwrap_err();
            assert_eq!(error.code, ErrorCode::Forbidden, "{name}");
            assert_eq!(error.message, "Staff approval required", "{name}");
        }
    }
    assert!(b.refused(2, "Stranger"));
}

/// Between two proxies a person has no visit that anybody could end.
#[tokio::test]
async fn nobody_escapes_being_sent_home_by_changing_proxies() {
    let b = Bench::new();
    let friend = b.login(1, "Friend").unwrap();
    let early = b.login(2, "Early").unwrap();
    let late = b.login(3, "Late").unwrap();
    b.invite(&["Friend"]).await;
    // One proxy reports the end of the visit before the change, one after it.
    b.leave(&friend);
    b.leave(&early);
    b.set(json!({"access": "invited", "send_home": true})).await;
    b.leave(&late);
    for (index, name) in [(2, "Early"), (3, "Late")] {
        assert!(b.auth.sent_home(b.subject(index)).unwrap().is_some());
        assert!(b.arrive(index, name, Arrival::Continued).is_err(), "{name}");
    }
    assert!(b.arrive(1, "Friend", Arrival::Continued).is_ok());

    // A change that sends nobody home takes it back.
    b.set(json!({"access": "invited"})).await;
    assert!(b.arrive(3, "Late", Arrival::Continued).is_ok());
}

#[tokio::test]
async fn a_hidden_guest_looks_as_if_they_never_joined() {
    let b = Bench::new();
    b.invite(&["Alpha", "Beta"]).await;
    let alpha = b.login(1, "Alpha").unwrap();
    let list = b.read("network.guest.list").await;
    assert_eq!(list["visits_shown"], true);
    assert_eq!(list["guests"][0]["online"], true);
    assert!(list["guests"][0]["joined_at"].is_string());
    assert_eq!(list["guests"][1]["joined_at"], Value::Null);
    let reference = b.auth.player_context(&alpha).unwrap().principal.id;
    // The new name of a hidden person would tell that they were here.
    b.leave(&alpha);
    let renamed = b.login(1, "Gamma").unwrap();
    b.change("social.hide", json!({"target": reference, "hidden": true}))
        .await
        .unwrap();
    let list = b.read("network.guest.list").await;
    let hidden = &list["guests"][0];
    assert_eq!(hidden["name"], "Alpha");
    assert_eq!(
        (&hidden["joined_at"], &hidden["online"]),
        (&Value::Null, &json!(false))
    );
    b.leave(&renamed);
    b.change("network.guest.remove", json!({"name": "alpha"}))
        .await
        .unwrap();
    assert_eq!(b.names().await, ["Beta"]);
}

#[tokio::test]
async fn an_erased_person_loses_the_place_and_no_name_is_in_a_record() {
    let b = Bench::new();
    b.set(json!({"access": "invited"})).await;
    b.invite(&["Visitor"]).await;
    let session = b.login(1, "Visitor").unwrap();
    let reference = b.auth.player_context(&session).unwrap().principal.id;
    let privacy = PrivacyRegistry::default();
    let now = Timestamp::now();
    b.store
        .read(|tx| {
            assert!(privacy.discover(tx, b.subject(1))?.contains(&GUESTS.name));
            let export = privacy.export(tx, b.subject(1), now)?;
            let row = &export[GUESTS.name];
            assert_eq!(row["name"], "Visitor");
            assert_eq!(row.as_object().unwrap().len(), 2);
            Ok(())
        })
        .unwrap();
    b.store
        .write(|tx| Ok(privacy.erase(tx, b.subject(1))?))
        .unwrap();
    assert!(b.names().await.is_empty());
    assert!(b.refused(1, "Visitor"));

    b.set(json!({"access": "everyone"})).await;
    let session = b.login(2, "Second").unwrap();
    let second = b.auth.player_context(&session).unwrap().principal.id;
    assert_ne!(second, reference);
    b.invite(&["Second"]).await;
    b.change("network.guest.remove", json!({"name": "Second"}))
        .await
        .unwrap();
    // The same digest as in every other record about this person.
    let target = resource_target(&[second]);
    let mut found = 0;
    b.store
        .read(|tx| {
            tx.visit(crate::audit::ROWS, |_, row| {
                let text = json!(row.value).to_string();
                assert!(
                    !text.contains("Second") && !text.contains("Visitor"),
                    "{text}"
                );
                found += usize::from(
                    row.value.operation.starts_with("network.guest.") && row.value.target == target,
                );
                Ok(())
            })
        })
        .unwrap();
    assert_eq!(found, 2);
}

#[tokio::test]
async fn a_closed_network_opens_by_itself_for_the_people_it_let_in_before() {
    let b = Bench::new();
    b.set(json!({"access": "invited", "message": "Ask in the club."}))
        .await;
    let at = Timestamp::now()
        .checked_add(Duration::from_millis(1500))
        .unwrap();
    b.set(json!({"access": "team", "reopens_at": at})).await;
    let view = b.read("network.access.get").await;
    assert_eq!(
        (&view["access"], &view["reopens_for"]),
        (&json!("team"), &json!("invited"))
    );
    let refusal = b.auth.door_refusal(b.subject(1), "Any").unwrap().unwrap();
    assert_eq!(refusal.door.reopens_at, Some(at));
    while Timestamp::now() < at {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let view = b.read("network.access.get").await;
    assert_eq!(view["access"], "invited");
    assert_eq!(view["message"], "Ask in the club.");
    let refusal = b.auth.door_refusal(b.subject(1), "Any").unwrap().unwrap();
    assert_eq!(refusal.door.access, Access::Invited);
}
