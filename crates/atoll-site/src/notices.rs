//! Public contact details are rendered only for an explicitly requested build.

use dioxus::prelude::*;

use crate::config::Publish;

pub(crate) fn imprint(operator: &str, address: &[String], email: &str) -> Element {
    rsx! {
        main { class: "wrap notice", id: "main", tabindex: "-1",
            h1 { "Imprint " span { lang: "de", "Impressum" } }
            address {
                strong { "{operator}" }
                for line in address {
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
    let policy = &config.host.privacy;
    let email = &config.email;
    let operator = &config.operator;
    let outside = config
        .join
        .as_ref()
        .filter(|join| config.local_reference(&join.link).is_none());
    rsx! {
        main { class: "wrap notice", id: "main", tabindex: "-1",
            h1 { "Privacy" }
            p {
                "{operator} is responsible for this site. You can reach us at " a { href: "mailto:{email}", "{email}" } ". If you write to us, we use your details only to answer."
            }
            p {
                "This site uses no cookies. We don’t count visitors. The animation runs in your browser. The program, pictures and fonts all come from this site."
            }
            p {
                "{host} serves the pages. It sees your IP address, the page you request and the time, and usually your browser and the page you came from. It may keep this in its logs."
            }
            p {
                "{host} needs this data to deliver the pages and keep its service safe. The legal basis is our legitimate interest in running this site (Article 6(1)(f) GDPR). How long it keeps logs and where it sends data is in "
                a { href: "{policy}", "its privacy notice" }
                "."
            }
            p {
                "You can ask to see, correct, restrict or delete your data, object to its use and complain to a data protection authority."
            }
            if let Some(join) = outside {
                p { "The “{join.label}” button opens another service. Its own privacy rules apply there." }
            }
            section { lang: "de",
                h2 { "Datenschutz" }
                p {
                    "Verantwortlich für diese Website ist {operator}. Sie erreichen uns unter " a { href: "mailto:{email}", "{email}" } ". Wenn Sie uns schreiben, nutzen wir Ihre Angaben nur für die Antwort."
                }
                p {
                    "Diese Website verwendet keine Cookies. Wir zählen keine Besucher. Die Animation läuft in Ihrem Browser. Programm, Bilder und Schriften liegen auf dieser Website."
                }
                p {
                    "{host} liefert die Seiten aus. Der Anbieter sieht Ihre IP-Adresse, die angeforderte Seite und die Uhrzeit, meist auch Ihren Browser und die Seite, von der Sie kommen. Er kann diese Daten in Protokollen speichern."
                }
                p {
                    "{host} braucht diese Daten, um die Seiten auszuliefern und den Dienst zu schützen. Rechtsgrundlage ist unser berechtigtes Interesse am Betrieb dieser Website (Art. 6 Abs. 1 Buchst. f DSGVO). Wie lange Protokolle aufbewahrt und wohin Daten übertragen werden, steht in der "
                    a { href: "{policy}", "Datenschutzerklärung des Anbieters" }
                    "."
                }
                p {
                    "Sie haben das Recht auf Auskunft, Berichtigung, Löschung und Einschränkung der Verarbeitung. Sie können der Verarbeitung widersprechen und sich bei einer Datenschutzaufsichtsbehörde beschweren."
                }
                if let Some(join) = outside {
                    p { "Die Schaltfläche „{join.label}“ führt zu einem anderen Dienst. Dort gelten dessen Datenschutzregeln." }
                }
            }
        }
    }
}

pub(crate) fn licenses(repo: &str) -> Element {
    rsx! {
        main { class: "wrap notice", id: "main", tabindex: "-1",
            h1 { "Licenses" }
            p {
                a { href: repo, "Atoll" }
                " and its server engine "
                a { href: crate::home::PUMPKIN, "Pumpkin" }
                " use the GNU General Public License, version 3 only."
            }
            p {
                "You can use atoll-types, atoll-client and atoll-game-sdk under either the MIT License or the Apache License, version 2.0."
            }
            h2 { "Type on this site" }
            p { "These fonts use the SIL Open Font License, version 1.1." }
            ul {
                for (folder, name) in [("jersey10", "Jersey 10"), ("notosans", "Noto Sans"), ("tiny5", "Tiny5")] {
                    li { a { href: "fonts/{folder}/OFL.txt", "{name}" } }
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
.site .notice .back a { display:inline-flex; gap:8px }
"#;
