use super::*;

/// A page, list, inspector and creation flow for both gallery themes.
#[component]
pub fn PageGallery() -> Element {
    use_context_provider(|| TechnicalDetails(Signal::new(true)));
    rsx! {
        div { class: "ui-stack",
            PageHead { title: "Harbor", back: BackLink { label: "Servers".into(), href: "#navigation".into() },
                summary: rsx! { StateText { mood: Mood::Good, text: "Running" } },
                actions: rsx! { Button { label: "Restart" } } }
            PageTabs { label: "Harbor", current: "#navigation", tabs: vec![
                PageTab { label: "Overview".into(), href: "#navigation".into(), waiting: 0 },
                PageTab { label: "Support".into(), href: "#data".into(), waiting: 2 },
            ] }
            Figure { label: "players online", value: "7", trend: vec![1., 4., 3., 7.] }
            Row { title: "Harbor 1", href: "#navigation", detail: "7 of 20 players",
                actions: rsx! { Button { label: "Console" } } }
            div { class: "gallery-pair",
                ThingCard { title: "Island", href: "#navigation", picture: rsx! { crate::IslandMark {} },
                    state: rsx! { StateText { mood: Mood::Idle, text: "Closed" } } }
                SidePanel { title: "Harbor 1", on_close: |_| {},
                    CopyField { label: "Players join at", value: "play.example.org" }
                    Details { label: "Technical details", Ago { at: "2026-01-01T12:00:00Z" } }
                }
            }
            Steps { title: "New server", step: 1, of: 2, next: "Name it",
                on_next: |_| {}, on_back: |_| {}, on_cancel: |_| {},
                Choice { title: "Lobby", detail: "Where players arrive", selected: true, on_select: |_| {} }
            }
            Waiting { what: "servers" }
            Trouble { title: "Couldn’t load servers", body: "Check your connection.", code: "Unavailable", on_retry: |_| {} }
        }
    }
}
