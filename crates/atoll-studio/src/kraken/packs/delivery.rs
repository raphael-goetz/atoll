use super::*;

#[derive(Deserialize)]
struct Offer {
    packs: Vec<Download>,
}

#[derive(Deserialize)]
struct Download {
    name: String,
    url: String,
    size: u64,
    sha1: String,
}

#[derive(Deserialize, PartialEq)]
struct Sessions {
    attached: bool,
    rows: Vec<Response>,
}

#[derive(Deserialize, PartialEq)]
struct Response {
    session: String,
    push: String,
    phase: String,
    outcome: String,
    updated: atoll_types::Timestamp,
}

#[component]
fn Applications(log: Rc<Sessions>) -> Element {
    rsx! {
        div {class:"k-stack",
            if !log.attached{
                p {"No proxy observer is attached to this network."}
            }else if log.rows.is_empty(){
                p {"No recent offers for this release."}
            }else{
                p {class:"ui-caption","Latest client reports per push. The proxy keeps the most recent 512 pushes across releases until restart."}
                for item in &log.rows{
                    div {key:"{item.push}",class:"k-stack",
                        div {class:"ui-row",
                            Tag{label:item.outcome.clone(),tone:match item.outcome.as_str(){
                                "Loaded"=>TagTone::Green,
                                "Offered"|"Accepted"|"Downloaded"=>TagTone::Blue,
                                _=>TagTone::Amber,
                            }}
                            span {"{item.phase} · {item.updated}"}
                        }
                        details{class:"ui-disclosure",
                            summary {"Session {item.session.chars().take(12).collect::<String>()}"}
                            p {"Connection " code {"{item.session}"}}
                            p {"Push " code {"{item.push}"}}
                        }
                    }
                }
            }
        }
    }
}

#[component]
pub(super) fn Delivery(release: String, target: String) -> Element {
    let cms = use_context::<Cms>();
    let input = json!({"release":release,"target":target});
    let args = input.clone();
    let mut delivery = use_resource(move || {
        let input = input.clone();
        async move {
            (cms.session.client)()
                .read::<Offer>("pack.delivery", &input)
                .await
                .map(|r| r.output)
                .map_err(|e| failure(cms, e))
        }
    });
    let enabled = target == JAVA && can(cms, "pack.sessions");
    let mut sessions = use_resource(move || {
        let args = args.clone();
        async move {
            if !enabled {
                return None;
            }
            Some(
                (cms.session.client)()
                    .read::<Sessions>("pack.sessions", &args)
                    .await
                    .map(|r| Rc::new(r.output))
                    .map_err(|e| failure(cms, e)),
            )
        }
    });
    rsx! {
        div {class:"k-split",
            Card {title:"Published downloads",
                match delivery.read().as_ref(){
                    None=>rsx!{Spinner{label:"Loading public ZIPs…"}},
                    Some(Err(message))=>rsx!{p {role:"alert","{message}"} Button{label:"Retry downloads",on_press:move |_|delivery.restart()}},
                    Some(Ok(info))=>rsx!{
                        for layer in &info.packs {
                            div {class:"k-stack",
                                p {"{layer.name} · {atoll_ui::format_number(layer.size)} bytes"}
                                code {"{layer.url}"}
                                p {"Java SHA-1 " code {"{layer.sha1}"}}
                            }
                        }
                    },
                }
            }
            if enabled {
                Card {title:"Session applications",
                    Button{label:"Refresh applications",size:ControlSize::Small,icon:Glyph::Retry,on_press:move |_|sessions.restart()}
                    match sessions.read().as_ref(){
                        Some(Some(Ok(log)))=>rsx!{Applications{log:log.clone()}},
                        Some(Some(Err(message)))=>rsx!{p {role:"alert","{message}"}},
                        _=>rsx!{Spinner{label:"Reading client reports…"}},
                    }
                }
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    #[test]
    fn application_rows_show_real_outcomes_and_distinguish_disconnected_sources() {
        let render = |log| dioxus::ssr::render_element(rsx! {Applications{log:Rc::new(log)}});
        let empty = render(Sessions {
            attached: false,
            rows: Vec::new(),
        });
        assert!(empty.contains("No proxy observer"));
        let session = |id: &str, state: &str| Response {
            session: id.into(),
            push: format!("push-{id}"),
            outcome: state.into(),
            phase: "Configuration".into(),
            updated: atoll_types::Timestamp::now(),
        };
        let html = render(Sessions {
            attached: true,
            rows: vec![session("one", "Loaded"), session("two", "Declined")],
        });
        for cue in ["Loaded", "Declined", "push-one", "push-two"] {
            assert!(html.contains(cue));
        }
    }
}
