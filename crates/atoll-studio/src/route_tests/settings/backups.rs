//! Setting up backups with a key that this browser makes. The secret half may
//! reach the person's file or clipboard and nothing else.
use super::*;
use crate::integrations::settings::{about::key::tests::ALIVE, private::fixture};
use atoll_store::backup::{RecoveryKey, Repository};
use axum::http::HeaderValue;
use std::sync::{Arc, Mutex, PoisonError};

/// What the host does with the next call of one operation.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Fault {
    /// Never reaches the host.
    Refuse,
    /// Is carried out, and the answer is lost.
    LoseAnswer,
    /// Is refused as out of date, like a plan that expired or that a
    /// restarted host no longer knows.
    Stale,
}

/// Every request that reached the host, and faults for chosen applies. Keeps
/// cookies like a browser: a new one replaces the one of its request.
#[derive(Clone, Default)]
pub(super) struct Wire {
    seen: Arc<Mutex<Vec<u8>>>,
    addresses: Arc<Mutex<String>>,
    faults: Arc<Mutex<Vec<(&'static str, Fault)>>>,
    cookies: Arc<Mutex<Cookies>>,
}

/// The cookie of a client and the one that replaced it.
type Cookies = Vec<(HeaderValue, Option<HeaderValue>)>;

impl Wire {
    pub(super) fn contains(&self, text: &str) -> bool {
        let seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        seen.windows(text.len()).any(|part| part == text.as_bytes())
    }

    pub(super) fn address_contains(&self, text: &str) -> bool {
        self.addresses.lock().unwrap().contains(text)
    }

    pub(super) fn fail_next(&self, operation: &'static str, fault: Fault) {
        self.faults.lock().unwrap().push((operation, fault));
    }

    async fn pass(
        self,
        request: axum::extract::Request,
        next: axum::middleware::Next,
    ) -> axum::response::Response {
        use axum::{
            body,
            http::{StatusCode, header},
            response::IntoResponse,
        };
        let (mut parts, content) = request.into_parts();
        let content = body::to_bytes(content, 1 << 20).await.unwrap();
        let first = parts.headers.get(header::COOKIE).cloned();
        if let Some(first) = &first {
            let cookies = self.cookies.lock().unwrap();
            match cookies.iter().rev().find(|(sent, _)| sent == first) {
                Some((_, Some(latest))) => {
                    parts.headers.insert(header::COOKIE, latest.clone());
                }
                Some((_, None)) => {
                    parts.headers.remove(header::COOKIE);
                }
                None => {}
            }
            // A browser names its page with a sign-in as well.
            let page = format!("http://{}", parts.headers[header::HOST].to_str().unwrap());
            if parts.method == axum::http::Method::POST {
                let page = HeaderValue::from_str(&page).unwrap();
                parts.headers.entry(header::ORIGIN).or_insert(page);
            }
        }
        {
            let mut seen = self.seen.lock().unwrap();
            seen.extend_from_slice(parts.uri.to_string().as_bytes());
            self.addresses
                .lock()
                .unwrap()
                .push_str(&parts.uri.to_string());
            for (name, value) in &parts.headers {
                seen.extend_from_slice(name.as_str().as_bytes());
                seen.extend_from_slice(value.as_bytes());
            }
            seen.extend_from_slice(&content);
        }
        let apply =
            serde_json::from_slice::<Value>(&content).is_ok_and(|call| call["mode"] == "apply");
        let fault = apply
            .then(|| {
                let mut faults = self.faults.lock().unwrap();
                let index = faults
                    .iter()
                    .position(|(name, _)| parts.uri.path().ends_with(name))?;
                Some(faults.remove(index).1)
            })
            .flatten();
        if fault == Some(Fault::Refuse) {
            return StatusCode::BAD_GATEWAY.into_response();
        }
        if fault == Some(Fault::Stale) {
            let error = atoll_types::ApiError::new(atoll_types::ErrorCode::Conflict, "Plan again");
            let body = serde_json::to_string(&error).unwrap();
            return (StatusCode::CONFLICT, body).into_response();
        }
        let answer = next
            .run(axum::extract::Request::from_parts(parts, content.into()))
            .await;
        if fault == Some(Fault::LoseAnswer) {
            return StatusCode::BAD_GATEWAY.into_response();
        }
        if let (Some(first), Some(cookie)) = (first, answer.headers().get(header::SET_COOKIE)) {
            let cookie = cookie.to_str().unwrap().split(';').next().unwrap();
            // Signing out leaves an empty one, which a browser forgets.
            let latest = (!cookie.ends_with('=')).then(|| HeaderValue::from_str(cookie).unwrap());
            self.cookies.lock().unwrap().push((first, latest));
        }
        answer
    }
}

/// Like `serve_raw`, with a wire that can be read and cut.
pub(super) async fn watched(store: &Store) -> (Client, tokio::task::JoinHandle<()>, String, Wire) {
    let auth = Authenticator::new(store.clone());
    let password = OperationId::generate().to_string();
    auth.bootstrap("owner", "Owner", &password).unwrap();
    let token = auth.login("owner", &password, "fixture").unwrap().token;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let wire = Wire::default();
    let tap = wire.clone();
    let app = Api::new(atoll_auth::registry().unwrap(), store.clone())
        .with_origin(base.clone())
        .with_limits(Limits::default())
        .with_authenticator(auth)
        .router()
        .layer(axum::middleware::from_fn(move |request, next| {
            tap.clone().pass(request, next)
        }))
        .into_make_service_with_connect_info::<SocketAddr>();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = Client::new(&base).unwrap().cookie(token);
    (client, server, base, wire)
}

pub(super) fn mount(client: &Client, path: &str) -> VirtualDom {
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(path));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(client.clone());
    dom.rebuild_in_place();
    dom
}

fn next_is_possible(dom: &VirtualDom) -> bool {
    let html = dioxus::ssr::render(dom);
    let footer = html.rsplit_once("ui-panel-actions").unwrap().1;
    let next = footer
        .split("<button")
        .find(|b| b.contains(">Next<"))
        .unwrap();
    !next.split_once('>').unwrap().0.contains("disabled")
}

/// Choose a file with this content, as a person does in the browser's dialog.
fn pick(dom: &mut VirtualDom, id: &str, content: &str) {
    use dioxus_html::{
        PlatformEventData, SerializedFileData, SerializedFormData, SerializedFormObject,
        SerializedHtmlEventConverter, set_event_converter,
    };
    set_event_converter(Box::new(SerializedHtmlEventConverter));
    let target = control(dom, dom.base_scope().root_node(), id)
        .unwrap_or_else(|| panic!("missing file field {id}"));
    let file = SerializedFileData {
        path: "any.key".into(),
        size: content.len() as u64,
        last_modified: 0,
        content_type: None,
        contents: Some(content.to_owned().into()),
    };
    let data: Box<dyn Any> = Box::new(SerializedFormData::new(
        String::new(),
        vec![SerializedFormObject {
            key: id.into(),
            text: None,
            file: Some(file),
        }],
    ));
    let event = Event::new(Rc::new(PlatformEventData::new(data)) as Rc<dyn Any>, true);
    dom.runtime().handle_event("change", event, target);
    dom.render_immediate(&mut NoOpMutations);
}

struct Host {
    tmp: tempfile::TempDir,
    store: Store,
    owner: Client,
    server: tokio::task::JoinHandle<()>,
    wire: Wire,
    dom: VirtualDom,
}

impl Host {
    /// A host without backups, and the dialog that its address opens.
    async fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(tmp.path().join("control")).unwrap();
        let (owner, server, _, wire) = watched(&store).await;
        let id = sample_network(&owner, &store).await;
        fixture::TAKEN.take();
        let mut dom = mount(
            &owner,
            &format!("/settings/networks?network={id}&open=backups"),
        );
        settle(&mut dom, "the first step", |html| {
            html.contains("Where?") && html.contains("backup-folder")
        })
        .await;
        Self {
            tmp,
            store,
            owner,
            server,
            wire,
            dom,
        }
    }

    fn folder(&self, name: &str) -> std::path::PathBuf {
        self.tmp.path().canonicalize().unwrap().join(name)
    }

    fn html(&self) -> String {
        dioxus::ssr::render(&self.dom)
    }

    fn enter(&mut self, folder: &std::path::Path) {
        interact(
            &mut self.dom,
            "backup-folder",
            Some(folder.to_str().unwrap()),
        );
        press(&mut self.dom, "Next");
    }

    async fn sees(&mut self, text: &str) -> String {
        settle(&mut self.dom, text, |html| html.contains(text)).await
    }

    /// Wait until the host has answered about the folder.
    async fn idle(&mut self) {
        settle(&mut self.dom, "the answer about the folder", |html| {
            !html.contains("Checking")
        })
        .await;
    }

    async fn reach_the_key(&mut self, name: &str) {
        let folder = self.folder(name);
        self.enter(&folder);
        self.sees("Your recovery key").await;
    }

    /// Save the key, tick the box and walk to the last button.
    async fn reach_the_review(&mut self) -> (String, String) {
        interact(&mut self.dom, "recovery-save", None);
        interact(&mut self.dom, "recovery-found", Some("true"));
        let (_, text) = fixture::TAKEN.take().pop().unwrap();
        let mark = mark_of(&text);
        press(&mut self.dom, "Next");
        press(&mut self.dom, "Review settings");
        let html = self.sees("Start backups").await;
        assert!(html.contains(&format!("Only the recovery key {mark} opens the backups.")));
        (text, mark)
    }

    async fn configured(&self) -> Value {
        self.owner
            .read::<Value>("backup.status", &json!({}))
            .await
            .unwrap()
            .output["config"]
            .clone()
    }

    fn back_up(&self, folder: &std::path::Path) -> Repository {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert!(atoll_ops::backups::tick(&self.store, now).unwrap());
        Repository::open(folder).unwrap()
    }
}

fn mark_of(key: &str) -> String {
    let recipient = RecoveryKey::parse(key).unwrap().recipient().to_string();
    recipient.strip_prefix("atoll-recipient-v1-").unwrap()[..8].to_owned()
}

fn secret_of(key: &str) -> &str {
    let secret = key.trim().strip_prefix("atoll-recovery-v1-").unwrap();
    assert_eq!(secret.len(), 64);
    secret
}

// Fails without the fix: every visit to the second step made another key, and
// every file had the same name.
#[tokio::test]
async fn going_back_and_forth_hands_out_one_key_and_it_opens_the_backup() {
    let mut host = Host::new().await;
    host.enter(std::path::Path::new("backups"));
    assert!(
        host.html()
            .contains("Enter the full path, for example /mnt/backups/atoll.")
    );
    assert_eq!(ALIVE.get(), 0, "no key before a usable folder");
    host.reach_the_key("copies").await;
    assert_eq!(ALIVE.get(), 1);

    // Both the saved key and the box are needed.
    assert!(!next_is_possible(&host.dom));
    assert!(
        host.html()
            .contains("To go on, save or copy the key and tick the box.")
    );
    interact(&mut host.dom, "recovery-found", Some("true"));
    assert!(!next_is_possible(&host.dom));
    interact(&mut host.dom, "recovery-save", None);
    assert!(next_is_possible(&host.dom));
    let taken = fixture::TAKEN.take();
    let [(name, text)] = taken.as_slice() else {
        panic!("one key");
    };
    let mark = mark_of(text);
    assert_eq!(*name, format!("atoll-recovery-{mark}.key"));
    assert!(host.html().contains(&format!("Look for {name} in your")));
    let clean = |host: &Host| {
        let html = host.html();
        assert!(!html.contains(secret_of(text)) && !html.contains("atoll-recovery-v1-"));
    };
    clean(&host);

    // To the first step and back, before and after going on with the key.
    for on in [false, true] {
        if on {
            press(&mut host.dom, "Next");
            assert!(host.html().contains("Back up every"));
            assert_eq!(ALIVE.get(), 0, "only the public half goes on");
            press(&mut host.dom, "Back");
            assert!(
                host.html()
                    .contains(&format!("Your recovery key {mark} is saved."))
            );
        }
        press(&mut host.dom, "Back");
        press(&mut host.dom, "Next");
        host.sees("Your recovery key").await;
        assert!(next_is_possible(&host.dom), "the same key goes on");
        clean(&host);
    }
    press(&mut host.dom, "Next");
    press(&mut host.dom, "Review settings");
    let html = host.sees("Start backups").await;
    assert!(html.contains(&format!("Only the recovery key {mark} opens the backups.")));
    clean(&host);
    press(&mut host.dom, "Start backups");
    let html = settle(&mut host.dom, "saved backups", |html| {
        html.contains("Back up now") && !html.contains("Start backups")
    })
    .await;
    assert!(html.contains(&format!(
        "Only the recovery key {mark} opens these backups."
    )));
    clean(&host);
    assert!(fixture::TAKEN.take().is_empty(), "exactly one key");
    let key = RecoveryKey::parse(text).unwrap();
    let recipient = key.recipient().to_string();
    assert_eq!(host.configured().await["recipient"], json!(recipient));
    assert_eq!(
        mark,
        crate::integrations::settings::about::key::mark(&recipient)
    );

    // The host seals a real backup to exactly this key.
    let folder = host.folder("copies");
    let repository = host.back_up(&folder);
    let report = repository.verify_latest(Some(&key)).unwrap();
    assert!(report.problems.is_empty() && report.entries.is_some_and(|n| n > 0));
    let restored = host.tmp.path().join("restored");
    repository
        .restore_with_options(None, &key, &restored, false)
        .unwrap();
    assert!(restored.join("atoll.redb").exists());

    // The page tells the right file from others, and sends none of them.
    pick(&mut host.dom, "backup-key-file", text);
    host.sees("This key opens your backups.").await;
    let other = RecoveryKey::generate().unwrap();
    pick(&mut host.dom, "backup-key-file", &other.encode());
    let html = host.sees("This key belongs to other backups.").await;
    assert!(!html.contains("This key opens your backups."));
    pick(&mut host.dom, "backup-key-file", "shopping list");
    host.sees("This file isn’t a recovery key.").await;
    clean(&host);
    assert!(host.wire.contains(&recipient), "the tap works");
    assert!(!host.wire.contains(&other.recipient().to_string()));
    assert!(!host.wire.contains(secret_of(text)));
    assert!(!host.wire.contains(secret_of(&other.encode())));
    assert!(!host.wire.contains("atoll-recovery-v1-"));
    host.server.abort();
}

#[tokio::test]
async fn a_replaced_key_is_called_worthless_and_the_new_one_opens_the_backup() {
    let mut host = Host::new().await;
    host.reach_the_key("copies").await;
    interact(&mut host.dom, "recovery-save", None);
    assert!(!host.html().contains("This is a new key."));
    interact(&mut host.dom, "recovery-new", None);
    host.sees("The one you saved before opens nothing. Delete it.")
        .await;
    assert!(host.html().contains("This is a new key."));
    host.idle().await;
    assert!(!next_is_possible(&host.dom));
    interact(&mut host.dom, "recovery-copy", None);
    host.sees("Copied. Paste it into your password manager and call it Atoll recovery key")
        .await;
    let taken = fixture::TAKEN.take();
    assert_eq!(taken.len(), 2);
    assert_eq!(taken[1].0, "clipboard");
    let (old, new) = (&taken[0].1, &taken[1].1);
    assert!(
        host.html()
            .contains(&format!("Atoll recovery key {}.", mark_of(new)))
    );

    // The file of the first key doesn't pass the check, the second does and
    // ticks the box.
    pick(&mut host.dom, "recovery-file", old);
    host.sees("This key belongs to other backups.").await;
    assert!(!next_is_possible(&host.dom));
    pick(&mut host.dom, "recovery-file", new);
    host.sees("This key opens your backups.").await;
    assert!(next_is_possible(&host.dom));
    press(&mut host.dom, "Next");
    press(&mut host.dom, "Review settings");
    host.sees("Start backups").await;
    press(&mut host.dom, "Start backups");
    host.sees("Back up now").await;
    let folder = host.folder("copies");
    let repository = host.back_up(&folder);
    let opens = |text: &str| {
        let key = RecoveryKey::parse(text).unwrap();
        repository.verify_latest(Some(&key)).is_ok()
    };
    assert!(opens(new) && !opens(old));
    host.server.abort();
}

// Fails without the fix: "The machine did not answer", after the key was saved.
#[tokio::test]
async fn a_refused_folder_says_why_before_anybody_saves_a_key() {
    let mut host = Host::new().await;
    let full = host.folder("full");
    std::fs::create_dir_all(full.join("lost+found")).unwrap();
    host.enter(&full);
    let html = host.sees("This folder is not empty.").await;
    assert!(html.contains("Where?") && !html.contains("did not answer"));
    assert!(html.contains("aria-invalid=\"true\""));

    // A folder that holds backups already goes on with their key.
    let used = host.folder("used");
    let key = RecoveryKey::generate().unwrap();
    Repository::init(&used, &key.recipient()).unwrap();
    host.enter(&used);
    host.sees("This folder already holds backups.").await;
    assert_eq!(ALIVE.get(), 0);
    // Another folder starts with a new key after all.
    press(&mut host.dom, "Back");
    host.reach_the_key("elsewhere").await;
    assert!(host.html().contains("recovery-save"));
    press(&mut host.dom, "Back");
    host.enter(&used);
    host.sees("This folder already holds backups.").await;
    assert_eq!(ALIVE.get(), 0);
    let wrong = RecoveryKey::generate().unwrap();
    pick(&mut host.dom, "recovery-file", &wrong.encode());
    host.sees("This is the recovery key").await;
    press(&mut host.dom, "Next");
    host.sees("that another recovery key opens").await;
    let encoded = key.encode();
    pick(&mut host.dom, "recovery-file", &encoded);
    let mark = mark_of(&encoded);
    host.sees(&format!("This is the recovery key {mark}."))
        .await;
    press(&mut host.dom, "Next");
    host.sees("Back up every").await;
    press(&mut host.dom, "Review settings");
    host.sees("Start backups").await;
    press(&mut host.dom, "Start backups");
    host.sees("Back up now").await;
    assert_eq!(
        host.configured().await["recipient"],
        json!(key.recipient().to_string())
    );
    assert!(!host.wire.contains(secret_of(&encoded)));
    assert!(fixture::TAKEN.take().is_empty());
    host.server.abort();
}

// Fails without the fix: the page still said "Set up backups", and the dialog
// said that somebody else had changed the settings.
#[tokio::test]
async fn after_a_lost_answer_the_page_tells_which_key_is_in_force() {
    let mut host = Host::new().await;
    host.reach_the_key("copies").await;
    let (_, mark) = host.reach_the_review().await;
    host.wire.fail_next("backup.configure", Fault::LoseAnswer);
    press(&mut host.dom, "Start backups");
    host.sees("Couldn’t confirm the result").await;
    press(&mut host.dom, "Cancel");
    press(&mut host.dom, "Review settings");
    let html = host.sees("Backup settings changed").await;
    assert!(html.contains("maybe by your last try"));
    assert!(html.contains(&format!("Only the recovery key {mark} opens the backups.")));
    assert!(!html.contains("is not used"));
    press(&mut host.dom, "Cancel");
    press(&mut host.dom, "Cancel");
    assert!(
        host.html()
            .contains("may have started already. Keep every recovery key you saved")
    );
    // A new key now must not talk anybody into deleting the one in force.
    press(&mut host.dom, "Back");
    interact(&mut host.dom, "recovery-new", None);
    let html = host.sees("Keep the one you saved before").await;
    assert!(!html.contains("Delete it."));
    host.sees("that another recovery key opens").await;
    press(&mut host.dom, "Cancel");
    press(&mut host.dom, "Cancel");
    let html = settle(&mut host.dom, "the settings in force", |html| {
        html.contains("Back up now") && !html.contains("Review settings")
    })
    .await;
    assert!(html.contains(&format!(
        "Only the recovery key {mark} opens these backups."
    )));
    host.server.abort();
}

#[tokio::test]
async fn the_slower_of_two_owners_learns_that_the_saved_key_is_not_used() {
    let mut host = Host::new().await;
    host.reach_the_key("copies").await;
    interact(&mut host.dom, "recovery-save", None);
    interact(&mut host.dom, "recovery-found", Some("true"));
    let mine = mark_of(&fixture::TAKEN.take()[0].1);
    press(&mut host.dom, "Next");
    let first = RecoveryKey::generate().unwrap();
    let theirs = mark_of(&first.encode());
    let elsewhere = json!({
        "repository":host.folder("first"), "recipient":first.recipient().to_string()
    });
    change(&host.owner, "backup.configure", elsewhere).await;
    press(&mut host.dom, "Review settings");
    let html = host.sees("Backup settings changed").await;
    assert!(html.contains(&format!(
        "Only the recovery key {theirs} opens the backups."
    )));
    assert!(html.contains(&format!("The key {mine} is not used.")));
    host.server.abort();
}

#[tokio::test]
async fn a_browser_that_neither_saves_nor_copies_never_lets_the_setup_go_on() {
    let mut host = Host::new().await;
    host.reach_the_key("copies").await;
    fixture::REFUSED.set(true);
    interact(&mut host.dom, "recovery-found", Some("true"));
    interact(&mut host.dom, "recovery-save", None);
    assert!(host.html().contains("This browser didn’t save the file."));
    assert!(!next_is_possible(&host.dom));
    interact(&mut host.dom, "recovery-copy", None);
    host.sees("This browser didn’t allow copying.").await;
    assert!(!next_is_possible(&host.dom));
    fixture::REFUSED.set(false);
    // Nothing was taken, so nothing has to be asked.
    press(&mut host.dom, "Cancel");
    settle(&mut host.dom, "the closed dialog", |html| {
        !html.contains("Your recovery key") && html.contains("backup-settings")
    })
    .await;
    assert_eq!(ALIVE.get(), 0);
    host.server.abort();
}

#[tokio::test]
async fn no_secure_randomness_means_no_key_and_closing_asks_once_and_wipes_one() {
    let mut host = Host::new().await;
    fixture::BROKEN.set(true);
    host.reach_the_key("copies").await;
    let html = host.html();
    assert!(html.contains("couldn’t make a safe key") && !html.contains("recovery-save"));
    assert!(!next_is_possible(&host.dom));
    assert_eq!(ALIVE.get(), 0);
    fixture::BROKEN.set(false);
    press(&mut host.dom, "Try again");
    assert!(host.html().contains("recovery-save"));
    assert_eq!(ALIVE.get(), 1);
    host.idle().await;
    // Another key replaces the made one at once.
    interact(&mut host.dom, "recovery-own", None);
    assert_eq!(ALIVE.get(), 0);
    interact(&mut host.dom, "recovery-new", None);
    assert_eq!(ALIVE.get(), 1);
    assert!(!host.html().contains("Delete it."), "no key was taken");
    host.idle().await;
    interact(&mut host.dom, "recovery-save", None);
    press(&mut host.dom, "Cancel");
    assert!(
        host.html()
            .contains("Close this again to leave, and delete that key.")
    );
    assert_eq!(ALIVE.get(), 1);
    press(&mut host.dom, "Cancel");
    settle(&mut host.dom, "the closed dialog", |html| {
        !html.contains("Your recovery key") && html.contains("backup-settings")
    })
    .await;
    assert_eq!(ALIVE.get(), 0);
    // The address no longer asks for the dialog, but the button opens it.
    interact(&mut host.dom, "backup-settings", None);
    assert!(host.html().contains("Where?"));
    host.reach_the_key("copies").await;
    assert_eq!(ALIVE.get(), 1);
    // Leaving the page without closing the dialog wipes the key as well.
    let Host { dom, server, .. } = host;
    drop(dom);
    assert_eq!(ALIVE.get(), 0);
    server.abort();
}

// Fails without the fix: the folder was never asked about, and the person
// saved a key for a folder that the review then refused.
#[tokio::test]
async fn a_key_made_at_the_second_try_still_asks_about_the_folder() {
    let mut host = Host::new().await;
    let full = host.folder("full");
    std::fs::create_dir_all(full.join("lost+found")).unwrap();
    fixture::BROKEN.set(true);
    host.enter(&full);
    host.sees("couldn’t make a safe key").await;
    fixture::BROKEN.set(false);
    press(&mut host.dom, "Try again");
    host.sees("This folder is not empty.").await;
    host.server.abort();
}
