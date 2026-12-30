//! The unscoped installation client owns both the read and the review.
//! File paths and EULA choices live only in the open form.
use atoll_client::Client;
use atoll_types::OperationDescriptor;
use atoll_ui::{Button, ButtonVariant, Checkbox, Choice, RadioGroup, TextField, page::Waiting};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::json;

use super::{
    change::{Change, Save, refusal},
    kept::{RefreshNotice, use_kept},
    offers,
};
use crate::{instances::read, workspace::Session};

const GET: &str = "map.pictures.get";
pub(super) const CONFIGURE: &str = "map.pictures.configure";

pub(super) fn available(installation: &[OperationDescriptor]) -> bool {
    offers(installation, GET) && offers(installation, CONFIGURE)
}

#[derive(Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Source {
    Disabled,
    Local,
    Mojang,
}

impl Source {
    fn id(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Local => "local",
            Self::Mojang => "mojang",
        }
    }
}

#[derive(Clone, PartialEq, Deserialize)]
struct Settings {
    source: Source,
    version: String,
    generation: u64,
    automatic: bool,
    problem: Option<String>,
}

impl Settings {
    fn retry(&self) -> Change {
        Change {
            op: CONFIGURE,
            action: "Check again".into(),
            summary: "Check the selected source and try missing pictures again. Atoll will use the required game version.".into(),
            input: json!({"source":self.source.id(),"expected_generation":self.generation,"check_again":true}),
            destructive: false,
        }
    }

    fn summary(&self) -> &'static str {
        match self.source {
            Source::Disabled => "Off. Atoll uses its own block colors.",
            Source::Local if self.automatic => {
                "Atoll looks for Minecraft in the launcher’s usual folder."
            }
            Source::Local => "Atoll uses the Minecraft file you chose.",
            Source::Mojang => "Atoll gets the Minecraft client from Mojang.",
        }
    }
}

#[derive(Clone)]
struct Draft {
    source: Source,
    path: String,
    accepted: bool,
}

impl Draft {
    fn new(source: Source) -> Self {
        Self {
            source,
            path: String::new(),
            accepted: false,
        }
    }

    fn change(&self, current: &Settings) -> Option<Change> {
        let path = self.path.trim();
        let mut input = json!({"source":self.source.id(),"expected_generation":current.generation});
        let (action, summary) = match self.source {
            Source::Disabled if current.source == Source::Disabled => return None,
            Source::Disabled => (
                "Turn off real blocks",
                "Use Atoll’s block colors for map pictures on every network.",
            ),
            Source::Local if path.is_empty() => {
                if current.source == Source::Local && current.automatic && current.problem.is_none()
                {
                    return None;
                }
                (
                    "Find Minecraft",
                    "Look for Minecraft in the launcher’s usual folder on the computer running Atoll. Use its textures on every network.",
                )
            }
            Source::Local => {
                input["path"] = path.into();
                (
                    "Use this file",
                    "Use the Minecraft file you chose for map pictures on every network.",
                )
            }
            Source::Mojang if !self.accepted || current.source == Source::Mojang => return None,
            Source::Mojang => {
                input["accept_minecraft_eula"] = true.into();
                (
                    "Get them from Mojang",
                    "Accept the Minecraft EULA and let Atoll download the Minecraft client from Mojang for map pictures on every network.",
                )
            }
        };
        Some(Change {
            op: CONFIGURE,
            action: action.into(),
            summary: summary.into(),
            input,
            destructive: false,
        })
    }
}

#[component]
pub(super) fn Pictures(client: Signal<Client>) -> Element {
    let (mut data, since) =
        use_kept(move || async move { read::<Settings>(&client(), GET, &json!({})).await });
    let mut editing = use_signal(|| false);
    let mut retry = use_signal(|| None::<Change>);
    let session = use_context::<Session>();
    let status = data.read();
    rsx! {
        section { class: "settings-block ui-stack",
            h2 { "Real blocks in map pictures" }
            RefreshNotice { since }
            if since().is_some() {
                Button { label: "Try again", on_press: move |_| data.restart() }
            }
            match status.as_ref() {
                None => rsx! { Waiting { what: "Map picture settings" } },
                Some(Err(error)) => rsx! {
                    p { role: "alert", "Couldn’t load map picture settings. " {refusal(error)} }
                    Button { label: "Try again", on_press: move |_| data.restart() }
                },
                Some(Ok(settings)) => rsx! {
                    p { role: "status", {settings.summary()} }
                    if let Some(problem) = &settings.problem {
                        p { role: "alert", "{problem}" }
                    }
                    if editing() {
                        Editor {
                            key: "{settings.generation}", client, current: settings.clone(), stale: since().is_some(),
                            on_close: move |_| {
                                editing.set(false);
                                data.restart();
                            }
                        }
                    } else {
                        div { class:"ui-row",
                            Button { id: "map-pictures-edit", label: "Change block textures", disabled: since().is_some() || retry.read().is_some(),
                                on_press: move |_| editing.set(true) }
                            if settings.source != Source::Disabled {
                                Button { id: "map-pictures-retry", label: "Check again",
                                    disabled: since().is_some() || retry.read().is_some() || !session.connected(),
                                    on_press: {
                                        let change = settings.retry();
                                        move |_| retry.set(Some(change.clone()))
                                    }
                                }
                            }
                        }
                        if retry.read().is_some() {
                            Save { client, request:retry, on_saved:move |_| { retry.set(None); data.restart(); } }
                        }
                    }
                }
            }
        }
    }
}

fn fields(current: &Settings, mut draft: Signal<Draft>, review: bool) -> Element {
    let value = draft.read();
    rsx! {
        p { "This setting applies to every network. Only signed-in staff who can open a map can see its textures." }
        RadioGroup { id: "map-pictures-source", label: "Where should Atoll get the textures?",
            value: value.source.id(), disabled: review,
            options: vec![
                Choice::new("disabled", "Off"),
                Choice::new("local", "Minecraft on this computer"),
                Choice::new("mojang", "Get them from Mojang"),
            ],
            on_select: move |source: String| {
                let source = match source.as_str() {
                    "disabled" => Source::Disabled,
                    "local" => Source::Local,
                    "mojang" => Source::Mojang,
                    _ => return,
                };
                draft.set(Draft::new(source));
            }
        }
        if value.source == Source::Local {
            TextField { id: "map-pictures-path", label: "Minecraft Java Edition {current.version} JAR (optional)",
                value: value.path.clone(), disabled: review, autocomplete: "off", max_length: 4096,
                hint: "Enter the full path on the computer running Atoll. Leave it blank to search the launcher’s usual folder.".to_owned(),
                on_edit: move |path| draft.write().path = path }
        } else if value.source == Source::Mojang && current.source != Source::Mojang {
            p { "Atoll will download the Minecraft Java Edition {current.version} client. "
                a { href: "https://www.minecraft.net/eula", target: "_blank", rel: "noopener noreferrer", "Read the Minecraft EULA" }
            }
            Checkbox { id: "map-pictures-eula", label: "I accept the Minecraft EULA", required: true,
                checked: value.accepted, disabled: review, on_toggle: move |accepted| draft.write().accepted = accepted }
        }
    }
}

#[component]
fn Editor(
    client: Signal<Client>,
    current: Settings,
    stale: bool,
    on_close: EventHandler<()>,
) -> Element {
    let session = use_context::<Session>();
    let draft = use_signal(|| Draft::new(current.source));
    let mut request = use_signal(|| None::<Change>);
    let review = request.read().is_some();
    let change = draft.read().change(&current);
    let turning_off = draft.read().source == Source::Disabled;
    let can_review = !review && !stale && session.connected() && change.is_some();
    rsx! {
        {fields(&current, draft, review)}
        div { class: "ui-row",
            Button { id: "map-pictures-review", label: "Review change", variant: ButtonVariant::Primary,
                disabled: !can_review,
                on_press: move |_| {
                    if can_review && request.peek().is_none() {
                        request.set(change.clone());
                    }
                }
            }
            Button { label: "Cancel", disabled: review, on_press: on_close }
        }
        if review {
            Save { client, request, on_saved: move |_| {
                if turning_off {
                    session.memory.withdraw_pictures();
                }
                on_close.call(());
            } }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_again_keeps_the_saved_source_without_ticking_the_eula() {
        for source in [Source::Local, Source::Mojang] {
            let settings = saved(source);
            assert_eq!(
                settings.retry().input,
                json!({
                    "source":source.id(),"expected_generation":settings.generation,"check_again":true
                })
            );
        }
    }

    fn saved(source: Source) -> Settings {
        Settings {
            source,
            version: "test".into(),
            generation: 7,
            automatic: false,
            problem: None,
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn selecting_mojang_shows_the_agreement_without_checking_it() {
        fn download() -> Element {
            let draft = use_signal(|| Draft::new(Source::Mojang));
            fields(&saved(Source::Disabled), draft, false)
        }
        let mut dom = VirtualDom::new(download);
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        assert!(html.contains("https://www.minecraft.net/eula"));
        let checkbox = html
            .split('<')
            .find(|tag| tag.starts_with("input ") && tag.contains("id=\"map-pictures-eula\""))
            .unwrap();
        assert!(checkbox.contains("aria-checked=\"false\""));
        assert!(!checkbox.contains(" checked"));
    }

    #[test]
    fn downloading_needs_a_fresh_choice_and_never_takes_a_file_path() {
        let current = saved(Source::Disabled);
        let mut draft = Draft::new(Source::Mojang);
        assert!(draft.change(&current).is_none());
        draft.accepted = true;
        draft.path = "unused.jar".into();
        let proposal = draft.change(&current).unwrap();
        assert_eq!(proposal.op, CONFIGURE);
        assert_eq!(
            proposal.input,
            json!({
                "source": "mojang", "accept_minecraft_eula": true, "expected_generation": 7
            })
        );
        assert!(!Draft::new(Source::Mojang).accepted);
        let off = Draft::new(Source::Disabled);
        assert_eq!(
            off.change(&saved(Source::Mojang)).unwrap().input,
            json!({"source":"disabled","expected_generation":7})
        );
    }

    #[test]
    fn the_local_choice_sends_only_an_explicit_path_or_requests_discovery() {
        let current = saved(Source::Disabled);
        let mut draft = Draft::new(Source::Local);
        draft.path = "   ".into();
        assert_eq!(
            draft.change(&current).unwrap().input,
            json!({"source":"local","expected_generation":7})
        );
        draft.path = "  /srv/game/client.jar  ".into();
        let change = draft.change(&current).unwrap();
        assert_eq!(
            change.input,
            json!({"source":"local","expected_generation":7,"path":"/srv/game/client.jar"})
        );
        assert!(!change.summary.contains("client.jar"));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn only_installation_access_opens_the_picture_editor_from_a_network() {
        use crate::route_tests::{interact, member, ready, sample_network, serve_raw, settle};
        use dioxus_history::{History, MemoryHistory};
        use std::rc::Rc;

        let dir = tempfile::tempdir().unwrap();
        let store = atoll_store::Store::open(dir.path()).unwrap();
        let (owner, server, base, _) = serve_raw(&store, atoll_api::Limits::default()).await;
        let network = sample_network(&owner, &store).await;
        let builder = member(&owner, &store, &base, network, "builder").await;
        let mount = |client: Client| {
            let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(format!(
                "/settings?network={network}"
            )));
            let mut dom = VirtualDom::new(crate::App)
                .with_root_context(history)
                .with_root_context(client);
            dom.rebuild_in_place();
            dom
        };
        let mut dom = mount(builder);
        let html = settle(&mut dom, "the builder’s settings", |html| {
            html.contains("class=\"settings-index\"")
        })
        .await;
        assert!(!html.contains("Real blocks in map pictures"));
        drop(dom);
        let mut dom = mount(owner);
        let html = settle(&mut dom, "the installation’s picture settings", |html| {
            ready(html, "map-pictures-edit")
        })
        .await;
        assert!(html.contains("Off. Atoll uses its own block colors."));
        interact(&mut dom, "map-pictures-edit", None);
        let html = dioxus::ssr::render(&dom);
        assert!(html.contains("Minecraft on this computer"));
        assert!(html.contains("Get them from Mojang"));
        assert!(!html.contains("map-pictures-eula"));
        assert!(!ready(&html, "map-pictures-review"));
        server.abort();
    }
}
