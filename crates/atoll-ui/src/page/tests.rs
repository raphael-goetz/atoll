use super::*;

#[test]
fn connected_steps_keep_their_order_and_expose_native_disclosures() {
    let html = render(|| {
        rsx! {
            StepList { label: "Round",
                ConnectedStep { number: 1, sentence: "When a round ends" }
                ConnectedStep { number: 2, sentence: "Check who won", status: "Changed here",
                    Button { label: "Use original" }
                }
            }
        }
    });
    assert!(html.contains("aria-label=\"Round\""));
    assert_eq!(html.matches("<summary").count(), 1);
    assert!(html.find("When a round ends") < html.find("Check who won"));
    assert!(html.contains("Changed here") && html.contains("Use original"));
}

#[test]
fn loading_is_announced_immediately_and_only_slow_reads_become_visible() {
    let markup = dioxus::ssr::render_element(rsx! { Waiting { what: "maps" } });
    assert!(markup.contains("role=\"status\"") && markup.contains("Loading maps"));
    let css = crate::stylesheet();
    assert!(css.contains(".ui-skeleton,.ui-spinner,.ui-loading,.ui-page-wait"));
    assert!(css.contains("animation:ui-show-loading 100ms ease-out 300ms backwards"));
    assert!(css.contains("animation:ui-show-loading 0s 300ms backwards !important"));
}

fn render(view: fn() -> Element) -> String {
    let mut dom = VirtualDom::new(view);
    dom.rebuild_in_place();
    dioxus::ssr::render(&dom)
}

#[test]
fn a_pending_summary_reserves_one_line_but_an_absent_summary_takes_none() {
    let head = |known: bool| {
        dioxus::ssr::render_element(rsx! {
            PageHead { title: "Hill", summary: rsx! {
                if known { StateText { mood: Mood::Good, text: "Open, nobody playing" } }
            } }
        })
    };
    let pending = head(false);
    let ready = head(true);
    for html in [&pending, &ready] {
        assert_eq!(html.matches("class=\"ui-page-summary\"").count(), 1);
    }
    assert!(!pending.contains("nobody playing") && ready.contains("nobody playing"));
    let rule = CSS
        .split_once(".ui-page-summary {")
        .unwrap()
        .1
        .split_once('}')
        .unwrap()
        .0;
    assert!(rule.contains("min-block-size:1lh"));
    assert!(!render(|| rsx! { PageHead { title:"Games" } }).contains("ui-page-summary"));
}

#[test]
fn lists_and_details_keep_real_links_and_only_announce_outstanding_work() {
    let html = render(|| {
        rsx! {
            PageHead { title: "Harbor", back: BackLink { label: "Servers".into(), href: "/groups".into() },
                summary: rsx! { StateText { mood: Mood::Good, text: "Running" } } }
            PageTabs { label: "Players", current: "/players", tabs: vec![
                PageTab { label: "Everyone".into(), href: "/players".into(), waiting: 0 },
                PageTab { label: "Support".into(), href: "/support".into(), waiting: 3 },
            ] }
            Row { title: "Harbor 1", href: "/groups/one", detail: "Ready" }
            ThingCard { title: "Island", href: "/games/island", actions: rsx! { Button { label: "Open" } } }
            Figure { value: "0", label: "players online" }
        }
    });
    for path in [
        "/groups",
        "/players",
        "/support",
        "/groups/one",
        "/games/island",
    ] {
        assert!(html.contains(&format!("href=\"{path}\"")));
    }
    assert_eq!(html.matches("aria-current=\"page\"").count(), 1);
    assert_eq!(html.matches(" waiting").count(), 1);
    assert!(html.contains("Running") && html.contains("players online"));
    assert!(!html.contains("No samples"));
}

#[test]
fn a_wrapped_card_name_keeps_the_dot_on_the_line_it_ends() {
    let html = render(|| rsx! { ThingCard { title: "Blue key · Diamond", href: "/content" } });
    assert!(html.contains("Blue key\u{a0}· Diamond"));
}

#[test]
fn on_a_phone_the_menu_shares_the_line_of_the_title() {
    let phone = CSS.split_once("@media (width < 768px)").unwrap().1;
    assert!(phone.contains(
        ".ui-page-head:has(> .ui-page-actions > .ui-menu-root > .ui-menu-target > .ui-menu-trigger[data-square])"
    ));
    let html = render(|| {
        rsx! {
            PageHead { title: "Hill", actions: rsx! {
                Button { label: "Open to players" }
                crate::DropdownMenu { id: "more", label: "⋯", subject: "Hill", items: vec![], on_select: |_| {} }
            } }
        }
    });
    let menu = html.split_once("ui-page-actions").unwrap().1;
    assert!(menu.contains("ui-menu-root") && menu.contains("data-square=\"true\""));
}

#[test]
fn first_step_guards_pending_actions_and_marks_the_selected_choice() {
    let html = render(|| {
        rsx! {
            Steps { title: "New game", step: 1, of: 2, next: "Create", pending: "Creating",
                on_next: |_| {}, on_cancel: |_| {}, on_back: |_| {},
                Choice { title: "Island", detail: "A quiet start", selected: true, on_select: |_| {} }
            }
        }
    });
    assert!(html.contains("Step 1 of 2") && !html.contains("Back"));
    assert!(html.contains("aria-pressed=\"true\""));
    assert!(html.contains("aria-busy=\"true\"") && html.contains("Creating"));
}

#[test]
fn a_step_names_its_problem_beside_the_buttons_and_drops_ways_that_lead_nowhere() {
    let html = render(|| {
        rsx! {
            Steps { title: "New game", step: 3, of: 3, next: "Done", can_go_back: false, can_cancel: false,
                problem: "Copy it first.", on_next: |_| {}, on_cancel: |_| {}, on_back: |_| {}, p { "Long text" } }
        }
    });
    let (body, footer) = html.split_once("Copy it first.").unwrap();
    assert!(body.contains("Long text") && footer.contains("Done"));
    assert!(!html.contains("Cancel") && !html.contains(">Back<"));
}

#[test]
fn ordinary_disclosures_and_error_codes_do_not_need_the_technical_preference() {
    fn example() -> Element {
        rsx! {
            Details { label: "Technical details", "Machine ID" }
            Details { label: "More options", "Change a rule" }
            Details { label: "Technical details", error: true, "Failure code" }
        }
    }
    let hidden = render(example);
    assert!(!hidden.contains("Machine ID"));
    assert!(hidden.contains("Change a rule") && hidden.contains("Failure code"));
    let shown = render(|| {
        use_context_provider(|| TechnicalDetails(Signal::new(true)));
        example()
    });
    assert!(shown.contains("Machine ID"));
}

#[test]
fn failures_offer_retry_and_keep_the_code_in_a_closed_disclosure() {
    let html = render(|| {
        rsx! {
            Waiting { what: "players" }
            Trouble { title: "Couldn’t load players", body: "Check your connection.", code: "Unavailable", on_retry: |_| {} }
        }
    });
    assert!(html.contains("Loading players") && html.contains("Try again"));
    let (_, details) = html.split_once("<details").unwrap();
    assert!(!details.split_once('>').unwrap().0.contains("open"));
    assert!(details.contains("Technical details") && details.contains("Unavailable"));
}

#[test]
fn events_keep_their_age_for_a_day_then_show_the_local_date() {
    let local = || "2026-03-01".to_string();
    assert_eq!(event_time(21 * 60, local), "21 minutes ago");
    assert_eq!(event_time(86_399, local), "23 hours ago");
    assert_eq!(event_time(86_400, local), "2026-03-01");
    assert_eq!(event_time(-60, local), "in 1 minute");
}

#[test]
fn relative_times_change_units_and_direction() {
    assert_eq!(relative_time(-1), "in less than a minute");
    assert_eq!(relative_time(0), "just now");
    assert_eq!(relative_time(59), "just now");
    assert_eq!(relative_time(60), "1 minute ago");
    assert_eq!(relative_time(720), "12 minutes ago");
    assert_eq!(relative_time(-3600), "in 1 hour");
    assert_eq!(relative_time(172800), "2 days ago");
}
