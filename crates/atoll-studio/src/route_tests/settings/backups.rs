//! Setting up backups with a key that this browser makes. The secret half may
//! reach the person's file or clipboard and nothing else.
use super::*;
use crate::integrations::settings::{about::key::tests::ALIVE, private::fixture};
use atoll_store::backup::{RecoveryKey, Repository};
use std::sync::{Arc, Mutex, PoisonError};

/// What the host does with the next call of one operation.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Fault {
    /// Never reaches the host.
    Refuse,
    /// Is carried out, and the answer is lost.
    LoseAnswer,
}

/// Every request that reached the host, and faults for chosen applies.
#[derive(Clone, Default)]
pub(super) struct Wire {
    seen: Arc<Mutex<Vec<u8>>>,
    addresses: Arc<Mutex<String>>,
    faults: Arc<Mutex<Vec<(&'static str, Fault)>>>,
}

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
        use axum::{body, http::StatusCode, response::IntoResponse};
        let (parts, content) = request.into_parts();
        let content = body::to_bytes(content, 1 << 20).await.unwrap();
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
        let answer = next
            .run(axum::extract::Request::from_parts(parts, content.into()))
            .await;
        if fault == Some(Fault::LoseAnswer) {
            return StatusCode::BAD_GATEWAY.into_response();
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

#[tokio::test]
async fn a_key_made_in_the_browser_opens_the_backup_and_never_leaves_for_the_host() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path().join("control")).unwrap();
    let (owner, server, _, wire) = watched(&store).await;
    let id = sample_network(&owner, &store).await;
    fixture::TAKEN.take();
    let mut dom = mount(
        &owner,
        &format!("/settings/networks?network={id}&open=backups"),
    );
    // The address opens the dialog by itself.
    settle(&mut dom, "the first step", |html| {
        html.contains("Where?") && html.contains("backup-folder")
    })
    .await;
    interact(&mut dom, "backup-folder", Some("backups"));
    press(&mut dom, "Next");
    assert!(
        dioxus::ssr::render(&dom).contains("Enter the full path, for example /mnt/backups/atoll.")
    );
    assert_eq!(ALIVE.get(), 0, "no key before its step");
    let folder = tmp.path().canonicalize().unwrap().join("copies");
    interact(&mut dom, "backup-folder", Some(folder.to_str().unwrap()));
    press(&mut dom, "Next");
    assert_eq!(ALIVE.get(), 1);

    // Both the saved key and the box are needed.
    assert!(!next_is_possible(&dom));
    interact(&mut dom, "recovery-found", Some("true"));
    assert!(!next_is_possible(&dom));
    interact(&mut dom, "recovery-save", None);
    assert!(next_is_possible(&dom));
    interact(&mut dom, "recovery-found", Some("false"));
    assert!(!next_is_possible(&dom));

    // Going back throws this key away. The next visit makes another one.
    press(&mut dom, "Back");
    assert_eq!(ALIVE.get(), 0);
    press(&mut dom, "Next");
    assert!(!next_is_possible(&dom));
    interact(&mut dom, "recovery-copy", None);
    settle(&mut dom, "the copied key", |html| {
        html.contains("Copied. Paste it into your password manager now.")
    })
    .await;
    interact(&mut dom, "recovery-found", Some("true"));
    let taken = fixture::TAKEN.take();
    assert_eq!(taken.len(), 2);
    assert_eq!(taken[0].0, "atoll-recovery.key");
    assert_eq!(taken[1].0, "clipboard");
    assert_ne!(taken[0].1, taken[1].1);
    let pages = |dom: &VirtualDom| {
        let html = dioxus::ssr::render(dom);
        for (_, text) in &taken {
            let secret = text.trim().strip_prefix("atoll-recovery-v1-").unwrap();
            assert_eq!(secret.len(), 64);
            assert!(!html.contains(secret), "the page shows the secret");
        }
        assert!(!html.contains("atoll-recovery-v1-"));
    };
    pages(&dom);
    press(&mut dom, "Next");
    assert_eq!(ALIVE.get(), 0, "only the public half goes on");
    pages(&dom);
    press(&mut dom, "Review settings");
    settle(&mut dom, "the review", |html| {
        html.contains("Start backups")
    })
    .await;
    pages(&dom);
    press(&mut dom, "Start backups");
    settle(&mut dom, "saved backups", |html| {
        html.contains("Back up now") && !html.contains("Where?")
    })
    .await;
    pages(&dom);

    // The host seals a real backup to the key that was copied last.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    change(&owner, "backup.create", json!({})).await;
    assert!(atoll_ops::backups::tick(&store, now).unwrap());
    let repository = Repository::open(&folder).unwrap();
    let key = RecoveryKey::parse(&taken[1].1).unwrap();
    let report = repository.verify_latest(Some(&key)).unwrap();
    assert!(report.problems.is_empty() && report.entries.is_some_and(|n| n > 0));
    let restored = tmp.path().join("restored");
    repository
        .restore_with_options(None, &key, &restored, false)
        .unwrap();
    assert!(restored.join("atoll.redb").exists());
    let unused = RecoveryKey::parse(&taken[0].1).unwrap();
    assert!(repository.verify_latest(Some(&unused)).is_err());

    assert!(wire.contains(&key.recipient().to_string()), "the tap works");
    assert!(!wire.contains(&unused.recipient().to_string()));
    for (_, text) in &taken {
        assert!(!wire.contains(text.trim().strip_prefix("atoll-recovery-v1-").unwrap()));
    }
    assert!(!wire.contains("atoll-recovery-v1-"));
    server.abort();
}

#[tokio::test]
async fn no_secure_randomness_means_no_key_and_closing_wipes_one() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path().join("control")).unwrap();
    let (owner, server) = serve(&store, Limits::default()).await;
    let id = sample_network(&owner, &store).await;
    fixture::TAKEN.take();
    let mut dom = mount(
        &owner,
        &format!("/settings/networks?network={id}&open=backups"),
    );
    settle(&mut dom, "the first step", |html| {
        html.contains("backup-folder")
    })
    .await;
    interact(&mut dom, "backup-folder", Some("/mnt/backups/atoll"));
    fixture::BROKEN.set(true);
    press(&mut dom, "Next");
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("couldn’t make a safe key") && !html.contains("recovery-save"));
    assert!(!next_is_possible(&dom));
    assert_eq!(ALIVE.get(), 0);
    fixture::BROKEN.set(false);
    press(&mut dom, "Try again");
    assert!(dioxus::ssr::render(&dom).contains("recovery-save"));
    assert_eq!(ALIVE.get(), 1);
    // Another key replaces the made one at once.
    interact(&mut dom, "recovery-own", None);
    assert_eq!(ALIVE.get(), 0);
    interact(&mut dom, "recovery-new", None);
    assert_eq!(ALIVE.get(), 1);
    press(&mut dom, "Cancel");
    settle(&mut dom, "the closed dialog", |html| {
        !html.contains("Your recovery key") && html.contains("backup-settings")
    })
    .await;
    assert_eq!(ALIVE.get(), 0);
    // The address no longer asks for the dialog, but the button opens it.
    interact(&mut dom, "backup-settings", None);
    assert!(dioxus::ssr::render(&dom).contains("Where?"));
    interact(&mut dom, "backup-folder", Some("/mnt/backups/atoll"));
    press(&mut dom, "Next");
    assert_eq!(ALIVE.get(), 1);
    // Leaving the page without closing the dialog wipes the key as well.
    drop(dom);
    assert_eq!(ALIVE.get(), 0);
    assert!(fixture::TAKEN.take().is_empty());
    server.abort();
}
