//! A rollout requires two distinct, immutable versions. For Restart, publish
//! the current settings again, including any reviewed map selection, and use
//! the returned version in a separate, generation-safe rollout review.
use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode, NetworkId};
use atoll_ui::{
    Button, ButtonVariant, Choice, Modal, ModalKind, Scope, Select,
    page::{Trouble, Waiting},
};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{GroupInfo, Proposal, ReviewedChange, create::Template, failure, read};
use crate::{Route, control, workspace::Session};

#[derive(Clone, PartialEq)]
struct Versions {
    current: Value,
    alternatives: Vec<u64>,
    binding: Option<Value>,
}

async fn load(
    client: &Client,
    network: NetworkId,
    group: &GroupInfo,
    restart: bool,
) -> Result<Versions, ApiError> {
    let list =
        control::list::<Template>(client, "template.list", json!({"network_id":network})).await?;
    let missing = || ApiError::new(ErrorCode::NotFound, "The current version is missing.");
    let template = list
        .into_iter()
        .find(|t| t.id == group.template_id)
        .ok_or_else(missing)?;
    let current = template
        .revisions
        .get(&group.revision)
        .ok_or_else(missing)?
        .clone();
    let alternatives = template
        .revisions
        .iter()
        .rev()
        .filter(|(version, m)| {
            **version != group.revision
                && ["distro", "world", "capacity", "protocol"]
                    .iter()
                    .all(|key| current[*key] == m[*key])
        })
        .map(|(version, _)| *version)
        .collect();
    let binding = if restart && matches!(group.kind.as_deref(), Some("lobby" | "arena" | "dev")) {
        let input =
            json!({"network_id":network,"template_id":group.template_id,"revision":group.revision});
        match read::<Value>(client, "map.template.get", &input).await {
            Ok(binding) => Some(binding),
            Err(error) if error.code == ErrorCode::NotFound => None,
            Err(error) => return Err(error),
        }
    } else {
        None
    };
    Ok(Versions {
        current,
        alternatives,
        binding,
    })
}

fn propose(
    network: NetworkId,
    group: &GroupInfo,
    action: String,
    operation: &'static str,
    input: Value,
) -> Proposal {
    Proposal {
        title: action,
        operation,
        input,
        destructive: false,
        scope: Scope {
            network: network.to_string(),
            environment: group.environment.clone(),
            target: group.name.clone(),
        },
    }
}

fn duplicate(network: NetworkId, group: &GroupInfo, versions: &Versions) -> Proposal {
    let template =
        json!({"network_id":network,"template_id":group.template_id,"manifest":versions.current});
    let (operation, input) = match &versions.binding {
        Some(binding) => (
            "map.template.publish",
            json!({"template":template,"sources":binding["sources"],"roster":binding["roster"]}),
        ),
        None => ("template.publish", template),
    };
    propose(
        network,
        group,
        format!("Prepare to restart {}", group.name),
        operation,
        input,
    )
}

fn published(group: &GroupInfo, receipt: &Value) -> Option<u64> {
    let record = receipt.get("template").unwrap_or(receipt);
    if record["template_id"] != json!(group.template_id) {
        return None;
    }
    record["revision"].as_u64().filter(|n| *n > group.revision)
}

fn rollout(
    network: NetworkId,
    group: &GroupInfo,
    version: u64,
    restart: bool,
    writable: bool,
) -> Proposal {
    // Match the health gates used by the built-in game deployment workflow.
    let mut settings = json!({"canary":1,"batch":1,"limits":{
        "max_startup_seconds":60, "max_tick_ns":50_000_000, "max_rss_bytes":1_073_741_824u64, "min_tps_milli":15_000
    }});
    if writable {
        settings["migration"] = json!(if restart {
            "reversible"
        } else {
            "restore_required"
        });
    }
    let input = json!({"network_id":network,"group_id":group.id,"expected_revision":group.revision,"revision":version,"settings":settings});
    let action = if restart {
        format!("Restart {}", group.name)
    } else {
        format!("Put version {version} on {}", group.name)
    };
    propose(network, group, action, "group.rollout.begin", input)
}

#[component]
pub(super) fn VersionDialog(
    network: NetworkId,
    group: GroupInfo,
    restart: bool,
    connected: bool,
    on_cancel: EventHandler<()>,
    on_applied: EventHandler<()>,
) -> Element {
    let session = use_context::<Session>();
    let client = session.client;
    let original = use_hook(|| group.clone());
    let saved = original.clone();
    let mut data = use_resource(move || {
        let snapshot = saved.clone();
        async move { load(&client(), network, &snapshot, restart).await }
    });
    let mut selected = use_signal(|| None::<u64>);
    let mut ready = use_signal(|| false);
    let mut problem = use_signal(|| None::<String>);
    let title = if restart {
        format!("Restart {}", original.name)
    } else {
        format!("Put a new version on {}", original.name)
    };
    let snapshot = data.read();
    let changed = group.revision != original.revision || group.template_id != original.template_id;
    let versions = match snapshot.as_ref() {
        Some(Ok(versions)) => versions,
        other => {
            return rsx! {
                Modal { id:"server-version",title,on_dismiss:on_cancel,
                    if let Some(Err(error)) = other {
                        Trouble { title:"Couldn’t load the server settings",body:failure(error),on_retry:move |_|data.restart() }
                    } else { Waiting { what:"Versions" } }
                }
            };
        }
    };
    let version = selected().or_else(|| {
        (!restart)
            .then(|| versions.alternatives.first().copied())
            .flatten()
    });
    let writable = versions.current["world"] == "writable";
    if let Some(message) = problem().or_else(|| {
        changed.then(|| {
            "The server changed. Close this window and review the current version.".to_owned()
        })
    }) {
        return rsx! { Modal { id:"server-version-error", title,on_dismiss:on_cancel, p { role:"alert","{message}" } } };
    }
    if restart && version.is_none() {
        let proposal = duplicate(network, &original, versions);
        return rsx! {
            ReviewedChange { client, proposal, connected, on_close:on_cancel,
                sentences:vec![
                    format!("Atoll will save another version with the settings of version {}.",original.revision),
                    "The running server stays as it is until you confirm the restart in the next step.".into()
                ],
                on_result:move |receipt:Value| match published(&original,&receipt) {
                    Some(version) => { selected.set(Some(version)); ready.set(true); },
                    None => problem.set(Some("The settings were saved, but Atoll could not verify the new version. No restart was requested.".into())),
                }
            }
        };
    }
    if ready()
        && let Some(version) = version
    {
        let proposal = rollout(network, &original, version, restart, writable);
        let movement = if writable {
            "Atoll will save the world and restart each copy on its own machine. Players may have to reconnect."
        } else {
            "Atoll will move lobby players first and let active rounds finish before it stops each old copy."
        };
        return rsx! {
            ReviewedChange { client, proposal, connected, on_close:on_cancel,
                sentences:vec![format!("Atoll will move from version {} to {version}, one copy at a time.",original.revision), movement.into()],
                on_result:move |_| on_applied.call(())
            }
        };
    }
    rsx! {
        Modal { id:"server-version",title,kind:ModalKind::Form,on_dismiss:on_cancel,
            actions:rsx! {
                if version.is_some() {
                    Button { label:"What will happen",variant:ButtonVariant::Primary,on_press:move |_| ready.set(true) }
                }
            },
            if let Some(number) = version {
                p { "Version {original.revision} is in use. Only versions with the same seats and world settings are listed." }
                Select { id:"server-version-choice",label:"Use version",value:number.to_string(),
                    options:versions.alternatives.iter().map(|n|Choice::new(n.to_string(),format!("Version {n}"))).collect::<Vec<_>>(),
                    on_select:move |value:String| selected.set(value.parse().ok()) }
            } else {
                p { "No other compatible version is available. Publish one before changing this server." }
                Button { label:"Publish a version",shell_link:true,href:Route::operations(Some(network),"template.publish".into()).to_string() }
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use atoll_types::{GroupId, TemplateId};

    #[test]
    fn restart_preserves_map_and_rejects_another_publication_receipt() {
        let network = NetworkId::generate();
        let group = super::super::tests::group(GroupId::generate());
        let versions = Versions {
            current: json!({"world":"read_only"}),
            alternatives: vec![],
            binding: Some(json!({"sources":[{"selector":"frozen"}],"roster":{"players":10}})),
        };
        let request = duplicate(network, &group, &versions);
        assert_eq!(request.operation, "map.template.publish");
        assert_eq!(request.input["sources"][0]["selector"], "frozen");
        assert_eq!(request.input["roster"]["players"], 10);
        assert_eq!(request.input["template"]["manifest"], versions.current);
        assert_eq!(
            published(
                &group,
                &json!({"template_id":TemplateId::generate(),"revision":8})
            ),
            None
        );
        assert_eq!(
            published(
                &group,
                &json!({"template":{"template_id":group.template_id,"revision":8}})
            ),
            Some(8)
        );
        let change = rollout(network, &group, 8, true, false);
        assert_eq!(change.input["expected_revision"], group.revision);
        assert_eq!(change.input["revision"], 8);
        assert_eq!(change.input["settings"]["batch"], 1);
        assert_eq!(change.input["settings"]["canary"], 1);
        assert!(change.input["settings"]["migration"].is_null());
        let writer = rollout(network, &group, 9, false, true);
        assert_eq!(writer.input["settings"]["migration"], "restore_required");
    }
}
