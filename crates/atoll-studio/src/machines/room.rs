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

impl Survey {
    fn estimate(&self, reservations: &[Reservation], now: Timestamp) -> Option<(usize, u32)> {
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
        let mut count = 0;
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
            count += 1;
            let &(free, ports) = hosts.get(&machine.id)?;
            room = room.saturating_add(slots(free).min(ports));
        }
        Some((count, room.min(slots(network))))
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

fn sentence(machines: usize, room: u32) -> String {
    let where_ = if machines == 1 {
        "on one machine".to_owned()
    } else {
        format!("across {} machines", format_number(machines))
    };
    match (machines, room) {
        (0, _) => "No machine is ready to start another server.".into(),
        (_, 0) => "There isn’t room to start another server.".into(),
        (_, 1) => format!("There’s room for one more server {where_}."),
        _ => format!(
            "There’s room for about {} more servers {where_}.",
            format_number(room)
        ),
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
                Some((machines, room)) => rsx! {
                    p { class: "machine-note",
                        title: "Estimate for bundled servers starting one at a time, based on processor, memory and game ports. Individual server requirements can vary.",
                        "{sentence(machines, room)}" }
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
        assert_eq!(survey.estimate(&[], now), Some((2, 3)));
        survey.directory.network.budget.cpu_millis = 2_000;
        assert_eq!(survey.estimate(&[], now), Some((2, 2)));
        survey.directory.machines[0].cordoned = true;
        assert_eq!(survey.estimate(&[], now), Some((1, 1)));
        survey.directory.machines[1].pending = true;
        assert_eq!(survey.estimate(&[], now), Some((0, 0)));
        survey.directory.machines[1].pending = false;
        let later = now.checked_add(Duration::from_secs(30)).unwrap();
        assert_eq!(survey.estimate(&[], later), Some((0, 0)));
        assert_eq!(
            survey.estimate(&[], later.checked_sub(Duration::from_millis(1)).unwrap()),
            Some((1, 1))
        );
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
        assert_eq!(survey.estimate(&row("starting", 4), now), Some((1, 0)));
        assert_eq!(survey.estimate(&row("draining", 4), now), Some((1, 2)));
        assert_eq!(survey.estimate(&row("saving", 4), now), Some((1, 2)));
        assert_eq!(survey.estimate(&row("stopped", 4), now), Some((1, 4)));
        assert_eq!(survey.estimate(&row("failed", 4), now), Some((1, 4)));
        assert_eq!(survey.estimate(&row("ready", 5), now), None);
    }
}
