//! The only machine of a network, beside the servers that run on it. Its load
//! stands in the line above the list, and its servers are the list itself, so
//! the panel holds what neither of them says.
use super::*;

/// The figures without the bars: how much of the machine Atoll may use.
#[component]
fn Allowance(machine: Machine, sample: Option<Sample>) -> Element {
    let allowance = machine.capacity.after(machine.headroom);
    let share = sample
        .as_ref()
        .map(|last| allowed_share(&last.heartbeat, allowance));
    rsx! {
        if let (Some(last), Some((processor, memory))) = (sample, share) {
            p { strong { "Processor" } " · {processor}" }
            p { strong { "Memory" } " · {memory}" }
            if !recent(last.at, Timestamp::now()) {
                p { class:"machine-note", "Last heard " Ago { at:last.at.to_string() } }
            }
        } else {
            p { "Atoll may use {allowance.allowance()} for servers." }
        }
    }
}

#[component]
pub(crate) fn ComputerPanel(network: NetworkId, on_close: EventHandler<()>) -> Element {
    let session = use_context::<Session>();
    let (data, mut refresh) = use_poll(15_000, move |client| async move {
        directory(&client, network).await
    });
    let mut panel = use_signal(|| None::<Panel>);
    let mut proposal = use_signal(|| None::<Proposal>);
    let on_edit = use_callback(move |request| panel.set(Some(Panel::Settings(request))));
    let on_review = use_callback(move |request| proposal.set(Some(request)));
    let on_add = use_callback(move |()| panel.set(Some(Panel::Enrol)));
    let back = use_callback(move |()| panel.set(None));
    let can_add = allowed(session, "node.register");
    use_actions(
        can_add
            .then(|| Action::callback("Add a machine", "Connect a computer", Glyph::Plus, on_add))
            .into_iter()
            .collect(),
    );
    let data = data.read();
    let Some(directory) = &data.value else {
        return rsx! {
            SidePanel { title:"Machine", on_close,
                if let Some(error) = &data.error {
                    Trouble { title:"Couldn’t load the machine", body:failure(error), on_retry:move |_| refresh.restart() }
                } else { Waiting { what:"machine" } }
            }
        };
    };
    let [machine] = directory.machines.as_slice() else {
        return rsx! {
            SidePanel { title:"Machines", on_close,
                p { "The machines of this network changed." }
                Link { to:Route::machines(Some(network)), "Open machines" }
            }
        };
    };
    let connected = session.connected() && data.error.is_none();
    let overall = directory.overall_limit();
    let health = !machine.pending && allowed(session, "node.health");
    rsx! {
        match panel() {
            Some(Panel::Enrol) if can_add => rsx! {
                Enrol { network, can_issue:allowed(session,"token.create"), on_close:back }
            },
            Some(Panel::Settings(request)) if allowed(session, request.operation()) => rsx! {
                Editor { key:"{request.key()}", network, current:request.current(directory), request:request.clone(),
                    connected, on_close:back, on_review }
            },
            _ => rsx! {
                SidePanel { title:machine.name.clone(), on_close,
                    div { class:"ui-stack",
                        if let Some(at) = data.stale_since() {
                            live::RefreshNotice { last_success:at, on_retry:move |_| refresh.restart() }
                        }
                        if machine.pending { p { "Waiting for setup." } }
                        if machine.cordoned { p { "Takes no new servers. The ones on it keep running." } }
                        if health { Load { network, machine:machine.clone() } }
                        else { Allowance { machine:machine.clone(), sample:None } }
                        if let Some(budget) = &overall { {overall_line(budget)} }
                        MachineActions { network, machine:machine.clone(), connected, on_edit, on_review, overall:overall.clone(), on_add }
                        {technical(network, std::slice::from_ref(machine))}
                    }
                }
            },
        }
        if let Some(request) = proposal() && allowed(session, request.operation) {
            ChangeDialog { client:session.client, proposal:request, connected,
                on_close:move |_| proposal.set(None),
                on_applied:move |_| { panel.set(None); refresh.restart(); } }
        }
    }
}

#[component]
fn Load(network: NetworkId, machine: Machine) -> Element {
    let id = machine.id;
    let (sample, mut refresh) = use_poll(15_000, move |client| async move {
        latest(&client, network, id).await
    });
    let sample = sample.read();
    match (&sample.value, &sample.error) {
        (Some(last), _) => rsx! {
            if last.is_none() { p { "This machine hasn’t checked in yet." } }
            Allowance { machine, sample:last.clone() }
        },
        (_, Some(error)) => rsx! {
            Trouble { title:"Couldn’t read this machine’s load", body:failure(error), on_retry:move |_| refresh.restart() }
        },
        _ => rsx! { Waiting { what:"processor and memory" } },
    }
}
