//! Drafts stay on the selected machine. Only the exact reviewed input is sent.

use atoll_ui::{Scope, TextField};
use serde_json::Value;

use super::*;

#[derive(Clone, PartialEq)]
pub(super) enum Edit {
    Network(Budget),
    Machine(Machine),
    Ports(Machine),
}

impl Edit {
    pub(super) fn operation(&self) -> &'static str {
        match self {
            Self::Network(_) => "network.resources.set",
            Self::Machine(_) => "node.resources.set",
            Self::Ports(_) => "node.ports.set",
        }
    }

    pub(super) fn key(&self) -> String {
        match self {
            Self::Network(n) => n.id.to_string(),
            Self::Machine(m) | Self::Ports(m) => format!("{}/{}", self.operation(), m.id),
        }
    }

    pub(super) fn current(&self, data: &Directory) -> bool {
        match self {
            Self::Network(n) => *n == data.network,
            Self::Machine(m) | Self::Ports(m) => data.machines.contains(m),
        }
    }

    fn title(&self) -> String {
        match self {
            Self::Network(n) => format!("Network limits for {}", n.name),
            Self::Machine(m) => format!("Limits for {}", m.name),
            Self::Ports(m) => format!("Ports for {}", m.name),
        }
    }

    fn proposal(&self, network: NetworkId, draft: &Draft) -> Option<Proposal> {
        let (input, scope, title) = match self {
            Self::Network(n) => {
                let (budget, headroom) = draft.limits()?;
                if n.id != network || (budget, headroom) == (n.budget, n.headroom) {
                    return None;
                }
                (
                    json!({"network_id": network, "budget": budget, "headroom": headroom}),
                    Scope {
                        network: network.to_string(),
                        environment: "All environments".into(),
                        target: n.name.clone(),
                    },
                    format!("Change network limits for {}", n.name),
                )
            }
            Self::Machine(m) => {
                let (capacity, headroom) = draft.limits()?;
                if (capacity, headroom) == (m.capacity, m.headroom) {
                    return None;
                }
                (
                    json!({"network_id": network, "node_id": m.id, "capacity": capacity, "headroom": headroom}),
                    machine_scope(network, m),
                    format!("Change limits for {}", m.name),
                )
            }
            Self::Ports(m) => {
                let ports = parse_ports(&draft.ports)?;
                if ports == m.ports {
                    return None;
                }
                (
                    json!({"network_id": network, "node_id": m.id, "ports": ports}),
                    machine_scope(network, m),
                    format!("Change ports for {}", m.name),
                )
            }
        };
        Some(Proposal {
            title,
            operation: self.operation(),
            input,
            scope,
            destructive: false,
        })
    }
}

fn machine_scope(network: NetworkId, machine: &Machine) -> Scope {
    Scope {
        network: network.to_string(),
        environment: machine
            .environment
            .as_deref()
            .map(crate::words::environment)
            .unwrap_or("All environments")
            .into(),
        target: machine.name.clone(),
    }
}

pub(super) fn cordon(network: NetworkId, machine: &Machine) -> Proposal {
    let title = if machine.cordoned {
        format!("Allow new servers on {}", machine.name)
    } else {
        format!("Put no new servers on {}", machine.name)
    };
    Proposal {
        title,
        operation: "node.cordon",
        input: json!({"network_id":network,"node_id":machine.id,"cordoned":!machine.cordoned}),
        scope: machine_scope(network, machine),
        destructive: !machine.cordoned,
    }
}

// One port or inclusive interval per comma. Reject the entire draft rather
// than silently dropping a malformed range from a replacement list.
fn parse_ports(input: &str) -> Option<Vec<Ports>> {
    let mut ranges = Vec::new();
    for piece in input.split(',') {
        let (start, end) = piece.split_once('-').unwrap_or((piece, piece));
        let first = start.trim().parse::<u16>().ok()?;
        let last = end.trim().parse::<u16>().ok()?;
        if first == 0 || last < first {
            return None;
        }
        ranges.push(Ports { first, last });
    }
    ranges.sort_by_key(|r| r.first);
    ranges
        .windows(2)
        .all(|p| p[0].last < p[1].first)
        .then_some(ranges)
}

// Use decimal cores in Studio and keep exact thousandths on the wire.
fn millis(text: &str) -> Option<u32> {
    let text = text.trim();
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    if (whole.is_empty() && fraction.is_empty())
        || fraction.len() > 3
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    format!("{whole}{fraction:0<3}").parse().ok()
}

#[derive(Clone, Default)]
struct Draft {
    cpu: String,
    memory: String,
    kept_cpu: String,
    kept_memory: String,
    ports: String,
}

impl Draft {
    fn new(edit: &Edit) -> Self {
        let (total, kept) = match edit {
            Edit::Network(n) => (n.budget, n.headroom),
            Edit::Machine(m) => (m.capacity, m.headroom),
            Edit::Ports(m) => {
                return Self {
                    ports: port_text(&m.ports),
                    ..Self::default()
                };
            }
        };
        Self {
            cpu: cores(total.cpu_millis),
            memory: total.memory_mib.to_string(),
            kept_cpu: cores(kept.cpu_millis),
            kept_memory: kept.memory_mib.to_string(),
            ports: String::new(),
        }
    }

    fn limits(&self) -> Option<(Resources, Resources)> {
        let total = Resources {
            cpu_millis: millis(&self.cpu)?,
            memory_mib: self.memory.trim().parse().ok()?,
        };
        let kept = Resources {
            cpu_millis: millis(&self.kept_cpu)?,
            memory_mib: self.kept_memory.trim().parse().ok()?,
        };
        (total.cpu_millis > kept.cpu_millis && total.memory_mib > kept.memory_mib)
            .then_some((total, kept))
    }
}

#[component]
pub(super) fn Editor(
    network: NetworkId,
    request: Edit,
    current: bool,
    connected: bool,
    on_review: EventHandler<Proposal>,
    on_close: EventHandler<()>,
) -> Element {
    let mut draft = use_signal(|| Draft::new(&request));
    let values = draft();
    let proposal = request
        .proposal(network, &values)
        .filter(|_| current && connected);
    rsx! {
        SidePanel { title: request.title(), on_close,
            div { class: "ui-stack",
                if matches!(request, Edit::Ports(_)) {
                    p { "Enter every port the machine may use. Keep the ports of running servers and servers being replaced." }
                    TextField { label: "Game ports", id: "machine-port-ranges", value: values.ports.clone(), autofocus: true,
                        hint: "Separate ports and ranges with commas, for example 25600, 25610-25620.",
                        error: parse_ports(&values.ports).is_none().then(|| "Use ports from 1 to 65535 without overlaps.".to_owned()),
                        on_edit: move |v| draft.write().ports = v }
                } else {
                    p { "These limits tell Atoll how many servers fit. They include the share kept for other work." }
                    TextField { label: "Processor limit", id: "machine-cpu", unit: "cores", value: values.cpu.clone(), autofocus: true,
                        hint: "Use up to three decimal places, for example 2.5.",
                        error: millis(&values.cpu).is_none_or(|v| v == 0).then(|| "Enter a positive number of cores.".to_owned()),
                        on_edit: move |v| draft.write().cpu = v }
                    TextField { label: "Memory limit", id: "machine-memory", unit: "MiB", value: values.memory.clone(),
                        error: (!values.memory.trim().parse::<u32>().is_ok_and(|v| v > 0)).then(|| "Enter a positive whole number of MiB.".to_owned()),
                        hint: "1,024 MiB is 1 GiB.", on_edit: move |v| draft.write().memory = v }
                    TextField { label: "Processor kept for other work", id: "machine-kept-cpu", unit: "cores",
                        error: millis(&values.kept_cpu).is_none().then(|| "Enter zero or more cores.".to_owned()),
                        value: values.kept_cpu.clone(), on_edit: move |v| draft.write().kept_cpu = v }
                    TextField { label: "Memory kept for other work", id: "machine-kept-memory", unit: "MiB",
                        error: values.kept_memory.trim().parse::<u32>().is_err().then(|| "Enter a whole number of MiB, or zero.".to_owned()),
                        value: values.kept_memory.clone(), on_edit: move |v| draft.write().kept_memory = v }
                    if let Some((total, kept)) = values.limits() {
                        p { role: "status", "Atoll may use {total.after(kept).allowance()} for servers." }
                    } else {
                        p { role: "alert", "Enter cores and whole MiB. Keep less than each limit so servers have room to run." }
                    }
                    p { class: "machine-note", "Changing a limit on an all-in-one installation turns off automatic sizing." }
                }
                if !current {
                    p { role: "alert", "The saved settings changed. Close this panel and reopen it to see them." }
                } else if !connected {
                    p { role: "status", "Reconnect before reviewing these changes." }
                }
                div { class: "ui-row",
                    Button { label: "Review changes", id: "machine-review", disabled: proposal.is_none(),
                        on_press: move |_| if let Some(p) = proposal.clone() { on_review.call(p) } }
                    Button { label: "Cancel", variant: ButtonVariant::Link, on_press: on_close }
                }
            }
        }
    }
}

/// Explain only the before and after values the controller has bound to the
/// plan. The saved settings can change while a person has the editor open.
pub(crate) fn summary(operation: &str, changes: &Value) -> Option<Vec<String>> {
    let before = changes.get("before")?;
    let after = changes.get("after")?;
    let lines = match operation {
        "node.cordon" => {
            if after.as_bool()? {
                vec![
                    "Atoll will leave the servers here running.".into(),
                    "It won’t start new servers or restart failed ones here.".into(),
                ]
            } else {
                vec!["Atoll can start servers on this machine again.".into()]
            }
        }
        "node.ports.set" => {
            let ports = |value: &Value| serde_json::from_value::<Vec<Ports>>(value.clone()).ok();
            vec![
                format!(
                    "Game ports will change from {} to {}.",
                    port_text(&ports(before)?),
                    port_text(&ports(after)?)
                ),
                "Running servers keep their ports.".into(),
            ]
        }
        "network.resources.set" | "node.resources.set" => {
            let key = if operation == "network.resources.set" {
                "budget"
            } else {
                "capacity"
            };
            let limits =
                |v: &Value, k: &str| serde_json::from_value::<Resources>(v[k].clone()).ok();
            let exact = |r: Resources| {
                let unit = if r.cpu_millis == 1_000 {
                    "core"
                } else {
                    "cores"
                };
                format!(
                    "{} {unit} and {} MiB",
                    cores(r.cpu_millis),
                    format_number(r.memory_mib)
                )
            };
            let (old, new) = (limits(before, key)?, limits(after, key)?);
            let (kept, reserve) = (limits(before, "headroom")?, limits(after, "headroom")?);
            let mut lines = Vec::new();
            if old != new {
                lines.push(format!(
                    "The limit will change from {} to {}.",
                    exact(old),
                    exact(new)
                ));
            }
            if reserve != kept {
                lines.push(format!(
                    "The share kept for other work will change from {} to {}.",
                    exact(kept),
                    exact(reserve)
                ));
            }
            if lines.is_empty() {
                lines.push("These limits are already in effect.".to_owned());
            }
            lines.push("Running servers stay in place.".to_owned());
            lines
        }
        _ => return None,
    };
    Some(lines)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::machines::tests::{budget, machine};

    #[test]
    fn port_edits_replace_the_whole_list_or_nothing() {
        let n = budget();
        let m = machine();
        let edit = Edit::Ports(m.clone());
        let mut draft = Draft::new(&edit);
        assert!(edit.proposal(n.id, &draft).is_none());
        for malformed in ["", "0", "33,", "3--5", "25-21", "1-5,5", "65536", "1-8,3-4"] {
            draft.ports = malformed.into();
            assert!(edit.proposal(n.id, &draft).is_none());
        }
        draft.ports = "26000, 25610 - 25629".into();
        let proposal = edit.proposal(n.id, &draft).unwrap();
        assert_eq!(proposal.operation, "node.ports.set");
        assert_eq!(
            proposal.input,
            json!({
                "network_id":n.id, "node_id":m.id,
                "ports":[{"first":25610,"last":25629},{"first":26000,"last":26000}]
            })
        );
    }

    #[test]
    fn machine_and_network_edits_preserve_exact_reserves_and_the_scope_on_open() {
        let n = budget();
        let m = machine();
        for edit in [Edit::Network(n.clone()), Edit::Machine(m.clone())] {
            let mut draft = Draft::new(&edit);
            assert!(edit.proposal(n.id, &draft).is_none());
            for invalid in [
                "",
                "0",
                ".",
                ".5",
                "1.0001",
                "1e2",
                "-1",
                "3.1.1",
                "4294967.296",
            ] {
                draft.cpu = invalid.into();
                assert!(edit.proposal(n.id, &draft).is_none());
            }
            draft.cpu = "3.001".into();
            draft.memory = "256".into();
            assert!(edit.proposal(n.id, &draft).is_none());
            draft.memory = "3072".into();
            let proposal = edit.proposal(n.id, &draft).unwrap();
            let limits = json!({"cpu_millis":3001,"memory_mib":3072});
            assert_eq!(proposal.input["network_id"], json!(n.id));
            assert_eq!(proposal.input["headroom"], json!(m.headroom));
            match edit {
                Edit::Network(_) => {
                    assert_eq!(proposal.operation, "network.resources.set");
                    assert_eq!(proposal.input["budget"], limits);
                    assert!(proposal.input.get("node_id").is_none());
                    assert!(edit.proposal(NetworkId::generate(), &draft).is_none());
                }
                Edit::Machine(_) => {
                    assert_eq!(proposal.operation, "node.resources.set");
                    assert_eq!(proposal.input["capacity"], limits);
                    assert_eq!(proposal.input["node_id"], json!(m.id));
                    assert_eq!(proposal.scope.environment, "preview");
                }
                Edit::Ports(_) => unreachable!(),
            }
        }
        let edit = Edit::Ports(m.clone());
        let mut directory = Directory {
            network: n,
            machines: vec![m],
        };
        assert!(edit.current(&directory));
        directory.machines[0].ports[0].last += 1;
        assert!(!edit.current(&directory));
    }

    #[test]
    fn forbidding_and_allowing_new_servers_are_inverse_actions_on_one_host() {
        let n = budget();
        let mut m = machine();
        for cordoned in [false, true] {
            m.cordoned = cordoned;
            let proposal = cordon(n.id, &m);
            assert_eq!(proposal.operation, "node.cordon");
            assert_eq!(
                proposal.input,
                json!({"network_id":n.id,"node_id":m.id,"cordoned":!cordoned})
            );
            assert_eq!(proposal.destructive, !cordoned);
            assert!(proposal.title.contains(&m.name));
        }
    }
}
