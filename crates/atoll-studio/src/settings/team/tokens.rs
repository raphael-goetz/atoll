//! Program credentials are issued once and cannot be read back. The
//! directory deliberately deserializes only non-secret fields.
use super::*;
use atoll_types::TokenId;
use atoll_ui::{Checkbox, TextField, TextKind};
use serde_json::Value;
use std::time::Duration;

#[derive(Clone, PartialEq, Deserialize)]
struct Token {
    id: TokenId,
    label: String,
    kind: String,
    capabilities: Vec<String>,
    scope: Option<Scope>,
    expires_at: Timestamp,
    revoked_at: Option<Timestamp>,
    last_used: Option<Timestamp>,
}

// Common limited grants only. Additional service credentials and custom
// grant combinations are available in the developer console.
const RIGHTS: &[(&str, &str)] = &[
    ("system.read", "Read installation status"),
    ("network.read", "Read networks and servers"),
    ("instance.logs", "Read server logs"),
    ("maps.read", "Read maps"),
    ("content.read", "Read content"),
    ("jobs.read", "Check jobs"),
    ("insights.read", "Read trends"),
];

fn describe(grant: &str) -> String {
    RIGHTS
        .iter()
        .find(|(key, _)| *key == grant)
        .map(|(_, label)| (*label).into())
        .unwrap_or_else(|| grant.replace(['.', '_'], " "))
}

fn kind(value: &str) -> &'static str {
    match value {
        "api" => "Program",
        "agent" => "Agent",
        "server" => "Server",
        "node" => "Machine",
        _ => "Program",
    }
}

fn input(
    label: &str,
    target: &str,
    rights: &[String],
    days: &str,
    now: Timestamp,
) -> Option<Value> {
    let scope = boundary(target)?;
    let days = days.parse::<u64>().ok()?;
    let label = label.trim();
    if label.is_empty()
        || label.len() > 128
        || label.contains(char::is_control)
        || rights.is_empty()
        || !rights
            .iter()
            .all(|v| RIGHTS.iter().any(|(key, _)| v == key))
        || days == 0
    {
        return None;
    }
    let expires_at = now.checked_add(Duration::from_secs(days.checked_mul(86_400)?))?;
    Some(
        json!({"label":label,"kind":"api","scope":scope,"capabilities":rights,"expires_at":expires_at}),
    )
}

#[component]
fn Issue(mut request: Signal<Option<Change>>, on_cancel: EventHandler<()>) -> Element {
    let session = use_context::<Session>();
    let mut label = use_signal(String::new);
    let mut days = use_signal(|| "30".to_owned());
    let mut rights = use_signal(Vec::<String>::new);
    let target = use_signal(String::new);
    let options = RIGHTS
        .iter()
        .copied()
        .filter(|(key, _)| {
            session
                .catalog
                .read()
                .iter()
                .any(|op| op.capability == *key)
        })
        .collect::<Vec<_>>();
    let create = input(
        &label(),
        &target(),
        &rights.read(),
        &days(),
        Timestamp::now(),
    );
    rsx! {
        div { class:"ui-stack",
            TextField {id:"program-label",label:"Program name",value:label(),required:true,on_edit:move |v|label.set(v)}
            Boundary { id:"program-where",value:target }
            fieldset {class:"settings-fields ui-stack",legend {"What it may do"}
                for (i,(key,description)) in options.into_iter().enumerate() {
                    Checkbox {id:"program-permission-{i}",label:description,checked:rights.read().iter().any(|g|g == key),
                        on_toggle:move |on| {
                            let mut list=rights.write();
                            list.retain(|v|v!=key);
                            if on {list.push(key.into());}
                        }}
                }
            }
            TextField {id:"program-days",label:"Expires after",unit:"days".to_owned(),value:days(),kind:TextKind::Number,
                required:true,hint:"Enter a whole number of days. Revoke the token sooner if access should stop.".to_owned(),
                on_edit:move |v|days.set(v)}
            p {role:"status","No token has been issued yet."}
            div {class:"ui-row",
                Button {id:"program-issue",label:"Create token",disabled:create.is_none() || !session.connected(),
                    on_press:move |_| if let Some(input)=create.clone() {
                        let Some(scope)=boundary(&target()) else {return;};
                        request.set(Some(Change { op:"token.create",action:"Issue program token".into(),
                            summary:format!("{} · {} · {} for {} days.",label().trim(),scope_name(&scope,session),
                                rights.read().iter().map(|g|describe(g)).collect::<Vec<_>>().join(", "), days()),
                            input, destructive:false }));
                    }}
                Button {label:"Cancel",on_press:on_cancel}
            }
        }
    }
}

#[component]
fn Entry(token: Token, mut request: Signal<Option<Change>>) -> Element {
    let session = use_context::<Session>();
    let active = token.revoked_at.is_none() && token.expires_at > Timestamp::now();
    let location = scope_name(&token.scope, session);
    let rights = token
        .capabilities
        .iter()
        .map(|g| describe(g))
        .collect::<Vec<_>>()
        .join(", ");
    let label = token.label.clone();
    let action = move |rotate: bool| {
        let verb = if rotate {
            "Replace token"
        } else {
            "Revoke token"
        };
        let op = if rotate {
            "token.rotate"
        } else {
            "token.revoke"
        };
        request.set(Some(Change {
            op,
            action: verb.into(),
            summary: format!("{label} will lose access with this token immediately."),
            input: json!({"token_id":token.id}),
            destructive: true,
        }));
    };
    let mut replace = action.clone();
    let mut revoke = action;
    rsx! {
        article {class:"settings-person ui-stack",
            strong {"{token.label}"}
            p { {kind(&token.kind)} " · {location}" }
            p {"{rights}"}
            p {
                if let Some(at)=token.revoked_at { "Revoked " Ago {at:at.to_string()} }
                else {
                    if active {"Expires "} else {"Expired "}
                    Ago {at:token.expires_at.to_string()}
                }
                if let Some(at)=token.last_used {" · Last used " Ago {at:at.to_string()}}
            }
            if active {
                Details {label:"Manage token",
                    div {class:"ui-row",
                        Button {label:"Replace token",disabled:!session.connected(),on_press:move |_|replace(true)}
                        Button {label:"Revoke token",variant:ButtonVariant::Destructive,disabled:!session.connected(),on_press:move |_|revoke(false)}
                    }
                }
            }
        }
    }
}

#[component]
pub(super) fn Programs(client: Signal<Client>) -> Element {
    let session = use_context::<Session>();
    let (mut list, since) =
        use_kept(
            move || async move { read::<Vec<Token>>(&client(), "token.list", &json!({})).await },
        );
    let mut adding = use_signal(|| false);
    let change = use_signal(|| None::<Change>);
    let mut issued = use_signal(|| None::<String>);
    let mut message = use_signal(String::new);
    let result = list.read();
    let issuing = change
        .read()
        .as_ref()
        .is_some_and(|c| c.op != "token.revoke");
    rsx! {
        section {class:"ui-stack",
            RefreshNotice { since }
            if since().is_some() { Button {label:"Try again",on_press:move |_|list.restart()} }
            p {"These are the tokens you issued. A program can use only the rights you give it until its token expires."}
            if let Some(token)=issued.read().as_ref() {
                p {role:"status","Save this token securely now. You can’t retrieve it after leaving this page."}
                code {class:"settings-credential", "{token}"}
                Button {id:"program-clear",label:"I saved it",on_press:move |_|issued.set(None)}
            } else if adding() {
                Issue {request:change,on_cancel:move |_|adding.set(false)}
            } else {
                div {class:"ui-row", Button {id:"program-create", label:"New program token",disabled:!session.connected(),on_press:move |_|adding.set(true)}}
            }
            if !message.read().is_empty(){p {role:"status","{message}"}}
            match result.as_ref() {
                Some(Ok(tokens))=>rsx!{
                    for token in tokens { Entry {key:"{token.id}",token:token.clone(),request:change} }
                },
                Some(Err(e))=>rsx!{
                    p {role:"alert",{failure(e)}}
                    Button {label:"Try again",on_press:move |_|list.restart()}
                },
                None=>rsx!{Waiting {what:"Program tokens"}},
            }
            if change.read().is_some(){
                Save {client,request:change,on_saved:move |output:Value|{
                    adding.set(false);
                    issued.set(output["token"].as_str().map(str::to_owned));
                    message.set(if !issuing {"The token was revoked."}
                        else if issued.peek().is_none() {"The token was issued, but the secret can’t be recovered. Replace it to get a new one."}
                        else {""}.into());
                    list.restart();
                }}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn credentials_have_an_explicit_scope_small_grant_set_and_future_expiry() {
        let now = Timestamp::now();
        let rights = vec!["maps.read".to_string()];
        let scope = NetworkId::generate();
        let request = input("Viewer", &scope.to_string(), &rights, "2", now).unwrap();
        assert_eq!(request["scope"], json!(Scope::Network(scope)));
        assert_eq!(
            request["expires_at"],
            json!(now.checked_add(Duration::from_secs(172800)))
        );
        assert!(input("Viewer", "", &rights, "2", now).is_none());
        assert!(input("Viewer", "all", &[], "2", now).is_none());
        assert!(input("Viewer", "all", &rights, "0", now).is_none());
        assert!(input("Viewer", "all", &rights, &u64::MAX.to_string(), now).is_none());
    }
}
