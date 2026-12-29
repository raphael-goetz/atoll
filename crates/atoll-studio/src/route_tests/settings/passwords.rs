//! Changing, choosing and replacing passwords against the real host.
use super::backups::{Fault, mount};
use super::invite::{account, copied, team};
use super::*;

/// Send the open password form the way Enter does.
fn submit(dom: &mut VirtualDom) {
    submit_form(dom, "password-form");
}

fn submit_form(dom: &mut VirtualDom, id: &str) {
    use dioxus_html::{
        PlatformEventData, SerializedFormData, SerializedHtmlEventConverter, set_event_converter,
    };
    set_event_converter(Box::new(SerializedHtmlEventConverter));
    let form = control(dom, dom.base_scope().root_node(), id).expect("a form");
    let data = PlatformEventData::new(Box::new(SerializedFormData::new(String::new(), vec![])));
    dom.runtime().handle_event(
        "submit",
        Event::new(Rc::new(data) as Rc<dyn Any>, true),
        form,
    );
    dom.render_immediate(&mut NoOpMutations);
}

fn secret() -> String {
    OperationId::generate().to_string()
}

/// Invite `handle` and sign in with the password from the invitation.
async fn invited(owner: &Client, store: &Store, base: &str, handle: &str) -> (Client, String) {
    let password = secret();
    let input = json!({"handle":handle,"display_name":handle,"password":password});
    let id = change(owner, "account.create", input).await;
    let role = json!({"account_id":id,"role":"viewer"});
    change(owner, "role.assign", role).await;
    (session(store, base, handle, &password), password)
}

fn session(store: &Store, base: &str, handle: &str, password: &str) -> Client {
    let token = Authenticator::new(store.clone())
        .login(handle, password, "fixture")
        .unwrap()
        .token;
    Client::new(base).unwrap().cookie(token)
}

#[tokio::test]
async fn an_invited_person_chooses_a_password_before_anything_else_opens() {
    let (_tmp, store, owner, server, base, wire, network) = team().await;
    let (lena, first) = invited(&owner, &store, &base, "lena").await;
    let mut dom = mount(&lena, &format!("/groups?network={network}"));
    let html = settle(&mut dom, "the choice", |html| {
        html.contains("Choose your own password")
    })
    .await;
    assert!(!html.contains("studio-account-trigger") && !html.contains("aria-label=\"Primary\""));

    // Studio was reloaded, so it no longer knows the first password.
    let own = secret();
    interact(&mut dom, "password-old", Some(&first));
    interact(&mut dom, "password-new", Some("short"));
    submit(&mut dom);
    assert!(dioxus::ssr::render(&dom).contains("Use at least 12 characters"));
    interact(&mut dom, "password-new", Some(&first));
    submit(&mut dom);
    assert!(dioxus::ssr::render(&dom).contains("is the same as the old one"));
    interact(&mut dom, "password-new", Some(&own));
    submit(&mut dom);
    settle(&mut dom, "the page from the address", |html| {
        html.contains("studio-account-trigger") && html.contains("harbor")
    })
    .await;
    assert!(!dioxus::ssr::render(&dom).contains("Choose your own password"));
    assert!(!wire.address_contains(&own));
    session(&store, &base, "lena", &own);
    let old = Authenticator::new(store.clone()).login("lena", &first, "fixture");
    assert!(old.is_err());
    server.abort();
}

#[tokio::test]
async fn an_invitation_for_one_network_opens_it_and_asks_for_no_id() {
    let (_tmp, store, owner, server, base, _, network) = team().await;
    let first = secret();
    let input = json!({"handle":"lena","display_name":"Lena","password":first});
    let id = change(&owner, "account.create", input).await;
    let role = json!({"account_id":id,"role":"viewer","scope":{"network":network}});
    change(&owner, "role.assign", role).await;

    // Another browser, which never signed in here before.
    let visitor = Client::new(&base).unwrap().cookie("none");
    let mut dom = mount(&visitor, &format!("/overview?network={network}"));
    settle(&mut dom, "the sign-in", |html| {
        html.contains("id=\"handle\"")
    })
    .await;
    interact(&mut dom, "handle", Some("lena"));
    interact(&mut dom, "password", Some(&first));
    submit_form(&mut dom, "sign-in-form");
    let html = settle(&mut dom, "the choice", |html| {
        html.contains("Choose your own password")
    })
    .await;
    // Typed a moment ago, so nobody types it twice.
    assert!(!html.contains("password-old"));
    let own = secret();
    interact(&mut dom, "password-new", Some(&own));
    submit(&mut dom);
    let html = settle(&mut dom, "the network", |html| {
        html.contains("studio-account-trigger") && html.contains("lagoon")
    })
    .await;
    assert!(!html.contains("Choose a network") && !html.contains("Enter a network ID"));
    session(&store, &base, "lena", &own);
    server.abort();
}

#[tokio::test]
async fn after_a_lost_answer_the_new_password_opens_the_page_again() {
    let (_tmp, store, owner, server, base, wire, network) = team().await;
    let (lena, first) = invited(&owner, &store, &base, "lena").await;
    let mut dom = mount(&lena, &format!("/groups?network={network}"));
    settle(&mut dom, "the choice", |html| {
        html.contains("Choose your own password")
    })
    .await;
    let own = secret();
    interact(&mut dom, "password-old", Some(&first));
    interact(&mut dom, "password-new", Some(&own));
    // The host carries the change out, and this browser never learns that its
    // session has a new secret.
    wire.fail_next("account.password.change", Fault::LoseAnswer);
    submit(&mut dom);
    settle(&mut dom, "the open outcome", |html| {
        html.contains("your password may have changed already")
    })
    .await;
    submit(&mut dom);
    let html = settle(&mut dom, "the sign-in", |html| {
        html.contains("id=\"handle\"")
    })
    .await;
    assert!(html.contains("Your password has probably changed. Sign in with the new one."));
    interact(&mut dom, "handle", Some("lena"));
    interact(&mut dom, "password", Some(&own));
    submit_form(&mut dom, "sign-in-form");
    settle(&mut dom, "the page from the address", |html| {
        html.contains("studio-account-trigger") && html.contains("harbor")
    })
    .await;
    server.abort();
}

#[tokio::test]
async fn the_account_menu_changes_the_password_and_keeps_this_session() {
    let (_tmp, store, owner, server, base, _, network) = team().await;
    let first = {
        let (_, password) = invited(&owner, &store, &base, "lena").await;
        Authenticator::new(store.clone())
            .reset_password("lena", &password)
            .unwrap();
        password
    };
    let auth = Authenticator::new(store.clone());
    let cookie = auth.login("lena", &first, "fixture").unwrap().token;
    let here = Client::new(&base).unwrap().cookie(&cookie);
    let elsewhere = session(&store, &base, "lena", &first);
    let mut dom = mount(&here, &format!("/groups?network={network}"));
    settle(&mut dom, "the account menu", |html| {
        html.contains("studio-account-trigger") && html.contains("harbor")
    })
    .await;
    interact(&mut dom, "studio-account-trigger", None);
    settle(&mut dom, "the menu", |html| {
        html.contains("Signed in as <strong>lena</strong>")
    })
    .await;
    interact(&mut dom, "studio-change-password", None);
    let html = settle(&mut dom, "the dialog", |html| html.contains("password-old")).await;
    assert!(html.contains("This signs you out everywhere else. You stay signed in here."));
    // The blue button stands beside Cancel, and Enter in a field presses it.
    let (body, footer) = html.rsplit_once("class=\"ui-panel-actions\"").unwrap();
    let save = footer.split("<button").nth(2).unwrap();
    assert!(footer.contains(">Cancel<") && !body.contains("password-save"));
    for part in [
        "id=\"password-save\"",
        "data-variant=\"game\"",
        "type=\"submit\"",
        "form=\"password-form\"",
    ] {
        assert!(save.contains(part), "{part} is not in {save}");
    }

    let own = secret();
    interact(&mut dom, "password-old", Some(&secret()));
    interact(&mut dom, "password-new", Some(&own));
    submit(&mut dom);
    settle(&mut dom, "the refusal", |html| {
        html.contains("The old password is not right.")
    })
    .await;
    interact(&mut dom, "password-old", Some(&first));
    submit(&mut dom);
    settle(&mut dom, "the confirmation", |html| {
        html.contains("Your password has changed.") && !html.contains("password-old")
    })
    .await;
    // The page stays, although everything that it had open ended.
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("studio-account-trigger") && html.contains("harbor"));
    assert!(here.discover_session().await.is_ok());
    assert!(elsewhere.discover_session().await.is_err());
    let copy = auth.authenticate(&cookie, atoll_ops::PrincipalKind::Staff, None);
    assert!(copy.is_err(), "a copied cookie is over");
    session(&store, &base, "lena", &own);
    server.abort();
}

#[tokio::test]
async fn home_stays_connected_after_an_own_password_change() {
    let (_tmp, store, owner, server, base, _, network) = team().await;
    // Without the right to read the history, Home lists what its stream brings.
    let keeper = json!({"name":"keeper","capabilities":["network.read","network.write"]});
    change(&owner, "role.create", keeper).await;
    member(&owner, &store, &base, network, "keeper").await;
    let first = secret();
    let auth = Authenticator::new(store.clone());
    auth.reset_password("keeper", &first).unwrap();
    let keeper = session(&store, &base, "keeper", &first);
    let groups = json!({"network_id":network});
    let groups = crate::control::list::<Value>(&owner, "group.list", groups).await;
    let template = groups.unwrap()[0]["template_id"].clone();
    let add = async |name: &str| {
        let input = json!({
            "network_id":network,"name":name,"environment":"preview","kind":"lobby",
            "template_id":template,"revision":1,"policy":{"fixed":{"replicas":0}}
        });
        let owner = owner.clone().with_scope(Scope::Network(network));
        change(&owner, "group.create", input).await;
    };
    let lines = |html: &str| html.matches("Someone added a server").count();
    let mut dom = mount(&keeper, &format!("/overview?network={network}"));
    add("before").await;
    settle(&mut dom, "a change before", |html| lines(html) == 1).await;
    interact(&mut dom, "studio-account-trigger", None);
    interact(&mut dom, "studio-change-password", None);
    interact(&mut dom, "password-old", Some(&first));
    interact(&mut dom, "password-new", Some(&secret()));
    submit(&mut dom);
    // The host ends what was opened with the session before.
    let connected = |html: &str| assert!(!html.contains("No connection"), "{html}");
    settle(&mut dom, "the confirmation", |html| {
        connected(html);
        html.contains("Your password has changed.")
    })
    .await;
    add("after").await;
    settle(&mut dom, "a change after", |html| {
        connected(html);
        lines(html) == 2
    })
    .await;
    server.abort();
}

#[tokio::test]
async fn a_new_password_is_made_reviewed_and_handed_over() {
    let (_tmp, store, owner, server, base, wire, network) = team().await;
    let (lena, first) = invited(&owner, &store, &base, "lena").await;
    let id = account(&owner, "lena").await.unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut dom = mount(&owner, &format!("/settings/team?network={network}"));
    settle(&mut dom, "the waiting person", |html| {
        html.contains("that works until")
    })
    .await;
    interact(&mut dom, &format!("access-{id}-trigger"), None);
    let html = settle(&mut dom, "the actions", |html| {
        html.contains("aria-label=\"New password\"")
    })
    .await;
    let item = html
        .split("<button")
        .find(|button| button.contains("aria-label=\"New password\""))
        .and_then(|button| button.split_once("id=\"")?.1.split_once('"'))
        .unwrap()
        .0;
    interact(&mut dom, item, None);
    let html = settle(&mut dom, "the review", |html| {
        html.contains("Make a new password")
    })
    .await;
    assert!(html.contains("lena is signed out everywhere."));
    assert!(!html.contains("made for programs"));
    wire.fail_next("account.password.reset", Fault::LoseAnswer);
    interact(&mut dom, "new-password-make", None);
    settle(&mut dom, "the open outcome", |html| {
        html.contains("The new password may work already.")
    })
    .await;
    interact(&mut dom, "new-password-make", None);
    settle(&mut dom, "the text to hand over", |html| {
        html.contains("Give them this")
    })
    .await;
    // The first attempt to leave warns that the password would be gone.
    press(&mut dom, "Cancel");
    assert!(dioxus::ssr::render(&dom).contains("You haven’t copied the text."));
    interact(&mut dom, "invite-copy", None);
    settle(&mut dom, "the copied text", |html| html.contains("Copied.")).await;
    let (text, password) = copied();
    assert!(text.contains("Sign-in name: lena") && text.contains("This one works until "));
    assert!(lena.discover_session().await.is_err(), "signed out");
    let auth = Authenticator::new(store.clone());
    assert!(auth.login("lena", &first, "fixture").is_err());
    assert!(auth.login("lena", &password, "fixture").is_ok());
    interact(&mut dom, "new-password-done", None);
    assert!(!dioxus::ssr::render(&dom).contains(&password));
    server.abort();
}

#[tokio::test]
async fn a_disabled_sign_in_comes_back_with_its_rights_and_a_new_password() {
    let (_tmp, store, owner, server, base, _, network) = team().await;
    let (_, first) = invited(&owner, &store, &base, "lena").await;
    let id = account(&owner, "lena").await.unwrap()["id"].clone();
    change(&owner, "account.disable", json!({"account_id":id})).await;
    let mut dom = mount(&owner, &format!("/settings/team?network={network}"));
    settle(&mut dom, "the disabled sign-in", |html| {
        html.contains("Disabled sign-ins") && html.contains("Enable sign-in")
    })
    .await;
    settle(&mut dom, "a connection", |html| {
        html.split("<button")
            .filter_map(|b| b.split_once('>'))
            .any(|(tag, rest)| rest.contains("Enable sign-in") && !tag.contains("disabled"))
    })
    .await;
    interact(&mut dom, &format!("enable-{}", id.as_str().unwrap()), None);
    settle(&mut dom, "the rights", |html| {
        html.contains("lena gets these rights back:")
            && html.contains("Viewer · checks network and server status in all networks.")
    })
    .await;
    interact(&mut dom, "new-password-make", None);
    settle(&mut dom, "the text to hand over", |html| {
        html.contains("lena can sign in again.")
    })
    .await;
    interact(&mut dom, "invite-copy", None);
    settle(&mut dom, "the copied text", |html| html.contains("Copied.")).await;
    let password = copied().1;
    let auth = Authenticator::new(store.clone());
    assert!(auth.login("lena", &first, "fixture").is_err());
    assert!(auth.login("lena", &password, "fixture").is_ok());
    assert_eq!(
        account(&owner, "lena").await.unwrap()["state"],
        json!("active")
    );
    server.abort();
}
