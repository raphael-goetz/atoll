//! Inviting somebody against the real host, from the name to the sign-in.
use super::backups::{Fault, Wire, mount, watched};
use super::*;
use crate::integrations::settings::private::fixture;

/// A choice shows its title as text, so find the button around that text.
fn choose(dom: &mut VirtualDom, title: &str) {
    use dioxus::dioxus_core::TemplateNode;
    use dioxus_html::{
        PlatformEventData, SerializedHtmlEventConverter, SerializedMouseData, set_event_converter,
    };
    fn find(dom: &VirtualDom, node: &VNode, title: &str) -> Option<ElementId> {
        if matches!(
            node.template.roots,
            [TemplateNode::Element { tag: "button", .. }]
        ) && node
            .dynamic_nodes
            .iter()
            .any(|child| matches!(child, DynamicNode::Text(text) if text.value == title))
        {
            return node.mounted_root(0, dom);
        }
        node.dynamic_nodes
            .iter()
            .enumerate()
            .find_map(|(i, child)| match child {
                DynamicNode::Component(c) => {
                    find(dom, c.mounted_scope(i, node, dom)?.try_root_node()?, title)
                }
                DynamicNode::Fragment(rows) => rows.iter().find_map(|row| find(dom, row, title)),
                _ => None,
            })
    }
    set_event_converter(Box::new(SerializedHtmlEventConverter));
    let target = find(dom, dom.base_scope().root_node(), title)
        .unwrap_or_else(|| panic!("missing choice {title}"));
    let data = PlatformEventData::new(Box::<SerializedMouseData>::default());
    dom.runtime().handle_event(
        "click",
        Event::new(Rc::new(data) as Rc<dyn Any>, true),
        target,
    );
    dom.render_immediate(&mut NoOpMutations);
}

async fn accounts(owner: &Client) -> Vec<Value> {
    owner
        .read::<Vec<Value>>("account.list", &json!({}))
        .await
        .unwrap()
        .output
}

pub(super) async fn account(owner: &Client, handle: &str) -> Option<Value> {
    accounts(owner)
        .await
        .into_iter()
        .find(|a| a["handle"] == handle)
}

/// Open the dialog and walk to the review of `name` as a moderator.
async fn review(client: &Client, network: NetworkId, name: &str) -> VirtualDom {
    let mut dom = mount(client, &format!("/settings/team?network={network}"));
    settle(&mut dom, "the team", |html| {
        html.contains("team-invite") && html.contains("access-")
    })
    .await;
    // The roles arrive on their own.
    interact(&mut dom, "team-invite", None);
    interact(&mut dom, "invite-name", Some(name));
    press(&mut dom, "Next");
    settle(&mut dom, "the roles", |html| {
        html.contains("What may they do?") && html.contains("More roles")
    })
    .await;
    choose(&mut dom, "Moderator");
    press(&mut dom, "Next");
    settle(&mut dom, "the review", |html| {
        html.contains("Create the invitation") && html.contains("What will happen")
    })
    .await;
    dom
}

/// The password in the text that was copied.
pub(super) fn copied() -> (String, String) {
    let taken = fixture::TAKEN.take();
    let [(to, text)] = taken.as_slice() else {
        panic!("expected one copied invitation");
    };
    assert_eq!(to, "clipboard");
    let password = text.rsplit_once("Password: ").unwrap().1;
    let password = password.lines().next().unwrap().to_owned();
    (text.clone(), password)
}

fn signs_in(store: &Store, handle: &str, password: &str) -> bool {
    Authenticator::new(store.clone())
        .login(handle, password, "fixture")
        .is_ok()
}

pub(super) async fn team() -> (
    tempfile::TempDir,
    Store,
    Client,
    tokio::task::JoinHandle<()>,
    String,
    Wire,
    NetworkId,
) {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, base, wire) = watched(&store).await;
    let network = sample_network(&owner, &store).await;
    fixture::TAKEN.take();
    (tmp, store, owner, server, base, wire, network)
}

#[tokio::test]
async fn an_invitation_creates_the_sign_in_with_its_role_and_shows_the_password_once() {
    let (_tmp, store, owner, server, _, _, network) = team().await;
    let mut dom = review(&owner, network, "Lena Weiß").await;
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("Lena Weiß can sign in as lena.weiss."));
    assert!(html.contains("gets the role “Moderator” in lagoon."));
    assert!(html.contains("but not forever"));
    assert!(
        account(&owner, "lena.weiss").await.is_none(),
        "only planned"
    );
    press(&mut dom, "Create the invitation");
    let html = settle(&mut dom, "the invitation", |html| {
        html.contains("Lena Weiß is on the team.")
    })
    .await;
    assert!(html.contains("The password is shown only now"));
    assert!(html.contains("only on the computer that runs Atoll"));
    assert!(html.contains("translate=\"no\""));
    // Nothing is left to go back to or to cancel.
    assert!(!html.contains("title=\"Back\"") && !html.contains("title=\"Cancel\""));
    interact(&mut dom, "invite-copy", None);
    settle(&mut dom, "the copied invitation", |html| {
        html.contains("Copied.")
    })
    .await;
    let (text, password) = copied();
    // The role is for one network, so the address opens that one.
    let place = format!("/overview?network={network}\nSign-in name: lena.weiss");
    assert!(
        text.contains("Studio: http") && text.contains(&place),
        "{place}"
    );
    assert!(html.contains(&password));
    assert!(
        text.contains(
            "\nYou choose your own password when you first sign in. This one works until "
        )
    );
    assert!(signs_in(&store, "lena.weiss", &password));
    assert_eq!(
        account(&owner, "lena.weiss").await.unwrap()["assignments"],
        json!([{"role":"moderator","scope":{"network":network}}])
    );
    press(&mut dom, "Done");
    let html = settle(&mut dom, "the new member", |html| {
        html.contains("<strong>Lena Weiß</strong>") && !html.contains("Give them this")
    })
    .await;
    assert!(!html.contains(&password) && !html.contains("No rights yet"));
    // Lena signed in, but has not chosen a password yet.
    assert!(html.contains("Has a new password that works until "));
    server.abort();
}

#[tokio::test]
async fn a_taken_name_and_a_role_beyond_ones_own_rights_create_nothing() {
    let (_tmp, store, owner, server, base, _, network) = team().await;
    let mut dom = review(&owner, network, "Mika").await;
    // Somebody else takes the name while the review is open.
    let taken = json!({"handle":"mika","display_name":"Other","password":OperationId::generate().to_string()});
    change(&owner, "account.create", taken).await;
    press(&mut dom, "Create the invitation");
    settle(&mut dom, "the changed review", |html| {
        html.contains("Nothing was created")
    })
    .await;
    press(&mut dom, "Next");
    settle(&mut dom, "the taken name", |html| {
        html.contains("“mika” is taken. Choose another sign-in name.")
            && html.contains("invite-handle")
    })
    .await;
    assert_eq!(accounts(&owner).await.len(), 2);

    // An administrator of the installation may invite, but holds no right to
    // punish players and cannot hand it out.
    let password = OperationId::generate().to_string();
    let admin = change(
        &owner,
        "account.create",
        json!({"handle":"admin","display_name":"Admin","password":password}),
    )
    .await;
    change(
        &owner,
        "role.assign",
        json!({"account_id":admin,"role":"admin"}),
    )
    .await;
    let auth = Authenticator::new(store.clone());
    auth.reset_password("admin", &password).unwrap();
    let token = auth.login("admin", &password, "fixture").unwrap().token;
    let admin = Client::new(&base).unwrap().cookie(token);
    let mut dom = mount(&admin, &format!("/settings/team?network={network}"));
    settle(&mut dom, "the team", |html| {
        html.contains("team-invite") && html.contains("access-")
    })
    .await;
    interact(&mut dom, "team-invite", None);
    // A name that is in the list already is never suggested.
    interact(&mut dom, "invite-name", Some("Mika"));
    assert!(dioxus::ssr::render(&dom).contains("value=\"mika2\""));
    interact(&mut dom, "invite-handle", Some("mika"));
    press(&mut dom, "Next");
    assert!(dioxus::ssr::render(&dom).contains("Somebody already uses this sign-in name."));
    interact(&mut dom, "invite-handle", Some("mika2"));
    press(&mut dom, "Next");
    let html = settle(&mut dom, "the roles", |html| html.contains("More roles")).await;
    let cards = html.rsplit_once("What may they do?").unwrap().1;
    assert!(cards.contains("Ask an Owner") && cards.contains("Builder"));
    assert!(!cards.contains("Handles reports and appeals"));
    assert!(!cards.contains("Answers players who ask for help"));
    assert!(account(&owner, "mika2").await.is_none());
    // The dialog is still usable with a role that this person may give.
    choose(&mut dom, "Builder");
    press(&mut dom, "Next");
    settle(&mut dom, "the review", |html| {
        html.contains("Create the invitation")
    })
    .await;
    drop(dom);
    // The existing sign-in without a role has the same restricted picker.
    let helper = account(&owner, "mika").await.unwrap();
    let id = helper["id"].as_str().unwrap();
    let mut dom = mount(&admin, &format!("/settings/team?network={network}"));
    settle(&mut dom, "the unassigned account", |html| {
        html.contains(&format!("choose-role-{id}"))
    })
    .await;
    interact(&mut dom, &format!("choose-role-{id}"), None);
    interact(
        &mut dom,
        &format!("role-where-{id}"),
        Some(&network.to_string()),
    );
    let html = settle(&mut dom, "roles for this network", |html| {
        html.contains("Builder · edits maps")
    })
    .await;
    assert!(html.contains("Ask an Owner"));
    let (_, picker) = html.split_once(&format!("id=\"role-{id}\"")).unwrap();
    let (picker, _) = picker.split_once("</select>").unwrap();
    assert!(picker.contains("value=\"builder\""));
    for role in ["supporter", "moderator", "owner"] {
        assert!(!picker.contains(&format!("value=\"{role}\"")), "{role}");
    }
    server.abort();
}

#[tokio::test]
async fn a_failed_role_is_named_and_tried_again_without_a_second_account() {
    let (_tmp, store, owner, server, _, wire, network) = team().await;
    let mut dom = review(&owner, network, "Lena").await;
    wire.fail_next("account.create", Fault::LoseAnswer);
    wire.fail_next("role.assign", Fault::Refuse);
    press(&mut dom, "Create the invitation");
    settle(&mut dom, "the open outcome", |html| {
        html.contains("Trying again won’t create a second one.")
    })
    .await;
    press(&mut dom, "Try again");
    let html = settle(&mut dom, "the missing role", |html| {
        html.contains("Lena can sign in, but has no rights yet.")
    })
    .await;
    assert!(
        html.contains("id=\"invitation\""),
        "the password is not lost"
    );
    assert_eq!(
        account(&owner, "lena").await.unwrap()["assignments"],
        json!([])
    );
    // The first attempt to leave warns that the password would be gone.
    press(&mut dom, "Cancel");
    assert!(dioxus::ssr::render(&dom).contains("You haven’t copied the invitation."));
    // The answer to the second attempt is lost after the host carried it out.
    wire.fail_next("role.assign", Fault::LoseAnswer);
    press(&mut dom, "Try again");
    settle(&mut dom, "another failure", |html| {
        html.contains("no rights yet") && html.contains("title=\"Try again\"")
    })
    .await;
    press(&mut dom, "Try again");
    settle(&mut dom, "the finished invitation", |html| {
        html.contains("Lena is on the team.")
    })
    .await;
    assert_eq!(accounts(&owner).await.len(), 2);
    assert_eq!(
        account(&owner, "lena").await.unwrap()["assignments"],
        json!([{"role":"moderator","scope":{"network":network}}])
    );
    interact(&mut dom, "invite-copy", None);
    settle(&mut dom, "the copied invitation", |html| {
        html.contains("Copied.")
    })
    .await;
    let password = copied().1;
    assert!(signs_in(&store, "lena", &password));
    assert!(wire.contains(&password), "the tap works");
    assert!(!wire.address_contains(&password));
    server.abort();
}

#[tokio::test]
async fn somebody_without_rights_stands_in_the_list_with_a_button() {
    let (_tmp, _store, owner, server, _, wire, network) = team().await;
    let mut dom = review(&owner, network, "Lena").await;
    wire.fail_next("role.assign", Fault::Refuse);
    press(&mut dom, "Create the invitation");
    settle(&mut dom, "the missing role", |html| {
        html.contains("has no rights yet")
    })
    .await;
    press(&mut dom, "Cancel");
    press(&mut dom, "Cancel");
    settle(&mut dom, "the person in the list", |html| {
        html.contains("No rights yet.") && !html.contains("Give them this")
    })
    .await;
    assert_eq!(
        dioxus::ssr::render(&dom)
            .matches("Invited, the password works until ")
            .count(),
        1
    );
    let id = account(&owner, "lena").await.unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    interact(&mut dom, &format!("choose-role-{id}"), None);
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains(&format!("role-{id}")) && html.contains("Give role"));
    server.abort();
}

#[tokio::test]
async fn an_own_password_signs_in_and_is_never_shown_before_the_end() {
    let (_tmp, store, owner, server, _, _, network) = team().await;
    let mut dom = mount(&owner, &format!("/settings/team?network={network}"));
    settle(&mut dom, "the team", |html| {
        html.contains("team-invite") && html.contains("access-")
    })
    .await;
    interact(&mut dom, "team-invite", None);
    interact(&mut dom, "invite-name", Some("Noor"));
    interact(&mut dom, "invite-password", Some("short"));
    press(&mut dom, "Next");
    // At the field and beside the buttons, because "More options" may be closed.
    let html = dioxus::ssr::render(&dom);
    assert_eq!(html.matches("Use at least 12 characters").count(), 2);
    let own = OperationId::generate().to_string();
    interact(&mut dom, "invite-password", Some(&own));
    press(&mut dom, "Next");
    settle(&mut dom, "the roles", |html| html.contains("More roles")).await;
    press(&mut dom, "Next");
    assert!(dioxus::ssr::render(&dom).contains("Choose what this person may do."));
    choose(&mut dom, "Viewer");
    press(&mut dom, "Next");
    let html = settle(&mut dom, "the review", |html| {
        html.contains("the password you chose")
    })
    .await;
    assert!(!html.contains(&own));
    press(&mut dom, "Create the invitation");
    settle(&mut dom, "the invitation", |html| html.contains(&own)).await;
    assert!(signs_in(&store, "noor", &own));
    server.abort();
}

#[tokio::test]
async fn with_several_networks_the_dialog_asks_where_and_says_what_changes() {
    let (_tmp, _store, owner, server, _, _, network) = team().await;
    change(
        &owner,
        "network.create",
        json!({"name":"reef","budget":{"cpu_millis":1000,"memory_mib":1024}}),
    )
    .await;
    let mut dom = mount(&owner, &format!("/settings/team?network={network}"));
    settle(&mut dom, "the team", |html| {
        html.contains("team-invite") && html.contains("access-")
    })
    .await;
    interact(&mut dom, "team-invite", None);
    interact(&mut dom, "invite-name", Some("Noor"));
    press(&mut dom, "Next");
    let html = settle(&mut dom, "the roles", |html| {
        html.contains("More roles") && html.contains("invite-where")
    })
    .await;
    // The network on the screen is the default, and the team belongs to all.
    assert!(html.contains("maps and content. Doesn’t handle reports."));
    assert!(!html.contains("invites people"));
    choose(&mut dom, "Administrator");
    interact(&mut dom, "invite-where", Some(""));
    press(&mut dom, "Next");
    assert!(dioxus::ssr::render(&dom).contains("Choose where the role applies."));
    interact(&mut dom, "invite-where", Some("all"));
    let html = settle(&mut dom, "installation roles", |html| {
        html.contains("invites people and makes backups")
    })
    .await;
    assert!(!html.contains("Choose where the role applies."));
    press(&mut dom, "Next");
    settle(&mut dom, "the review", |html| {
        html.contains("gets the role “Administrator” in all networks.")
    })
    .await;
    server.abort();
}

#[tokio::test]
async fn the_sentences_about_roles_match_the_rights_of_the_host() {
    let (_tmp, _store, owner, server, _, _, network) = team().await;
    let roles = owner
        .read::<Vec<Value>>("role.list", &json!({}))
        .await
        .unwrap()
        .output;
    let has = |role: &str, right: &str| {
        roles.iter().find(|r| r["name"] == role).unwrap()["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c == right)
    };
    let operations = owner.discover().await.unwrap();
    // The right that an operation really asks for, so that a sentence about
    // what somebody can do follows the operation and not a name.
    let can = |role: &str, operation: &str| {
        let operation = operations
            .iter()
            .find(|o| o.name == operation)
            .unwrap_or_else(|| panic!("no operation {operation}"));
        has(role, &operation.capability)
    };
    // One line per card: what its sentence promises, and what it rules out.
    let cards: &[(&str, &[&str], &[&str])] = &[
        (
            "moderator",
            &[
                "moderation.appeal.list",
                "moderation.appeal.decide",
                "observe.start",
            ],
            &[],
        ),
        (
            "builder",
            &["map.create", "item.deliver"],
            &["account.create"],
        ),
        (
            "admin",
            &["account.create", "backup.create", "map.create"],
            &["moderation.appeal.list", "moderation.appeal.decide"],
        ),
        ("supporter", &["support.get"], &["moderation.appeal.list"]),
        ("viewer", &["network.list"], &["item.deliver", "map.create"]),
        ("developer", &["item.deliver"], &["account.create"]),
        ("duty.audit", &["audit.query"], &["item.deliver"]),
        ("duty.sanctions", &[], &["moderation.appeal.list"]),
        ("duty.social", &["social.inspect", "social.hide"], &[]),
        ("duty.privacy", &[], &["moderation.appeal.list"]),
    ];
    for (role, yes, no) in cards {
        for operation in *yes {
            assert!(can(role, operation), "{role} can’t {operation}");
        }
        for operation in *no {
            assert!(!can(role, operation), "{role} can {operation}");
        }
    }
    let rights: &[(&str, &[&str], &[&str])] = &[
        (
            "moderator",
            &["moderation.read", "moderation.chat", "moderation.sanction"],
            &["moderation.permanent"],
        ),
        (
            "builder",
            &["maps.write", "content.write"],
            &["content.publish", "maps.release"],
        ),
        (
            "admin",
            &[
                "network.write",
                "instance.console",
                "auth.admin",
                "backups.run",
            ],
            &["moderation.read", "moderation.sanction"],
        ),
        ("supporter", &["support.respond", "support.notes"], &[]),
        ("viewer", &[], &["network.write", "network.scale"]),
        (
            "developer",
            &["network.scale", "instance.files", "content.write"],
            &["content.publish", "instance.console"],
        ),
        ("duty.audit", &["audit.read"], &["network.write"]),
        (
            "duty.evidence",
            &["moderation.evidence"],
            &["moderation.sanction"],
        ),
        (
            "duty.sanctions",
            &["moderation.sanction"],
            &["moderation.permanent", "moderation.read"],
        ),
        ("duty.privacy", &["privacy.export", "privacy.erase"], &[]),
        ("duty.identity", &["players.identity"], &[]),
        ("duty.links", &["players.links"], &[]),
        ("duty.social", &["social.inspect", "social.moderate"], &[]),
    ];
    for (role, yes, no) in rights {
        for right in *yes {
            assert!(has(role, right), "{role} lacks {right}");
        }
        for right in *no {
            assert!(!has(role, right), "{role} has {right}");
        }
    }
    // Every built-in role is compared above or deliberately left out. Offer
    // "Player appeals" once an operation asks for its right.
    let left_out = ["owner", "integration.discord", "duty.appeals"];
    for role in roles.iter().filter_map(|r| r["name"].as_str()) {
        assert!(
            left_out.contains(&role) || rights.iter().any(|(name, ..)| *name == role),
            "{role} has a card that nothing checks"
        );
    }
    assert!(
        operations
            .iter()
            .all(|o| o.capability != "moderation.appeal")
    );

    let mut dom = mount(&owner, &format!("/settings/team?network={network}"));
    settle(&mut dom, "the team", |html| html.contains("access-")).await;
    interact(&mut dom, "team-invite", None);
    interact(&mut dom, "invite-name", Some("Noor"));
    press(&mut dom, "Next");
    let html = settle(&mut dom, "the roles", |html| html.contains("More roles")).await;
    let (first, more) = html.split_once("More roles").unwrap();
    let first = first.rsplit_once("What may they do?").unwrap().1;
    for title in ["Moderator", "Builder", "Administrator"] {
        assert!(first.contains(title), "{title}");
    }
    assert!(more.contains("Support") && more.contains("Viewer"));
    assert!(more.contains("can hide a player from others") && !html.contains("Player appeals"));
    // Every built-in role has its own words, and an owner is not offered.
    assert!(!html.contains("Made for this installation"));
    assert!(!first.contains(">Owner") && !html.contains("invite-where"));
    server.abort();
}

// Fails without the fix: "Done", and any way out after a refused copy, closed
// the dialog and lost the password without a word.
#[tokio::test]
async fn no_way_out_loses_the_password_without_asking_once() {
    let (_tmp, _store, owner, server, _, _, network) = team().await;
    let mut dom = review(&owner, network, "Lena").await;
    press(&mut dom, "Create the invitation");
    settle(&mut dom, "the invitation", |html| {
        html.contains("Lena is on the team.")
    })
    .await;
    fixture::REFUSED.set(true);
    interact(&mut dom, "invite-copy", None);
    settle(&mut dom, "the refused copy", |html| {
        html.contains("This browser didn’t allow copying.")
    })
    .await;
    fixture::REFUSED.set(false);
    press(&mut dom, "Done");
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("You haven’t copied the invitation.") && html.contains("invitation"));
    press(&mut dom, "Done");
    settle(&mut dom, "the closed dialog", |html| {
        !html.contains("Give them this") && html.contains("Invited, the password works until ")
    })
    .await;
    assert!(fixture::TAKEN.take().is_empty());
    server.abort();
}

// Fails without the fix: "Nothing was created", although the sign-in was there.
#[tokio::test]
async fn after_a_lost_answer_nobody_claims_that_nothing_was_created() {
    let (_tmp, _store, owner, server, _, wire, network) = team().await;
    let mut dom = review(&owner, network, "Lena").await;
    wire.fail_next("account.create", Fault::LoseAnswer);
    press(&mut dom, "Create the invitation");
    settle(&mut dom, "the open outcome", |html| {
        html.contains("The sign-in may exist already.")
    })
    .await;
    press(&mut dom, "Cancel");
    assert!(dioxus::ssr::render(&dom).contains("“Try again” finds out."));
    // The host restarted in between and no longer knows the request.
    wire.fail_next("account.create", Fault::Stale);
    press(&mut dom, "Try again");
    let html = settle(&mut dom, "the honest answer", |html| {
        html.contains("Atoll can’t tell whether “lena” comes from this invitation.")
    })
    .await;
    assert!(!html.contains("Nothing was created") && !html.contains("title=\"Back\""));
    press(&mut dom, "Close");
    settle(&mut dom, "the refreshed team", |html| {
        html.contains("No rights yet.") && !html.contains("What happened?")
    })
    .await;
    assert_eq!(accounts(&owner).await.len(), 2);
    server.abort();
}

// Fails without the fix: the person was told to reload, which would have lost
// the password.
#[tokio::test]
async fn a_role_that_waited_too_long_is_planned_again_at_once() {
    let (_tmp, _store, owner, server, _, wire, network) = team().await;
    let mut dom = review(&owner, network, "Lena").await;
    wire.fail_next("role.assign", Fault::Refuse);
    press(&mut dom, "Create the invitation");
    settle(&mut dom, "the missing role", |html| {
        html.contains("has no rights yet")
    })
    .await;
    wire.fail_next("role.assign", Fault::Stale);
    wire.fail_next("role.assign", Fault::Stale);
    press(&mut dom, "Try again");
    let html = settle(&mut dom, "the second conflict", |html| {
        html.contains("Don’t reload this page.")
    })
    .await;
    assert!(html.contains("id=\"invitation\"") && !html.contains("Reload and review"));
    wire.fail_next("role.assign", Fault::Refuse);
    press(&mut dom, "Try again");
    settle(&mut dom, "the kept plan", |html| {
        html.contains("did not answer") && html.contains("title=\"Try again\"")
    })
    .await;
    wire.fail_next("role.assign", Fault::Stale);
    press(&mut dom, "Try again");
    settle(&mut dom, "the finished invitation", |html| {
        html.contains("Lena is on the team.")
    })
    .await;
    server.abort();
}
