//! Machine inventory, observed load and the limits used when starting servers.

mod edit;
mod room;
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) mod tests;

use std::collections::BTreeMap;
use std::time::Duration;

use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode, GroupId, NetworkId, NodeId, Timestamp};
use atoll_ui::{
    Button, ButtonVariant, DropdownMenu, Glyph, MenuItem, Meter, ReadState, format_number,
    page::{Ago, BackLink, CopyField, Details, PageHead, SidePanel, Trouble, Waiting},
};
use dioxus::prelude::*;
use serde::{Deserialize, Deserializer, Serialize, de::IgnoredAny};
use serde_json::json;

use crate::{
    Route,
    actions::{Action, use_actions},
    control::{Phase, list},
    instances::{ChangeDialog, Proposal, failure},
    live,
    workspace::Session,
};

pub(crate) use edit::summary;
use edit::{Edit, Editor};
pub(crate) use room::{Reservation, Room};

#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize, Serialize)]
struct Resources {
    cpu_millis: u32,
    memory_mib: u32,
}

impl Resources {
    fn after(self, used: Self) -> Self {
        Self {
            cpu_millis: self.cpu_millis.saturating_sub(used.cpu_millis),
            memory_mib: self.memory_mib.saturating_sub(used.memory_mib),
        }
    }

    fn allowance(self) -> String {
        let cores = cores(self.cpu_millis);
        let memory = memory(self.memory_mib);
        let unit = if self.cpu_millis == 1_000 {
            "core"
        } else {
            "cores"
        };
        format!("{cores} processor {unit} and {memory} of memory")
    }
}

fn cores(millis: u32) -> String {
    (f64::from(millis) / 1_000.0).to_string()
}

fn memory(mib: u32) -> String {
    if mib < 1_024 {
        format!("{} MiB", format_number(mib))
    } else {
        format!("{} GiB", tenths(f64::from(mib) / 1_024.0))
    }
}

fn tenths(n: f64) -> String {
    format_number((n * 10.0).round() / 10.0)
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
struct Budget {
    id: NetworkId,
    name: String,
    budget: Resources,
    headroom: Resources,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
struct Ports {
    first: u16,
    last: u16,
}

fn port_text(ports: &[Ports]) -> String {
    ports
        .iter()
        .map(|range| {
            if range.first == range.last {
                range.first.to_string()
            } else {
                format!("{}-{}", range.first, range.last)
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn pending<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    Ok(Option::<IgnoredAny>::deserialize(d)?.is_some())
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
struct Machine {
    id: NodeId,
    name: String,
    environment: Option<String>,
    capacity: Resources,
    headroom: Resources,
    ports: Vec<Ports>,
    cordoned: bool,
    // Keep only the enrollment state. This page never needs credential IDs.
    #[serde(default, rename = "enrollment_id", deserialize_with = "pending")]
    pending: bool,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
struct Sample {
    at: Timestamp,
    heartbeat: Usage,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
struct Usage {
    logical_cpus: u32,
    cpu_millis: u32,
    total_memory_bytes: u64,
    available_memory_bytes: u64,
}

impl Usage {
    fn percentages(&self) -> (Option<f64>, Option<f64>) {
        let percent = |value: f64, max: f64| (max > 0.0).then(|| (value / max * 100.0).round());
        let used = self
            .total_memory_bytes
            .saturating_sub(self.available_memory_bytes);
        (
            percent(
                f64::from(self.cpu_millis),
                f64::from(self.logical_cpus) * 1_000.0,
            ),
            percent(used as f64, self.total_memory_bytes as f64),
        )
    }
}
fn recent(at: Timestamp, now: Timestamp) -> bool {
    now.duration_since(at)
        .is_some_and(|age| age < Duration::from_secs(30))
}

async fn latest(
    client: &Client,
    network: NetworkId,
    node: NodeId,
) -> Result<Option<Sample>, ApiError> {
    let input = json!({"network_id":network, "node_id":node});
    Ok(list::<Sample>(client, "node.health", input)
        .await?
        .into_iter()
        .max_by_key(|s| s.at))
}

#[derive(Clone, PartialEq)]
struct Directory {
    network: Budget,
    machines: Vec<Machine>,
}

#[derive(Debug, PartialEq)]
enum Destination<'a> {
    Inventory,
    Machine(&'a Machine),
    Missing,
}

impl Directory {
    fn select(&self, selected: Option<&str>) -> Destination<'_> {
        match selected {
            Some(id) => self
                .machines
                .iter()
                .find(|m| m.id.to_string() == id)
                .map_or(Destination::Missing, Destination::Machine),
            None => match self.machines.as_slice() {
                [only] => Destination::Machine(only),
                _ => Destination::Inventory,
            },
        }
    }

    // The bundled node is named "local" even for a remote operator.
    fn identify_local(&mut self, host: &str) {
        let host = host.trim_matches(['[', ']']);
        let local = host.eq_ignore_ascii_case("localhost")
            || host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback());
        if local
            && let [machine] = self.machines.as_mut_slice()
            && machine.name == "local"
        {
            machine.name = "This computer".into();
        }
    }

    fn overall_limit(&self) -> Option<Budget> {
        let [machine] = self.machines.as_slice() else {
            return None;
        };
        let overall = self.network.budget.after(self.network.headroom);
        let capacity = machine.capacity.after(machine.headroom);
        (overall.memory_mib < capacity.memory_mib || overall.cpu_millis < capacity.cpu_millis)
            .then(|| self.network.clone())
    }
}

fn studio_host() -> String {
    #[cfg(target_arch = "wasm32")]
    return web_sys::window()
        .and_then(|w| w.location().hostname().ok())
        .unwrap_or_default();
    #[cfg(not(target_arch = "wasm32"))]
    String::new()
}

async fn directory(client: &Client, network: NetworkId) -> Result<Directory, ApiError> {
    let mut machines = list::<Machine>(client, "node.list", json!({"network_id":network})).await?;
    machines.sort_by(|a, b| a.name.cmp(&b.name));
    let network = list::<Budget>(client, "network.list", json!({}))
        .await?
        .into_iter()
        .find(|n| n.id == network)
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "Choose an available network."))?;
    let mut directory = Directory { network, machines };
    directory.identify_local(&studio_host());
    Ok(directory)
}

#[derive(Clone, PartialEq)]
struct Server {
    id: GroupId,
    name: String,
    copies: usize,
}

type Servers = BTreeMap<NodeId, Vec<Server>>;

async fn servers(client: Client, network: NetworkId, games: bool) -> Result<Servers, ApiError> {
    #[derive(Deserialize)]
    struct Group {
        id: GroupId,
        name: String,
    }
    #[derive(Deserialize)]
    struct Copy {
        node_id: NodeId,
        group_id: GroupId,
        phase: Phase,
    }
    let input = json!({"network_id":network});
    let groups = list::<Group>(&client, "group.list", input.clone()).await?;
    let copies = list::<Copy>(&client, "instance.list", input).await?;
    let titles = crate::words::ServerNames::load(
        &client,
        groups.iter().filter(|_| games).map(|g| g.name.as_str()),
    )
    .await?;
    let names = groups
        .into_iter()
        .map(|g| (g.id, titles.server(g.id, &g.name).to_owned()))
        .collect::<BTreeMap<_, _>>();
    let mut counts = BTreeMap::new();
    for copy in copies.into_iter().filter(|c| !c.phase.terminal()) {
        *counts.entry((copy.node_id, copy.group_id)).or_insert(0) += 1;
    }
    let mut by_machine = Servers::new();
    for ((node, id), copies) in counts {
        let name = names
            .get(&id)
            .cloned()
            .unwrap_or_else(|| "New server".into());
        by_machine
            .entry(node)
            .or_default()
            .push(Server { id, name, copies });
    }
    Ok(by_machine)
}

fn allowed(session: Session, op: &str) -> bool {
    session.catalog.read().iter().any(|entry| entry.name == op)
}

// Each region retries independently. A failed authorization check must
// immediately remove the previous data, including any open editor.
fn use_poll<T: 'static, F: Future<Output = Result<T, ApiError>> + 'static>(
    interval_ms: u32,
    load: impl Fn(Client) -> F + Copy + 'static,
) -> (Signal<ReadState<T>>, UseFuture) {
    let Session {
        client, expired, ..
    } = use_context::<Session>();
    let mut state = use_signal(ReadState::default);
    let task = use_future(move || async move {
        let mut updated = String::new();
        loop {
            live::wait_until_visible().await;
            match load(client()).await {
                Ok(data) => {
                    updated = Timestamp::now().to_string();
                    state.set(ReadState::Ready(data));
                }
                Err(error) if error.code == ErrorCode::Unauthorized => {
                    expired.call(());
                    return;
                }
                Err(error) => {
                    let mut view = state.write();
                    *view = match std::mem::take(&mut *view) {
                        ReadState::Ready(data) | ReadState::Stale { data, .. }
                            if !matches!(
                                error.code,
                                ErrorCode::NotFound | ErrorCode::Forbidden
                            ) =>
                        {
                            ReadState::Stale {
                                data,
                                last_updated: updated.clone(),
                            }
                        }
                        _ => ReadState::Failed {
                            message: failure(&error),
                        },
                    };
                }
            }
            live::wait(interval_ms).await;
        }
    });
    (state, task)
}

#[derive(Clone, PartialEq)]
enum Panel {
    Enrol,
    Settings(Edit),
}

fn machine_link(network: NetworkId, id: NodeId) -> String {
    format!("{}&machine={id}", Route::machines(Some(network)))
}

#[component]
pub(crate) fn MachinesScreen() -> Element {
    let address = router().full_route_string();
    let selected = crate::support::parameter(&address, "machine");
    // Drop the editor and outstanding review when the selected machine changes.
    rsx! { MachinePage { key:"{selected:?}", selected } }
}

#[component]
fn MachinePage(selected: Option<String>) -> Element {
    let session = use_context::<Session>();
    let mut panel = use_signal(|| None::<Panel>);
    let access = allowed(session, "node.list") && allowed(session, "network.list");
    let can_add = access && session.network.is_some() && allowed(session, "node.register");
    let open = use_callback(move |()| {
        if can_add {
            panel.set(Some(Panel::Enrol));
        }
    });
    use_actions(
        can_add
            .then(|| Action::callback("Add a machine", "Connect a computer", Glyph::Plus, open))
            .into_iter()
            .collect(),
    );
    rsx! {
        if let Some(network) = session.network {
            if access {
                div { class: "machines",
                    div { class: "machine-work",
                        Inventory { key: "{network}", network, panel, selected }
                        if can_add && matches!(panel(), Some(Panel::Enrol)) {
                            Enrol { network, can_issue: allowed(session, "token.create"), on_close: move |_| panel.set(None) }
                        }
                    }
                }
            } else {
                p { "Ask an administrator for access to this network’s machines." }
            }
        } else {
            p { "Choose the network whose machines you want to see." }
            Button { label: "Choose network", on_press: session.switch_network }
        }
    }
}

#[component]
fn Inventory(
    network: NetworkId,
    panel: Signal<Option<Panel>>,
    selected: Option<String>,
) -> Element {
    let (data, mut refresh) = use_poll(15_000, move |client| async move {
        directory(&client, network).await
    });
    let data = data();
    let stale = matches!(data, ReadState::Stale { .. });
    match data {
        ReadState::Ready(directory)
        | ReadState::Stale {
            data: directory, ..
        } => {
            rsx! { Settings { directory, stale, panel, selected, on_reload: move |_| refresh.restart() } }
        }
        ReadState::Failed { message } => rsx! {
            Trouble { title: "Couldn’t load the machines", body: message, on_retry: move |_| refresh.restart() }
        },
        _ => rsx! { Waiting { what: "machines" } },
    }
}

#[component]
fn Settings(
    directory: Directory,
    stale: bool,
    selected: Option<String>,
    mut panel: Signal<Option<Panel>>,
    on_reload: EventHandler<()>,
) -> Element {
    let session = use_context::<Session>();
    let mut proposal = use_signal(|| None::<Proposal>);
    let budget = directory.network.clone();
    let network = budget.id;
    let review = use_callback(move |request: Proposal| proposal.set(Some(request)));
    let allowance = budget.budget.after(budget.headroom).allowance();
    let (show_servers, games) = use_memo(move || {
        (
            allowed(session, "group.list") && allowed(session, "instance.list"),
            allowed(session, "game.get"),
        )
    })();
    let connected = session.connected() && !stale;
    let on_edit = use_callback(move |request| panel.set(Some(Panel::Settings(request))));
    let on_add = use_callback(move |()| panel.set(Some(Panel::Enrol)));
    let back = BackLink {
        label: "Servers".into(),
        href: Route::groups(Some(network)).to_string(),
    };
    let target = match directory.select(selected.as_deref()) {
        Destination::Machine(machine) => Some(machine),
        Destination::Inventory => None,
        Destination::Missing => {
            return rsx! {
                PageHead { title:"Machine unavailable", back }
                p { "Return to Servers and choose a machine on this network." }
            };
        }
    };
    let machines = target.map_or_else(|| directory.machines.clone(), |m| vec![m.clone()]);
    rsx! {
        div {
            PageHead { title:target.map_or("Machines", |m| m.name.as_str()).to_owned(), back,
                actions:rsx! {
                    if let Some(machine) = target {
                        MachineActions { network, machine:machine.clone(), connected, on_edit, on_review:review,
                            overall:directory.overall_limit(), on_add }
                    } else if allowed(session, "node.register") {
                        Button { label:"Add a machine", icon:Glyph::Plus, on_press:on_add }
                    }
                }
            }
            if stale {
                Trouble { title: "Couldn’t refresh the machine settings", body: "Check the latest limits before making changes.", on_retry: on_reload }
            }
            if directory.machines.len() > 1 {
                div { class: "machine-budget",
                    p { "Atoll can reserve up to {allowance} for all servers together." }
                    if allowed(session, "network.resources.set") {
                        Button { label: "Network limits", id: "network-limits",
                            on_press: move |_| panel.set(Some(Panel::Settings(Edit::Network(budget.clone())))) }
                    }
                }
            }
            if directory.machines.is_empty() {
                if allowed(session, "node.register") {
                    p { "Add a machine to give servers a place to run." }
                } else {
                    p { "Ask an administrator to add the first machine." }
                }
            } else {
                Machines { key: "{network}/{show_servers}/{games}", network, machines, show_servers, games,
                    overall: directory.overall_limit() }
            }
        }
        if let Some(Panel::Settings(request)) = panel() {
            if allowed(session, request.operation()) {
                Editor { key: "{request.key()}", network, current: request.current(&directory), request: request.clone(),
                    connected, on_close: move |_| panel.set(None),
                    on_review: review }
            }
        }
        if let Some(request) = proposal() {
            if allowed(session, request.operation) {
                ChangeDialog { client: session.client, proposal: request, connected,
                    on_close: move |_| proposal.set(None),
                    on_applied: move |_| {
                        panel.set(None);
                        on_reload.call(());
                    }
                }
            }
        }
    }
}

#[component]
fn Machines(
    network: NetworkId,
    machines: Vec<Machine>,
    overall: Option<Budget>,
    show_servers: bool,
    games: bool,
) -> Element {
    let session = use_context::<Session>();
    let (servers, mut refresh) = use_poll(60_000, move |client| async move {
        if show_servers {
            servers(client, network, games).await
        } else {
            Ok(Servers::new())
        }
    });
    let servers = servers();
    rsx! {
        if let ReadState::Failed { message } = &servers {
            Trouble { title: "Couldn’t see which servers run here", body: message.clone(), on_retry: move |_| refresh.restart() }
        } else if matches!(servers, ReadState::Stale { .. }) {
            Trouble { title: "Couldn’t refresh the server list", body: "Some servers may have moved.", on_retry: move |_| refresh.restart() }
        }
        for machine in &machines {
            section { class: "machine", key: "{machine.id}", aria_label: "{machine.name}",
                if machines.len() > 1 {
                    h2 { Link { to:machine_link(network,machine.id), "{machine.name}" } }
                }
                if machine.cordoned { span { "No new servers" } }
                if machine.pending { span { "Waiting for setup" } }
                if !machine.pending && allowed(session, "node.health") {
                    Readings { network, machine: machine.clone() }
                } else {
                    p { "Atoll may use {machine.capacity.after(machine.headroom).allowance()} for servers." }
                }
                if show_servers {
                    if let ReadState::Ready(placements) | ReadState::Stale { data: placements, .. } = &servers {
                        if let Some(here) = placements.get(&machine.id) {
                            div { class: "machine-servers",
                                span { "Servers here" }
                                for server in here {
                                    Button { key: "{server.id}", variant: ButtonVariant::Link, shell_link: true,
                                        href: Route::group(Some(network), server.id).to_string(),
                                        label: if server.copies > 1 { format!("{} × {}", server.name, server.copies) } else { server.name.clone() }
                                    }
                                }
                            }
                        } else {
                            p { class: "machine-note", "No servers here." }
                        }
                    } else if matches!(servers, ReadState::Loading) {
                        Waiting { what: "servers" }
                    }
                }
                if let Some(budget) = &overall {
                    p { class:"machine-note",
                        "A separate limit caps all servers together at {budget.budget.after(budget.headroom).allowance()}."
                    }
                }
            }
        }
        Details { label: "Technical details", open: false,
            div { class:"ui-stack",
                CopyField { label: "Network ID", value: network.to_string(), compact: true }
                for machine in &machines {
                    div { class: "ui-stack", key:"{machine.id}",
                        if machines.len() > 1 { strong { "{machine.name}" } }
                        CopyField { label: "Machine ID", value: machine.id.to_string(), compact: true }
                        if let Some(env) = &machine.environment {
                            p { "Environment · {env}" }
                            if machine.pending {
                                CopyField { label: "node.toml",
                                    value: configuration(network, machine.id, env), compact: false }
                            }
                        }
                        p { "Game ports · {port_text(&machine.ports)}" }
                        p { "Machine limit · {machine.capacity.allowance()}" }
                        p { "Kept for other work · {machine.headroom.allowance()}" }
                    }
                }
            }
        }
    }
}

#[component]
fn MachineActions(
    network: NetworkId,
    machine: Machine,
    overall: Option<Budget>,
    connected: bool,
    on_edit: EventHandler<Edit>,
    on_review: EventHandler<Proposal>,
    on_add: EventHandler<()>,
) -> Element {
    let session = use_context::<Session>();
    let mut items = Vec::new();
    if overall.is_some() && allowed(session, "network.resources.set") {
        items.push(MenuItem::new("overall", "Change overall limit"));
    }
    if allowed(session, "node.ports.set") {
        items.push(MenuItem::new("ports", "Change ports"));
    }
    if allowed(session, "node.cordon") {
        let label = if machine.cordoned {
            "Allow new servers here"
        } else {
            "Put no new servers here"
        };
        items.push(MenuItem::new("cordon", label).disabled(!connected));
    }
    if allowed(session, "node.register") {
        items.push(MenuItem::new("add", "Add a machine"));
    }
    let limits = allowed(session, "node.resources.set");
    if !limits && items.is_empty() {
        return rsx! {};
    }
    let target = machine.clone();
    rsx! {
        div { class: "ui-row",
            if limits {
                Button { label: "Change limits", id: "machine-limits-{machine.id}",
                    on_press: move |_| on_edit.call(Edit::Machine(target.clone())) }
            }
            if !items.is_empty() {
                DropdownMenu { id:"machine-more-{machine.id}", label:"⋯", subject:machine.name.clone(), items,
                    on_select:move |item:String| match item.as_str() {
                        "overall" => if let Some(budget) = &overall { on_edit.call(Edit::Network(budget.clone())); },
                        "ports" => on_edit.call(Edit::Ports(machine.clone())),
                        "add" => on_add.call(()),
                        "cordon" if connected => on_review.call(edit::cordon(network, &machine)),
                        _ => {}
                    }
                }
            }
        }
    }
}

#[component]
fn Readings(network: NetworkId, machine: Machine) -> Element {
    let id = machine.id;
    let (sample, mut refresh) = use_poll(15_000, move |client| async move {
        latest(&client, network, id).await
    });
    let allowance = machine.capacity.after(machine.headroom);
    let sample = sample();
    let stale = matches!(sample, ReadState::Stale { .. });
    rsx! {
        match sample {
            ReadState::Ready(Some(last)) | ReadState::Stale { data: Some(last), .. } => rsx! {
                p { class: "machine-note",
                    if stale || !recent(last.at, Timestamp::now()) { "Figures may be out of date. " }
                    "Last heard " Ago { at: last.at.to_string() }
                    if stale {
                        Button { label: "Try again", variant: ButtonVariant::Link, on_press: move |_| refresh.restart() }
                    }
                }
                UsageBars { usage: last.heartbeat, allowance }
            },
            ReadState::Ready(None) | ReadState::Stale { data: None, .. } => rsx! {
                p { "This machine hasn’t checked in yet. Atoll may use {allowance.allowance()} for servers." }
            },
            ReadState::Failed { message } => rsx! {
                Trouble { title: "Couldn’t read this machine’s load", body: message,
                    on_retry: move |_| refresh.restart() }
            },
            _ => rsx! { Waiting { what: "processor and memory use" } },
        }
    }
}

#[component]
fn UsageBars(usage: Usage, allowance: Resources) -> Element {
    let (processor, memory_use) = usage.percentages();
    let total = usage.total_memory_bytes;
    let cpus = usage.logical_cpus;
    let processor_limit = cores(allowance.cpu_millis);
    let memory_limit = memory(allowance.memory_mib);
    let total_memory = tenths(total as f64 / 1_073_741_824.0);
    let processor_text = if allowance.cpu_millis > cpus.saturating_mul(1_000) {
        format!("The limit is {processor_limit} cores. This machine reports only {cpus}.")
    } else {
        let unit = if cpus == 1 { "core" } else { "cores" };
        format!("Atoll may use {processor_limit} of {cpus} {unit}.")
    };
    let memory_text = if total == 0 {
        format!("Atoll may use {memory_limit}. The machine hasn’t reported its memory size.")
    } else if (u64::from(allowance.memory_mib) << 20) > total {
        format!("The limit is {memory_limit}. This machine reports only {total_memory} GiB.")
    } else {
        let amount = memory_limit.trim_end_matches(" GiB");
        format!("Atoll may use {amount} of {total_memory} GiB.")
    };
    rsx! {
        div { class: "machine-usage",
            div {
                Meter { label: "Processor in use", value: processor, unit: "%" }
                p { "{processor_text}" }
            }
            div {
                Meter { label: "Memory in use", value: memory_use, unit: "%" }
                p { "{memory_text}" }
            }
        }
    }
}

fn configuration(network: NetworkId, machine: NodeId, env: &str) -> String {
    format!("network_id = \"{network}\"\nnode_id = \"{machine}\"\nenvironment = \"{env}\"")
}

#[component]
fn Enrol(network: NetworkId, can_issue: bool, on_close: EventHandler<()>) -> Element {
    rsx! {
        SidePanel { title: "Add a machine", on_close,
            ol { class: "machine-steps",
                li {
                    "Install Atoll on the new machine. Use a separate account with a private node-data folder (mode 0700)."
                }
                li {
                    "Create two tokens for this machine, both with expiry dates. Save their secrets in the service’s credential manager."
                    Details { label: "Token settings", open: false,
                        div { class: "ui-stack",
                            p { "Choose node for the kind of both tokens. Limit them to this network." }
                            CopyField { label: "Token scope", value: json!({"network":network}).to_string(), compact: true }
                            CopyField { label: "Network ID", value: network.to_string(), compact: true }
                            p { "Setup token · Give it only node.report and a short expiry. Use its ID for enrollment_id and its secret for ATOLL_ENROLLMENT_TOKEN." }
                            p { "Regular token · Give it node.assignments and node.report. Use its ID for credential_id and its secret for ATOLL_NODE_TOKEN." }
                        }
                    }
                    if can_issue {
                        Button { label: "Create a token", variant: ButtonVariant::Link, shell_link: true,
                            href: Route::operations(Some(network), "token.create".into()).to_string() }
                    } else {
                        p { "Ask an administrator to issue the tokens." }
                    }
                }
                li {
                    "Register the machine with a unique name, an existing environment, limits, ports and both token IDs. Keep the secrets out of the form."
                    Button { label: "Register machine", variant: ButtonVariant::Link, shell_link: true,
                        href: Route::operations(Some(network), "node.register".into()).to_string() }
                }
                li {
                    "Copy node.toml from the machine’s Technical details into node-data. Set ATOLL_CONTROL_URL to Atoll’s HTTPS address."
                }
                li {
                    "Give the service both secrets, run the command below and remove the setup secret after the machine checks in."
                }
            }
            CopyField { label: "Run on the new machine", compact: false,
                value: "atoll node run --control \"$ATOLL_CONTROL_URL\" --data-dir ./node-data" }
        }
    }
}
