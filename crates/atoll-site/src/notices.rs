//! Public contact details are rendered only for an explicitly requested build.

use dioxus::prelude::*;

use crate::config::{Imprint, Publish};

pub(crate) fn imprint(owner: &Imprint, email: &str) -> Element {
    rsx! {
        main { class: "wrap notice", id: "main", tabindex: "-1",
            h1 { "Imprint " span { lang: "de", "Impressum" } }
            address {
                strong { "{owner.name}" }
                for line in &owner.address {
                    br {}
                    "{line}"
                }
                br {}
                a { href: "mailto:{email}", "{email}" }
            }
        }
    }
}

pub(crate) fn privacy(config: &Publish) -> Element {
    let host = &config.host.name;
    let country = &config.host.country;
    let email = &config.email;
    let name = config.imprint.as_ref().map(|owner| owner.name.as_str());
    let outside = config
        .join
        .as_ref()
        .filter(|join| config.local_reference(&join.link).is_none());
    rsx! {
        main { class: "wrap notice", id: "main", tabindex: "-1",
            h1 { "Privacy" }
            p {
                "This site uses no cookies or scripts. We don’t count visitors. All pictures, fonts and styles come from this site."
            }
            p {
                "{host} ({country}) serves the pages. It sees your IP address and the page you request and may keep them in its logs."
            }
            p {
                if let Some(owner) = name {
                    "{owner} is responsible for this site. Contact "
                } else {
                    "The site operator is responsible for handling your data. Contact "
                }
                a { href: "mailto:{email}", "{email}" } ". You can ask what data is held about you, request its deletion and complain to a data protection authority."
            }
            if let Some(join) = outside {
                p { "The “{join.label}” button opens another service. Its own privacy rules apply there." }
            }
            section { lang: "de",
                h2 { "Datenschutz" }
                p {
                    "Diese Website verwendet weder Cookies noch Skripte. Wir zählen keine Besucher. Alle Bilder, Schriften und Stile kommen von dieser Website."
                }
                p {
                    "{host} ({country}) liefert die Seiten aus. Der Anbieter sieht Ihre IP-Adresse und die angeforderte Seite und kann beides in Protokollen speichern."
                }
                p {
                    if let Some(owner) = name {
                        "Verantwortlich für diese Website ist {owner}. "
                    } else {
                        "Verantwortlich ist der Betreiber dieser Website. "
                    }
                    "Sie erreichen den Betreiber unter " a { href: "mailto:{email}", "{email}" } ". Sie können Auskunft über Ihre Daten und deren Löschung verlangen und sich bei einer Datenschutzaufsichtsbehörde beschweren."
                }
                if let Some(join) = outside {
                    p { "Die Schaltfläche „{join.label}“ führt zu einem anderen Dienst. Dort gelten dessen Datenschutzregeln." }
                }
            }
        }
    }
}

pub(crate) const CSS: &str = r#"
.site .notice { max-width:48rem; min-height:55vh }
.site .notice h1 { margin-bottom:2rem }
.site .notice h1 span { color:var(--muted); font-size:.65em; display:inline }
.site .notice h2 { margin-top:4rem }
.site .notice address { font-size:var(--copy); font-style:normal; line-height:1.75 }
.site .notice a { display:inline; overflow-wrap:anywhere }
.site .notice p { max-width:none }
.site .notice .back { margin-top:2.5rem }
"#;
