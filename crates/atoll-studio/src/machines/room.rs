//! An estimate of how many bundled servers could start one at a time.
//! Placement rules and the authoritative decision stay in the controller.

use atoll_types::TemplateId;

use super::*;
use crate::instances::Replica;

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Reservation {
    node: NodeId,
    template: TemplateId,
    revision: u64,
    starting: bool,
}

impl Reservation {
    pub(crate) fn new(replica: &Replica, template: TemplateId) -> Option<Self> {
        let phase = replica.base.phase;
        // A request to stop is not a confirmed exit. Keep the port and
        // resources through draining, saving and cancelled starts.
        (!phase.terminal()).then_some(Self {
            node: replica.node_id,
            template,
            revision: replica.revision,
            starting: matches!(
                phase,
                Phase::Pending | Phase::Assigned | Phase::Preparing | Phase::Starting
            ),
        })
    }
}

#[derive(Deserialize)]
struct Template {
    id: TemplateId,
    revisions: BTreeMap<u64, Manifest>,
}

#[derive(Clone, Deserialize)]
struct Manifest {
    resources: Profile,
}

#[derive(Clone, Deserialize)]
struct Profile {
    startup: Resources,
    steady: Resources,
}

#[derive(Clone)]
struct Survey {
    directory: Directory,
    latest: BTreeMap<NodeId, Timestamp>,
    templates: BTreeMap<TemplateId, BTreeMap<u64, Manifest>>,
}

// The bundled lobby profile needs a core and 1 GiB to start, then half as
// much to stay up. Keep the peak for the last server in each sequence.
fn slots(free: Resources) -> u32 {
    (free.cpu_millis / 500)
        .min(free.memory_mib / 512)
        .saturating_sub(1)
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Space {
    Available(u32),
    NoHost,
    Ports,
    Memory { exhausted: bool },
    Processor,
    Mixed,
}

impl Survey {
    fn estimates(
        &self,
        reservations: &[Reservation],
        now: Timestamp,
    ) -> Option<(Space, BTreeMap<NodeId, Space>)> {
        let budget = &self.directory.network;
        let mut network = budget.budget.after(budget.headroom);
        let mut hosts = BTreeMap::new();
        for m in &self.directory.machines {
            let ports: u32 = m
                .ports
                .iter()
                .map(|p| u32::from(p.last) + 1 - u32::from(p.first))
                .sum();
            hosts.insert(m.id, (m.capacity.after(m.headroom), ports));
        }
        for r in reservations {
            let profile = &self.templates.get(&r.template)?.get(&r.revision)?.resources;
            let reserved = if r.starting {
                profile.startup
            } else {
                profile.steady
            };
            network = network.after(reserved);
            let (free, ports) = hosts.get_mut(&r.node)?;
            *free = free.after(reserved);
            *ports = ports.saturating_sub(1);
        }
        let mut room = 0u32;
        let mut ready = false;
        let mut available_ports = false;
        let mut most_memory = 0;
        let mut most_cpu = 0;
        let mut machines = BTreeMap::new();
        for machine in &self.directory.machines {
            if machine.pending
                || machine.cordoned
                || !self
                    .latest
                    .get(&machine.id)
                    .is_some_and(|at| recent(*at, now))
            {
                machines.insert(machine.id, Space::NoHost);
                continue;
            }
            ready = true;
            let &(free, ports) = hosts.get(&machine.id)?;
            let available = slots(free).min(ports).min(slots(network));
            let cpu = free.cpu_millis.min(network.cpu_millis);
            let memory = free.memory_mib.min(network.memory_mib);
            machines.insert(
                machine.id,
                Space::from_limits(available, true, ports > 0, cpu, memory),
            );
            if ports > 0 {
                available_ports = true;
                most_memory = most_memory.max(memory);
                most_cpu = most_cpu.max(cpu);
            }
            room = room.saturating_add(slots(free).min(ports));
        }
        let room = room.min(slots(network));
        Some((
            Space::from_limits(room, ready, available_ports, most_cpu, most_memory),
            machines,
        ))
    }
}

impl Space {
    fn from_limits(
        room: u32,
        ready: bool,
        available_ports: bool,
        most_cpu: u32,
        most_memory: u32,
    ) -> Self {
        if room > 0 {
            Space::Available(room)
        } else if !ready {
            Space::NoHost
        } else if !available_ports {
            Space::Ports
        } else if most_memory < 1_024 && most_cpu >= 1_000 {
            Space::Memory {
                exhausted: most_memory == 0,
            }
        } else if most_cpu < 1_000 && most_memory >= 1_024 {
            Space::Processor
        } else {
            Space::Mixed
        }
    }
}

#[derive(Clone)]
struct Inventory {
    survey: Survey,
    usage: BTreeMap<NodeId, Usage>,
    sizes: bool,
}

async fn survey(
    client: Client,
    network: NetworkId,
    sizes: bool,
    health: bool,
) -> Result<Inventory, ApiError> {
    use futures_util::{StreamExt, stream};
    let directory = directory(&client, network).await?;
    let templates = if sizes {
        match list::<Template>(&client, "template.list", json!({"network_id":network})).await {
            Ok(templates) => Some(templates),
            Err(error) if error.code == ErrorCode::Forbidden => None,
            Err(error) => return Err(error),
        }
    } else {
        None
    };
    let sizes = templates.is_some();
    let templates = templates
        .unwrap_or_default()
        .into_iter()
        .map(|t| (t.id, t.revisions))
        .collect();
    let mut reports = BTreeMap::new();
    let mut usage = BTreeMap::new();
    let client = &client;
    let mut checks = stream::iter(directory.machines.iter().filter(|m| health && !m.pending))
        .map(|machine| async move { (machine.id, latest(client, network, machine.id).await) })
        .buffer_unordered(3);
    while let Some((id, result)) = checks.next().await {
        match result {
            Ok(Some(sample)) => {
                reports.insert(id, sample.at);
                usage.insert(id, sample.heartbeat);
            }
            Err(error) if error.code != ErrorCode::Forbidden => return Err(error),
            _ => {}
        }
    }
    drop(checks);
    Ok(Inventory {
        survey: Survey {
            directory,
            latest: reports,
            templates,
        },
        usage,
        sizes,
    })
}

impl Space {
    fn explain(self, machines: usize, servers: usize) -> (String, Option<&'static str>) {
        let subject = if machines == 1 {
            "Your machine is"
        } else {
            "Your machines are"
        };
        let usage = if servers == 1 {
            "1 server uses".into()
        } else {
            format!("{} servers use", format_number(servers))
        };
        match self {
            Self::Available(1) => ("There is room for one more server.".into(), None),
            Self::Available(n) => (
                format!("There is room for about {} more servers.", format_number(n)),
                None,
            ),
            Self::NoHost => (
                "No machine is taking new servers right now.".into(),
                Some("Check machines"),
            ),
            Self::Ports => (
                "All available game ports are in use.".into(),
                Some("Change ports"),
            ),
            Self::Memory { exhausted } => {
                let message = if exhausted && servers > 0 {
                    format!("{subject} full: {usage} all the memory Atoll may take.")
                } else {
                    "Starting another server would take more memory than Atoll may use.".into()
                };
                (message, Some("Give Atoll more memory"))
            }
            Self::Processor => (
                "Starting another server would take more processor time than Atoll may use.".into(),
                Some("Change processor limits"),
            ),
            Self::Mixed => (
                "No machine has both the processor time and memory to start another server.".into(),
                Some("Check machine limits"),
            ),
        }
    }
}

fn host_line(
    inventory: &Inventory,
    machine: &Machine,
    space: Option<Space>,
    reservations: &[Reservation],
    now: Timestamp,
    editable: bool,
    on_machine: EventHandler<()>,
) -> Element {
    let survey = &inventory.survey;
    let network = survey.directory.network.id;
    let fresh = survey
        .latest
        .get(&machine.id)
        .is_some_and(|at| recent(*at, now));
    let usage = inventory.usage.get(&machine.id).filter(|_| fresh);
    let only = survey.directory.machines.len() == 1;
    // On multiple machines the shared budget can be consumed elsewhere.
    let count = if only { reservations.len() } else { 0 };
    let (summary, action) = if machine.pending {
        ("Waiting for setup".into(), None)
    } else if machine.cordoned {
        ("No new servers".into(), None)
    } else if let Some(Space::Available(n)) = space {
        let text = if n == 1 {
            "Room for one more server".into()
        } else {
            format!("Room for about {} more servers", format_number(n))
        };
        (text, None)
    } else if let Some(limit) = space {
        limit.explain(1, count)
    } else {
        (String::new(), None)
    };
    rsx! {
        Link { key:"{machine.id}", id:"machine-link-{machine.id}", class:"machine-line", to:machine_link(network, machine.id),
            // The only machine opens beside the list. The address stays for a new tab.
            onclick_only:only, onclick:move |_| if only { on_machine.call(()) },
            strong { "{machine.name}" }
            if let Some(usage) = usage {
                Meter { label:"Processor", value:usage.percentages().0, unit:"%" }
                Meter { label:"Memory", value:usage.percentages().1, unit:"%" }
            } else if !machine.pending && !matches!(space,Some(Space::NoHost)) {
                span { class:"machine-sample", "No recent reading" }
            }
            if !summary.is_empty() {
                span { class:"machine-room",
                    title:"Estimate for bundled servers starting one at a time. Machines share the overall allowance.",
                    "{summary}"
                    if let Some(action) = action && editable { " " span { "{action}" } }
                }
            }
        }
    }
}

#[component]
pub(crate) fn Room(
    network: NetworkId,
    reservations: Vec<Reservation>,
    upgrading: bool,
    on_machine: EventHandler<()>,
) -> Element {
    let session = use_context::<Session>();
    let (sizes, health) = use_memo(move || {
        (
            allowed(session, "template.list"),
            allowed(session, "node.health"),
        )
    })();
    rsx! { MachineLines { key:"{network}/{sizes}/{health}", network, reservations, upgrading, sizes,health, on_machine } }
}

#[component]
fn MachineLines(
    network: NetworkId,
    reservations: Vec<Reservation>,
    upgrading: bool,
    sizes: bool,
    health: bool,
    on_machine: EventHandler<()>,
) -> Element {
    let session = use_context::<Session>();
    let (survey, mut refresh, _) = crate::instances::polling::use_list(
        session.query(
            "node.list",
            json!({"network_id":network,"sizes":sizes,"health":health}),
        ),
        15_000,
        async move |client, _: &mut ()| survey(client, network, sizes, health).await,
    );
    let survey = survey.read();
    let now = Timestamp::now();
    let edit_limits =
        allowed(session, "node.resources.set") || allowed(session, "network.resources.set");
    let edit_ports = allowed(session, "node.ports.set");
    rsx! {
        section { aria_label:"Machines", class:"machine-lines",
            match (&survey.value,&survey.error) {
                (Some(data),_) => {
                    let machines = &data.survey.directory.machines;
                    let stale = survey.stale_since();
                    let at = stale.unwrap_or(now);
                    let estimates = if upgrading || !data.sizes || !health { None }
                        else { data.survey.estimates(&reservations, at) };
                    rsx! {
                        if let Some(at)=stale { live::RefreshNotice {last_success:at,on_retry:move |_|refresh.restart()} }
                        if machines.is_empty() {
                            a { href: Route::machines(Some(network)).to_string(),
                                if allowed(session, "node.register") { "Add a machine" } else { "Machines" }
                            }
                        }
                        for machine in machines {
                            {
                                let space = estimates.as_ref().and_then(|(_,values)|values.get(&machine.id)).copied();
                                let edit = match space {
                                    Some(Space::Ports) => edit_ports,
                                    Some(Space::NoHost) => true,
                                    _ => edit_limits,
                                };
                                host_line(data, machine, space, &reservations, at, edit, on_machine)
                            }
                        }
                        if machines.len() > 1 && let Some((total, _)) = estimates {
                            p { class:"machine-note", "{total.explain(machines.len(), reservations.len()).0}" }
                        }
                        if upgrading { p { class:"machine-note","Atoll will check for more room when the update finishes." } }
                    }
                },
                (_,Some(error)) => rsx! {
                    Trouble { title:"Couldn’t load the machines", body:failure(error),on_retry:move |_|refresh.restart() }
                },
                _ => rsx! {
                    div { class:"machine-line",role:"status",
                        span { class:"ui-sr-only","Loading machine readings" }
                        atoll_ui::Skeleton {}
                    }
                }
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use atoll_types::InstanceId;

    use super::*;
    use crate::machines::tests::{budget, machine};

    impl Survey {
        fn estimate(&self, reservations: &[Reservation], now: Timestamp) -> Option<Space> {
            self.estimates(reservations, now).map(|(total, _)| total)
        }
    }

    #[test]
    fn count_only_fresh_machines_open_to_new_servers_and_keep_the_final_startup_peak() {
        let now = Timestamp::now();
        let mut a = machine();
        let mut b = machine();
        // Machine A has room for six bundled servers including the startup
        // peak, but only two available ports. Machine B has only memory for one.
        a.ports[0].last = a.ports[0].first + 1;
        b.capacity.memory_mib = 1_280;
        let mut survey = Survey {
            latest: BTreeMap::from([(a.id, now), (b.id, now)]),
            directory: Directory {
                network: budget(),
                machines: vec![a.clone(), b.clone()],
            },
            templates: BTreeMap::new(),
        };
        let (total, each) = survey.estimates(&[], now).unwrap();
        assert_eq!(total, Space::Available(3));
        assert_eq!(each[&a.id], Space::Available(2));
        assert_eq!(each[&b.id], Space::Available(1));
        survey.directory.network.budget.cpu_millis = 2_000;
        assert_eq!(survey.estimate(&[], now), Some(Space::Available(2)));
        survey.directory.machines[0].cordoned = true;
        assert_eq!(survey.estimate(&[], now), Some(Space::Available(1)));
        survey.directory.machines[1].pending = true;
        assert_eq!(survey.estimate(&[], now), Some(Space::NoHost));
        survey.directory.machines[1].pending = false;
        let later = now.checked_add(Duration::from_secs(30)).unwrap();
        assert_eq!(survey.estimate(&[], later), Some(Space::NoHost));
        assert_eq!(
            survey.estimate(&[], later.checked_sub(Duration::from_millis(1)).unwrap()),
            Some(Space::Available(1))
        );
    }

    #[test]
    fn link_matches_the_limiting_resource_and_partial_memory_is_not_exhaustion() {
        let now = Timestamp::now();
        let host = machine();
        let mut survey = Survey {
            latest: BTreeMap::from([(host.id, now)]),
            directory: Directory {
                network: budget(),
                machines: vec![host],
            },
            templates: BTreeMap::new(),
        };
        assert_eq!(
            Space::Available(4).explain(1, 3),
            ("There is room for about 4 more servers.".into(), None)
        );
        let network = &mut survey.directory.network;
        network.budget.memory_mib = network.headroom.memory_mib + 900;
        assert_eq!(
            survey.estimate(&[], now),
            Some(Space::Memory { exhausted: false })
        );
        survey.directory.network.budget.memory_mib = survey.directory.network.headroom.memory_mib;
        let (message, link) = survey.estimate(&[], now).unwrap().explain(1, 3);
        assert!(message.contains("3 servers use all the memory"));
        assert_eq!(link, Some("Give Atoll more memory"));
        survey.directory.network.budget.memory_mib = 4096;
        survey.directory.machines[0].capacity.cpu_millis = 1200;
        assert_eq!(survey.estimate(&[], now), Some(Space::Processor));
        survey.directory.machines[0].ports.clear();
        assert_eq!(survey.estimate(&[], now), Some(Space::Ports));
    }

    #[test]
    fn pinned_sizes_count_until_exit_even_on_machines_closed_to_new_work() {
        let now = Timestamp::now();
        let mut old = machine();
        old.cordoned = true;
        let next = machine();
        let template = TemplateId::generate();
        let mut network = budget();
        network.budget.cpu_millis = 3_000;
        let survey = Survey {
            directory: Directory {
                network,
                machines: vec![old.clone(), next.clone()],
            },
            templates: BTreeMap::from([(
                template,
                BTreeMap::from([(
                    4,
                    Manifest {
                        resources: Profile {
                            startup: Resources {
                                cpu_millis: 2_000,
                                memory_mib: 2_048,
                            },
                            steady: Resources {
                                cpu_millis: 1_000,
                                memory_mib: 1_024,
                            },
                        },
                    },
                )]),
            )]),
            latest: BTreeMap::from([(next.id, now)]),
        };
        let row = |phase: &str, revision: u64| {
            let copy: Replica = serde_json::from_value(json!({
                "id":InstanceId::generate(), "group_id":GroupId::generate(),
                "node_id":old.id, "generation":1, "port":25610,
                "intent":"stop", "phase":phase, "revision":revision
            }))
            .unwrap();
            Reservation::new(&copy, template)
                .into_iter()
                .collect::<Vec<_>>()
        };
        assert_eq!(
            survey.estimate(&row("starting", 4), now),
            Some(Space::Processor)
        );
        assert_eq!(
            survey.estimate(&row("draining", 4), now),
            Some(Space::Available(2))
        );
        assert_eq!(
            survey.estimate(&row("saving", 4), now),
            Some(Space::Available(2))
        );
        assert_eq!(
            survey.estimate(&row("stopped", 4), now),
            Some(Space::Available(4))
        );
        assert_eq!(
            survey.estimate(&row("failed", 4), now),
            Some(Space::Available(4))
        );
        assert_eq!(survey.estimate(&row("ready", 5), now), None);
    }
}
