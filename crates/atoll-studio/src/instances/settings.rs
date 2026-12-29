//! Group policy settings. Editing the normal limits must preserve a custom
//! counter and any scheduled minimums. A temporary count has its own action.
use atoll_types::{GroupId, InstanceId, NetworkId, Timestamp};
use atoll_ui::{
    Button, NumberField, Switch, format_number, format_quantity,
    page::{Ago, SidePanel, Trouble},
};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{
    GroupInfo, Proposal, detail::scope, failure, groups::allowed, read, scaling::Scaling,
    summary::GroupRow,
};
use crate::{control::Policy, live, workspace::Session};

#[derive(Clone, Debug, PartialEq)]
struct Rules {
    automatic: bool,
    maximum: String,
    minimum: String,
    ready: String,
    spare: String,
    idle: String,
    fixed: String,
}

impl Rules {
    fn new(info: &GroupInfo) -> Self {
        let (automatic, ready, max, fixed) = match info.policy {
            Policy::Fixed { replicas } => (false, 0, replicas.max(1), replicas),
            Policy::ReadyBuffer { ready, max } => (true, ready, max, ready),
        };
        let counter = info.counter.as_ref();
        Self {
            automatic,
            maximum: max.to_string(),
            ready: ready.to_string(),
            fixed: fixed.to_string(),
            minimum: counter.map_or(0, |c| c.minimum).to_string(),
            spare: counter.map_or(0, |c| c.burst).to_string(),
            idle: info
                .dev_idle_seconds
                .unwrap_or_else(|| counter.map_or(300, |c| c.idle_seconds))
                .to_string(),
        }
    }

    fn input(&self, network: NetworkId, group: &GroupInfo) -> Result<Value, &'static str> {
        let number = |value: &str| {
            value
                .parse::<u32>()
                .ok()
                .filter(|n| *n <= 4096)
                .ok_or("Use a whole number from 0 to 4,096 for each copy count.")
        };
        let seconds = || {
            self.idle
                .parse::<u32>()
                .ok()
                .filter(|n| (1..=86400).contains(n))
                .ok_or("Use a whole number from 1 to 86,400 seconds.")
        };
        let mut input = json!({"network_id":network,"group_id":group.id,"counter":null});
        let dev = group.kind.as_deref() == Some("dev");
        if dev {
            input["dev_idle_seconds"] = json!(seconds()?);
        }
        let current = group.counter.as_ref();
        if self.automatic {
            let ready = number(&self.ready)?;
            let max = number(&self.maximum)?;
            let min = number(&self.minimum)?;
            if max == 0 || ready > max || min > max {
                return Err(
                    "The maximum must be at least one and cover both the minimum and the copies kept ready.",
                );
            }
            if current.is_some_and(|c| {
                c.schedule
                    .iter()
                    .any(|w| w["minimum"].as_u64().is_some_and(|n| n > u64::from(max)))
            }) {
                return Err("Raise the maximum to cover the scheduled minimums.");
            }
            input["policy"] = json!({"ready_buffer":{"ready":ready,"max":max}});
            if !dev {
                let burst = self
                    .spare
                    .parse::<u32>()
                    .map_err(|_| "Use a whole number for the places to keep free.")?;
                let unit = current.map_or("players", |c| c.unit.as_str());
                let schedule = current.map_or(&[][..], |c| c.schedule.as_slice());
                input["counter"] = json!({"unit":unit,"minimum":min,"burst":burst,"idle_seconds":seconds()?,"schedule":schedule});
            }
        } else {
            if current.is_some_and(|c| !c.schedule.is_empty()) {
                return Err(
                    "Remove the scheduled minimums in the developer console before switching to a fixed number.",
                );
            }
            input["policy"] = json!({"fixed":{"replicas":number(&self.fixed)?}});
        }
        Ok(input)
    }
}

pub(super) fn sentence(group: &GroupInfo) -> String {
    match group.policy {
        Policy::Fixed { replicas: 0 } => "Atoll keeps this server stopped.".to_owned(),
        Policy::Fixed { replicas } => format!(
            "Atoll keeps {} running.",
            format_quantity(replicas as usize, "copy", "copies")
        ),
        Policy::ReadyBuffer { ready, max } => {
            let counter = group.counter.as_ref();
            let minimum = counter.map_or(0, |c| c.minimum);
            let spare = counter.map_or(0, |c| c.burst);
            let unit = counter.map_or("players", |c| c.unit.as_str());
            let mut description = format!(
                "Atoll can run up to {}.",
                format_quantity(max as usize, "copy", "copies")
            );
            if minimum > 0 {
                description.push_str(&format!(" Keep at least {minimum} running."));
            }
            if ready > 0 {
                description.push_str(&format!(
                    " Keep {} ready.",
                    format_quantity(ready as usize, "empty copy", "empty copies")
                ));
            }
            if spare > 0 {
                description.push_str(&format!(" {}", threshold(unit, spare)));
            }
            if minimum == 0 && ready == 0 && spare == 0 {
                description.push_str(" The server can sleep when empty.");
            }
            description
        }
    }
}

fn threshold(unit: &str, count: u32) -> String {
    let noun = match (unit, count) {
        ("players", 1) => "seat",
        ("players", _) => "seats",
        ("exclusive_rounds", _) => "rounds",
        _ => unit,
    };
    let verb = if count == 1 { "is" } else { "are" };
    format!("Start another one when fewer than {count} {noun} {verb} free.")
}

/// One server that always runs is what everybody expects, so it needs no line.
pub(super) fn policy_line(group: &GroupInfo) -> Option<String> {
    if let Some(manual) = group.manual.filter(|m| m.expires_at > Timestamp::now()) {
        return Some(format!(
            "Temporarily set to {}.",
            format_number(manual.replicas)
        ));
    }
    match group.policy {
        Policy::Fixed { replicas: 1 } => None,
        Policy::Fixed { replicas: 0 } => Some("Atoll keeps this server stopped.".into()),
        Policy::Fixed { replicas } => {
            Some(format!("Atoll keeps {} running.", format_number(replicas)))
        }
        Policy::ReadyBuffer { ready: 0, max: 1 }
            if group.counter.as_ref().is_none_or(|c| c.minimum == 0) =>
        {
            Some("Runs only while it is needed.".into())
        }
        Policy::ReadyBuffer { max, .. } => Some(format!(
            "Atoll decides how many run, up to {}.",
            format_number(max)
        )),
    }
}

#[component]
pub(super) fn Settings(
    network: NetworkId,
    row: GroupRow,
    copy: Option<InstanceId>,
    enabled: bool,
    on_close: EventHandler<()>,
    on_review: EventHandler<Proposal>,
) -> Element {
    let session = use_context::<Session>();
    let group = &row.group;
    let pending = group.rollout.as_ref().is_some_and(|r| r.pending());
    let writable = allowed(&session, "group.scaling.set") && !pending;
    rsx! {
        SidePanel { title:"How many run?", on_close,
            div { class:"servers-form",
                if copy.is_some() {
                    p { "These settings apply to all copies of {group.name}." }
                }
                // The rules of a game say how many can play.
                if row.game.is_none() {
                    p { class:"servers-note", "{format_number(group.capacity.players)} seats per copy. A different limit needs a new server." }
                }
                if let Some(manual) = group.manual.filter(|m| m.expires_at > Timestamp::now()) {
                    p { "The usual rules return " Ago { at:manual.expires_at.to_string() } "." }
                }
                if pending { p { "Wait for the current update to finish before changing these rules." } }
                if writable {
                    PolicyEditor { network,row:row.clone(),enabled,on_review }
                } else {
                    p { "{sentence(group)}" }
                    if let Some(seconds) = group.dev_idle_seconds {
                        p { "Stops after {seconds} seconds empty." }
                    }
                }
                if group.kind.as_deref() == Some("lobby") && allowed(&session,"queue.settings.get")
                    && allowed(&session,"queue.settings.set") {
                    crate::queues::LobbyHelp { network,scope:scope(network,&row,None),enabled,on_review }
                }
            }
        }
    }
}

#[component]
pub(super) fn Placement(network: NetworkId, row: GroupRow) -> Element {
    let session = use_context::<Session>();
    let group = &row.group;
    let pending = group.rollout.as_ref().is_some_and(|r| r.pending());
    rsx! {
        if let Some(placement) = &group.placement { {placement.render()} }
        if let Some(counter) = &group.counter {
            for window in &counter.schedule {
                p { "Scheduled minimum of {window[\"minimum\"]} from "
                    Ago { at:window["start"].as_str().unwrap_or_default().to_owned() } " to "
                    Ago { at:window["end"].as_str().unwrap_or_default().to_owned() } }
            }
        }
        if allowed(&session,"group.scaling.plan") && !pending {
            Forecast { network,group:group.id }
        }
    }
}

#[component]
fn PolicyEditor(
    network: NetworkId,
    row: GroupRow,
    enabled: bool,
    on_review: EventHandler<Proposal>,
) -> Element {
    let mut original = use_signal(|| row.group.clone());
    let mut rules = use_signal(|| Rules::new(&row.group));
    // A successful save, or a refresh of an untouched form, should adopt
    // the server's normalized values. Preserve a competing unsaved edit.
    use_effect(use_reactive((&row.group,), move |(latest,)| {
        let previous = original.peek().clone();
        let draft = rules.peek().clone();
        let next = Rules::new(&latest);
        if (previous.policy != latest.policy
            || previous.counter != latest.counter
            || previous.dev_idle_seconds != latest.dev_idle_seconds)
            && (draft == Rules::new(&previous)
                || draft
                    .input(network, &previous)
                    .is_ok_and(|wanted| next.input(network, &latest).as_ref() == Ok(&wanted)))
        {
            rules.set(next);
            original.set(latest);
        }
    }));
    let group = &row.group;
    let saved = original.read();
    let changed = saved.policy != group.policy
        || saved.counter != group.counter
        || saved.dev_idle_seconds != group.dev_idle_seconds;
    let dev = group.kind.as_deref() == Some("dev");
    let draft = rules();
    let unit = group
        .counter
        .as_ref()
        .map_or("players", |c| c.unit.as_str());
    let input = draft.input(network, group);
    let unchanged = input == Rules::new(group).input(network, group);
    let request = input.as_ref().ok().map(|input| Proposal {
        operation: "group.scaling.set",
        title: format!("Save rules for {}", group.name),
        scope: scope(network, &row, None),
        destructive: false,
        input: input.clone(),
    });
    let reset = row.group.clone();
    rsx! {
        div { class:"servers-form",
            if changed {
                p { role:"status", "The saved rules changed. Reload them before editing again." }
                div { Button { label:"Reload rules", on_press:move |_| { rules.set(Rules::new(&reset)); original.set(reset.clone()); } } }
            } else {
                if !dev {
                    Switch { id:"server-automatic",label:"Let Atoll decide",
                        checked:draft.automatic,on_toggle:move |enabled| rules.write().automatic=enabled }
                }
                if draft.automatic {
                    div { class:"servers-fields",
                        if !dev {
                            NumberField { id:"server-minimum",label:"At least",max:4096,value:draft.minimum.clone(),
                                on_edit:move |n| rules.write().minimum=n }
                        }
                        NumberField { id:"server-maximum",label:"At most",min:1,max:4096,value:draft.maximum,
                            on_edit:move |n| rules.write().maximum=n }
                    }
                    if !dev {
                        NumberField { id:"server-spare",label:"Start another one when fewer than",
                            unit: if unit=="players" { "seats are free".to_owned() } else { format!("{} are free", unit.replace('_', " ")) },
                            value:draft.spare.clone(),on_edit:move |n| rules.write().spare=n }
                    }
                    if !dev && draft.spare == "0" && draft.ready == "0" && draft.minimum == "0" {
                        p { "This server can sleep when empty." }
                    }
                } else {
                    NumberField { id:"server-usual",label:"Copies",max:4096,value:draft.fixed,
                        on_edit:move |n| rules.write().fixed=n }
                }
                if draft.automatic || dev {
                    details {
                        summary { "When empty" }
                        div { class:"servers-form",
                            if !dev {
                                NumberField { id:"server-ready",label:"Empty copies kept ready",max:4096,value:draft.ready.clone(),
                                    on_edit:move |n| rules.write().ready=n }
                            }
                            NumberField { id:"server-idle",label:"Wait before stopping an empty copy",unit:"seconds",min:1,max:86400,
                                value:draft.idle,on_edit:move |n| rules.write().idle=n }
                        }
                    }
                }
                if let Err(message) = input { p { role:"alert","{message}" } }
                div { Button { id:"server-save", label:"Save",disabled:!enabled || unchanged || request.is_none(),
                    on_press:move |_| if let Some(change) = request.clone() { on_review.call(change); } } }
            }
        }
    }
}

#[component]
fn Forecast(network: NetworkId, group: GroupId) -> Element {
    let (forecast, mut refresh) = super::polling::use_poll(15_000, move |client| async move {
        let input = json!({"network_id":network,"group_id":group});
        read::<Scaling>(&client, "group.scaling.plan", &input).await
    });
    let state = forecast.read();
    rsx! {
        if let Some(at)=state.stale_since(){live::RefreshNotice {last_success:at,on_retry:move |_|refresh.restart()}}
        match (&state.value,&state.error) {
            (Some(view),_)=>rsx!{p { "Additional cost · {view.cost()}" } {view.render()}},
            (_,Some(error))=>rsx! {Trouble {title:"Couldn’t load the estimate",body:failure(error),on_retry:move |_|refresh.restart()}},
            _=>rsx!{}
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::super::tests::group;
    use super::*;

    #[test]
    fn a_failed_refresh_blocks_review_without_resetting_the_edited_count() {
        use crate::route_tests::interact;
        use atoll_types::{ApiError, ErrorCode};

        let mut dom = VirtualDom::new(|| {
            let network = use_hook(NetworkId::generate);
            let saved = use_hook(super::super::tests::row);
            let mut answer = use_signal(|| {
                let mut data = live::Kept::default();
                data.update(Ok(saved.clone()));
                data
            });
            let mut reviewed = use_signal(String::new);
            let current = answer.read();
            rsx! {
                button { id:"lose-connection", onclick:move |_| {
                    answer.write().update(Err(ApiError::new(ErrorCode::Unavailable,"Offline")));
                }, "Disconnect" }
                if let Some(at)=current.stale_since() {
                    live::RefreshNotice { last_success:at, on_retry:move |_|answer.write().update(Ok(saved.clone())) }
                }
                if let Some(row)=&current.value {
                    PolicyEditor { network,row:row.clone(),enabled:current.error.is_none(),
                        on_review:move |change:Proposal| reviewed.set(change.input["policy"]["fixed"]["replicas"].to_string()) }
                }
                output { "Reviewed {reviewed}" }
            }
        });
        dom.rebuild_in_place();
        interact(&mut dom, "server-usual", Some("17"));
        interact(&mut dom, "lose-connection", None);
        let stale = dioxus::ssr::render(&dom);
        assert!(stale.contains("Couldn’t refresh"));
        assert!(
            stale
                .split('<')
                .any(|tag| tag.contains("id=\"server-save\"")
                    && tag.split('>').next().unwrap().contains("disabled"))
        );
        crate::machines::tests::press(&mut dom, "Try again");
        interact(&mut dom, "server-save", None);
        let recovered = dioxus::ssr::render(&dom);
        assert!(recovered.contains("Reviewed 17") && !recovered.contains("Couldn’t refresh"));
    }

    #[test]
    fn the_policy_line_is_silent_about_one_server_that_always_runs() {
        let mut info = group(GroupId::generate());
        info.policy = Policy::Fixed { replicas: 1 };
        assert_eq!(policy_line(&info), None);
        info.manual = Some(crate::control::Override {
            replicas: 1,
            expires_at: Timestamp::now()
                .checked_add(std::time::Duration::from_secs(60))
                .unwrap(),
        });
        assert_eq!(policy_line(&info).unwrap(), "Temporarily set to 1.");
        info.manual = None;
        info.policy = Policy::Fixed { replicas: 2 };
        assert_eq!(policy_line(&info).unwrap(), "Atoll keeps 2 running.");
        info.policy = Policy::ReadyBuffer { ready: 0, max: 1 };
        assert_eq!(policy_line(&info).unwrap(), "Runs only while it is needed.");
    }

    #[test]
    fn changing_the_buffer_preserves_the_counter_and_scheduled_minimums() {
        let network = NetworkId::generate();
        let mut info = group(GroupId::generate());
        info.policy = Policy::ReadyBuffer { ready: 1, max: 5 };
        let schedule = json!([{"minimum":3,"weekdays":[2],"start":600,"end":660}]);
        info.counter = Some(serde_json::from_value(json!({"unit":"exclusive_rounds","minimum":1,"burst":2,"idle_seconds":300,"schedule":schedule})).unwrap());
        let mut rules = Rules::new(&info);
        rules.spare = "3".into();
        let input = rules.input(network, &info).unwrap();
        assert_eq!(input["counter"]["schedule"], schedule);
        assert_eq!(input["counter"]["unit"], "exclusive_rounds");
        assert_eq!(input["counter"]["burst"], 3);
        rules.maximum = "2".into();
        assert!(rules.input(network, &info).is_err());
        rules.automatic = false;
        assert!(rules.input(network, &info).is_err());
    }

    #[test]
    fn seat_threshold_and_sleep_use_the_values_being_saved() {
        let network = NetworkId::generate();
        let info = group(GroupId::generate());
        let mut rules = Rules::new(&info);
        rules.automatic = true;
        rules.spare = "10".into();
        let input = rules.input(network, &info).unwrap();
        assert_eq!(input["counter"]["burst"], 10);
        assert_eq!(input["counter"]["unit"], "players");
        assert_eq!(input["policy"]["ready_buffer"]["ready"], 0);
        assert_eq!(
            threshold("players", 10),
            "Start another one when fewer than 10 seats are free."
        );
        rules.idle = "0".into();
        assert!(rules.input(network, &info).is_err());
    }
}
