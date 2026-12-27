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
    at: Option<Timestamp>,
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
            at: replica.base.runtime_at,
        })
    }
}

#[derive(Deserialize)]
struct Template {
    id: TemplateId,
    revisions: BTreeMap<u64, Manifest>,
}

#[derive(Deserialize)]
struct Manifest {
    resources: Profile,
}

#[derive(Deserialize)]
struct Profile {
    startup: Resources,
    steady: Resources,
}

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
    fn estimate(&self, reservations: &[Reservation], now: Timestamp) -> Option<Space> {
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
        for machine in &self.directory.machines {
            if machine.pending
                || machine.cordoned
                || !self
                    .latest
                    .get(&machine.id)
                    .is_some_and(|at| recent(*at, now))
            {
                continue;
            }
            ready = true;
            let &(free, ports) = hosts.get(&machine.id)?;
            if ports > 0 {
                available_ports = true;
                most_memory = most_memory.max(free.memory_mib.min(network.memory_mib));
                most_cpu = most_cpu.max(free.cpu_millis.min(network.cpu_millis));
            }
            room = room.saturating_add(slots(free).min(ports));
        }
        let room = room.min(slots(network));
        Some(if room > 0 {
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
        })
    }
}

async fn survey(
    client: Client,
    network: NetworkId,
    active: BTreeMap<NodeId, Timestamp>,
) -> Result<Survey, ApiError> {
    let directory = directory(&client, network).await?;
    let templates = list::<Template>(&client, "template.list", json!({"network_id":network}))
        .await?
        .into_iter()
        .map(|t| (t.id, t.revisions))
        .collect();
    // instance.list already proves liveness on busy machines. Only read
    // the larger health histories for machines without a recent sample.
    let mut reports = active;
    for machine in &directory.machines {
        if machine.pending
            || machine.cordoned
            || reports
                .get(&machine.id)
                .is_some_and(|at| recent(*at, Timestamp::now()))
        {
            continue;
        }
        if let Some(sample) = latest(&client, network, machine.id).await? {
            reports.insert(machine.id, sample.at);
        }
    }
    Ok(Survey {
        directory,
        latest: reports,
        templates,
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

#[component]
pub(crate) fn Room(network: NetworkId, reservations: Vec<Reservation>, upgrading: bool) -> Element {
    let session = use_context::<Session>();
    if !["node.list", "node.health", "network.list", "template.list"]
        .iter()
        .all(|op| allowed(session, op))
    {
        return rsx! { p { class: "machine-note", "Ask an administrator how much room is left on the machines." } };
    }
    // A stopped writer can still hold a port and the replacement's startup
    // reservation during an in-place upgrade. Do not promise this space.
    if upgrading {
        return rsx! { p { class: "machine-note", "Atoll will check for more room when the update finishes." } };
    }
    rsx! { Estimate { key: "{network}", network, reservations } }
}

#[component]
fn Estimate(network: NetworkId, reservations: Vec<Reservation>) -> Element {
    let session = use_context::<Session>();
    let active = use_memo(use_reactive((&reservations,), |(rows,)| {
        let mut active = BTreeMap::new();
        for row in rows {
            if let Some(at) = row.at {
                let latest = active.entry(row.node).or_insert(at);
                *latest = at.max(*latest);
            }
        }
        active
    }));
    let (survey, mut refresh) =
        use_poll(move |client| survey(client, network, active.peek().clone()));
    rsx! {
        match &*survey.read() {
            ReadState::Ready(data) => match data.estimate(&reservations, Timestamp::now()) {
                Some(space) => {
                    let (message, link) = space.explain(data.directory.machines.len(), reservations.len());
                    let can_edit = match space {
                        Space::Ports => allowed(session,"node.ports.set"),
                        Space::NoHost => true,
                        _ => allowed(session,"node.resources.set") || allowed(session,"network.resources.set"),
                    };
                    rsx! {
                        p { class: "machine-note",
                            title: "Estimate for bundled servers starting one at a time, based on processor, memory and game ports. Individual server requirements can vary.",
                            "{message}"
                            if let Some(label) = link {
                                " "
                                Button { variant: ButtonVariant::Link, label: if can_edit { label } else { "View machines" },
                                    href: Route::machines(Some(network)).to_string(), shell_link: true }
                            }
                        }
                    }
                },
                None => rsx! {
                    p { class: "machine-note", "Waiting for the latest server sizes to estimate room." }
                },
            },
            ReadState::Failed { message } => rsx! {
                Trouble { title: "Couldn’t check how much room is left", body: message.clone(), on_retry: move |_| refresh.restart() }
            },
            ReadState::Stale { .. } => rsx! {
                p { class: "machine-note", "Couldn’t refresh the room estimate. "
                    Button { label: "Try again", variant: ButtonVariant::Link, on_press: move |_| refresh.restart() }
                }
            },
            _ => rsx! { Waiting { what: "room for more servers" } }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use atoll_types::InstanceId;

    use super::*;
    use crate::machines::tests::{budget, machine};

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
        assert_eq!(survey.estimate(&[], now), Some(Space::Available(3)));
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
