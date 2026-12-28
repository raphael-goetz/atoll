//! How players on other computers get in. Opening Atoll to them is a decision
//! made where it runs, so this section has a command to copy and no switch.
use atoll_types::OperationDescriptor;
use atoll_ui::page::{CopyField, Waiting};
use dioxus::prelude::*;

use super::super::offers;
use crate::{
    live::{Friends, JoinAddress},
    workspace::Session,
};

/// For people who may change the network. Everybody else gets neither the
/// addresses nor the commands from the server.
pub(super) fn available(catalog: &[OperationDescriptor]) -> bool {
    offers(catalog, "network.join") && catalog.iter().any(|op| op.capability == "network.write")
}

/// What the list of settings says about the current state.
pub(in crate::integrations::settings) fn state(join: &JoinAddress) -> &'static str {
    if join.open {
        "Other computers can join"
    } else {
        "Only this computer can join"
    }
}

#[component]
pub(super) fn LetFriendsJoin() -> Element {
    let session = use_context::<Session>();
    let live = session.live.read();
    rsx! {
        section { class: "ui-stack",
            h2 { "Let friends join" }
            match &live.join {
                None => rsx! { Waiting { what: "The address" } },
                Some(JoinAddress { friends: Some(friends), open, .. }) => rsx! {
                    Guide { friends: friends.clone(), open: *open }
                },
                Some(_) => rsx! {
                    p { "Players don’t join this network through this Atoll. Open the network they join here to see its address." }
                },
            }
        }
    }
}

fn forward(ports: &[u16]) -> String {
    let list = ports
        .iter()
        .map(u16::to_string)
        .collect::<Vec<_>>()
        .join(" and ");
    let what = if ports.len() == 1 { "port" } else { "ports" };
    format!("In your router, forward TCP {what} {list} to this computer.")
}

#[component]
fn Home(addresses: Vec<String>) -> Element {
    rsx! {
        for address in addresses.iter().cloned() {
            CopyField { key: "{address}", label: "Address at home", value: address }
        }
        if addresses.is_empty() {
            p { "Atoll found no home network on this computer. Connect it to your router and look here again." }
        }
    }
}

#[component]
fn Elsewhere(ports: Vec<u16>) -> Element {
    rsx! {
        p { {forward(&ports)} " Friends then join at your public address. Your router shows it." }
    }
}

#[component]
fn Guide(friends: Friends, open: bool) -> Element {
    let Friends {
        addresses,
        ports,
        open_command,
        close_command,
    } = friends;
    rsx! {
        if open {
            p { "Players on other computers can join. Studio itself stays where it was." }
            section { class: "settings-block ui-stack",
                h3 { "In your home network" }
                if !addresses.is_empty() {
                    p { if addresses.len() == 1 { "Friends join at this address." } else { "Friends join at one of these addresses." } }
                }
                Home { addresses }
                p { "In the lobby they type " code { "/play" } " to see your open games." }
            }
            section { class: "settings-block ui-stack",
                h3 { "From elsewhere" }
                Elsewhere { ports }
            }
            section { class: "settings-block ui-stack",
                h3 { "Close it again" }
                p { "Stop Atoll with Ctrl-C and start it with this command. Then only this computer can join." }
                CopyField { label: "Command to close", value: close_command }
            }
        } else {
            p { "Right now only this computer can join. Studio stays on this computer either way." }
            ol { class: "settings-steps",
                li {
                    p { "Stop Atoll with Ctrl-C and start it with this command." }
                    CopyField { label: "Command to open", value: open_command }
                }
                li {
                    p { "Friends in your home network then join here." }
                    Home { addresses }
                }
                li {
                    p { "For friends from elsewhere:" }
                    Elsewhere { ports }
                }
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    fn guide(addresses: &[&str], ports: &[u16], open: bool) -> String {
        let friends = Friends {
            addresses: addresses.iter().map(|a| a.to_string()).collect(),
            ports: ports.to_vec(),
            open_command: "atoll up --friends --data-dir '/srv/my worlds'".into(),
            close_command: "atoll up --data-dir '/srv/my worlds'".into(),
        };
        dioxus::ssr::render_element(rsx! { Guide { friends, open } })
    }

    #[test]
    fn a_closed_atoll_shows_the_command_the_home_address_and_both_ports() {
        let html = guide(&["192.168.1.20"], &[25565, 8081], false);
        for text in [
            "<ol",
            "atoll up --friends --data-dir",
            "<code>192.168.1.20</code>",
            "forward TCP ports 25565 and 8081 to this computer.",
            "only this computer can join",
        ] {
            assert!(html.contains(text), "{text} is missing: {html}");
        }
        // Nothing here changes who can join.
        assert!(!html.contains("role=\"switch\"") && !html.contains("Command to close"));
    }

    #[test]
    fn an_open_atoll_says_so_and_how_to_close_it() {
        let html = guide(&["192.168.1.20", "10.0.0.4"], &[25565], true);
        for text in [
            "Players on other computers can join.",
            "Friends join at one of these addresses.",
            "<code>10.0.0.4</code>",
            "forward TCP port 25565 to this computer.",
            "Command to close",
            "/play",
        ] {
            assert!(html.contains(text), "{text} is missing: {html}");
        }
        assert!(!html.contains("Command to open"));
        let none = guide(&[], &[25565], true);
        assert!(none.contains("found no home network"));
    }

    #[test]
    fn the_section_needs_the_right_to_change_the_network() {
        let op = |name: &str, capability: &str| -> OperationDescriptor {
            serde_json::from_value(serde_json::json!({
                "name":name, "version":1, "summary":"", "description":"",
                "capability":capability, "risk":"read", "idempotent":true,
                "supports_plan":false, "input_schema":{}, "output_schema":{}
            }))
            .unwrap()
        };
        let join = op("network.join", "network.read");
        assert!(!available(std::slice::from_ref(&join)));
        assert!(available(&[join, op("network.configure", "network.write")]));
    }
}
