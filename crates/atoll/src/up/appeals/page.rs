//! A complete document for each step. No client code, cookies or asset routes.

use std::sync::LazyLock;

use atoll_moderation::appeals::{Outcome, web::Status};
use base64::{Engine, engine::general_purpose::STANDARD};

pub(super) enum Screen<'a> {
    Start,
    Unknown,
    Failure,
    Ban {
        code: &'a str,
        status: &'a Status,
        invalid: Option<&'a str>,
    },
}

// Keep Studio's heading face. Use local text faces or the token fallbacks
// instead of sending hundreds of KiB of fonts with every form on a phone.
static STYLE: LazyLock<String> = LazyLock::new(|| {
    let mut css = atoll_ui::static_page_stylesheet();
    for (name, family) in [
        ("tiny5", "Tiny5"),
        ("notosans", "Noto Sans"),
        ("notosansmono", "Noto Sans Mono"),
    ] {
        css = css.replace(
            &format!(r#"url("fonts/{name}/{name}.woff2") format("woff2")"#),
            &format!(r#"local("{family}")"#),
        );
    }
    let font = STANDARD.encode(include_bytes!(
        "../../../../../design/fonts/jersey10/jersey10.woff2"
    ));
    let licence = include_str!("../../../../../design/fonts/jersey10/OFL.txt");
    css = css.replace(
        "fonts/jersey10/jersey10.woff2",
        &format!("data:font/woff2;base64,{font}"),
    );
    format!("{css}\n/* {licence} */\n{LAYOUT}")
});

const LAYOUT: &str = r#"
main { max-inline-size:34rem; margin-inline:auto; padding:0 var(--space-4) var(--space-10); overflow-wrap:anywhere }
header { min-block-size:56px; border-block-end:1px solid var(--border); margin-block-end:var(--space-6) }
header .ui-mark { color:var(--accent) }
header span { font:var(--type-heading); letter-spacing:var(--tracking-heading) }
main .ui-stack { gap:var(--space-3) }
.ui main :is(h1,dl,form) { margin-block-end:var(--space-4) }
main :is(form,section) { margin-block-start:var(--space-6) }
main form { display:grid; gap:var(--space-3) }
main label { font-weight:600 }
.ui main :is(input,textarea) {
    inline-size:100%; min-inline-size:0; padding:var(--space-3); font-size:1rem;
    background:var(--surface); border:1px solid var(--edge);
}
main #code { font-family:var(--font-mono); letter-spacing:.08em; text-transform:uppercase }
main textarea { resize:vertical }
main [aria-invalid=true] { border-color:var(--danger) }
main [role=alert] { color:var(--danger) }
main dt { color:var(--muted); font:var(--type-label); letter-spacing:var(--tracking-label) }
.ui main dd { margin:var(--space-1) 0 0; white-space:pre-wrap }
main dl > div { padding-block:var(--space-3); border-block-end:1px solid var(--border) }
main section { padding-inline-start:var(--space-4); border-inline-start:3px solid var(--accent) }
main section p { white-space:pre-wrap }
main a { display:inline-flex; align-items:center; min-block-size:44px }
@media (width >= 768px) {
    main { padding-inline:var(--space-6) }
    header { margin-block-end:var(--space-10) }
}
"#;

static MARK: LazyLock<String> = LazyLock::new(|| {
    atoll_ui::ISLAND_MARK_RECTS
        .iter()
        .map(|(x, y, w, h)| format!(r#"<rect x="{x}" y="{y}" width="{w}" height="{h}"/>"#))
        .collect()
});

// Only literal HTML is trusted. Use this for element text, textarea content
// and double-quoted attribute values, including the code the visitor typed.
fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

type Text = fn(&'static str, &'static str) -> &'static str;

pub(super) fn render(german: bool, screen: Screen<'_>) -> String {
    let text: Text = if german { |_, de| de } else { |en, _| en };
    let (title, body) = match screen {
        Screen::Ban {
            code,
            status,
            invalid,
        } => ban(text, code, status, invalid),
        other => {
            let error = match other {
                Screen::Unknown => text(
                    "This code didn’t work. Check the message in the game and try again.",
                    "Der Code hat nicht funktioniert. Prüfe die Nachricht im Spiel und versuche es noch einmal.",
                ),
                Screen::Failure => text(
                    "We couldn’t check your appeal. Enter your code again to see if it went through.",
                    "Wir konnten deinen Einspruch nicht prüfen. Gib den Code erneut ein, um zu sehen, ob er angekommen ist.",
                ),
                _ => "",
            };
            (
                text("Appeal a ban", "Einspruch gegen eine Sperre"),
                entry(text, error),
            )
        }
    };
    let lang = text("en", "de");
    let style = &*STYLE;
    let mark = &*MARK;
    format!(
        r#"<!doctype html>
<html lang="{lang}" data-theme="system"><head>
<meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>{title} · Atoll</title><style>{style}</style></head>
<body class="ui"><main aria-labelledby="title">
<header class="ui-row"><svg class="ui-mark" width="32" height="32" viewBox="0 0 16 16" aria-hidden="true" fill="currentColor" shape-rendering="crispEdges">{mark}</svg><span>Atoll</span></header>
<h1 id="title">{title}</h1>{body}
</main></body></html>"#
    )
}

fn submit(label: &str) -> String {
    format!(
        r#"<button type="submit" class="ui-btn ui-game-frame" data-variant="game" data-full="true">
<span class="ui-game-face"><span class="ui-btn-text" title="{label}"><span>{label}</span></span></span></button>"#
    )
}

fn entry(text: Text, error: &str) -> String {
    let lead = text(
        "Use the code shown when you tried to join. You can ask the team to review your ban or read their answer.",
        "Gib den Code aus der Nachricht beim Beitritt ein. Hier kannst du deine Sperre prüfen lassen oder die Antwort des Teams lesen.",
    );
    let label = text("Your code", "Dein Code");
    let hint = text(
        "Keep your code private. Anyone with it can send an appeal and read the answer.",
        "Behalte den Code für dich. Wer ihn kennt, kann Einspruch einlegen und die Antwort lesen.",
    );
    let (invalid, alert) = if error.is_empty() {
        ("false", String::new())
    } else {
        ("true", format!(r#"<p role="alert">{error}</p>"#))
    };
    let action = submit(text("Check code", "Code prüfen"));
    format!(
        r#"<p>{lead}</p>
<form action="/appeal" method="post" autocomplete="off">
<label for="code">{label}</label>
<input id="code" name="code" required maxlength="32" dir="ltr" spellcheck="false" autocorrect="off" autocapitalize="characters" enterkeyhint="go" aria-invalid="{invalid}" aria-describedby="hint" placeholder="XXXX-XXXX-XXXX">
<div id="hint" class="ui-stack">{alert}<p class="ui-caption">{hint}</p></div>
{action}</form>"#
    )
}

fn ban(text: Text, code: &str, status: &Status, invalid: Option<&str>) -> (&'static str, String) {
    let title = if status.pending {
        text("Waiting for an answer", "Du wartest auf eine Antwort")
    } else if let Some((outcome, _)) = &status.answer {
        match outcome {
            Outcome::Uphold => text("Appeal declined", "Einspruch abgelehnt"),
            Outcome::Lift | Outcome::Reduce { .. } => {
                text("Appeal accepted", "Einspruch angenommen")
            }
        }
    } else if !status.active {
        text("Ban ended", "Sperre beendet")
    } else {
        text("Your ban", "Deine Sperre")
    };
    let network = escape(&status.network);
    let network_label = text("Network", "Netzwerk");
    let mut body =
        format!(r#"<dl><div><dt>{network_label}</dt><dd dir="auto">{network}</dd></div>"#);
    if status.active {
        let until = match status.expires_at {
            Some(end) => {
                let when = end
                    .into_jiff()
                    .strftime(text("%d %b %Y, %H:%M:%S UTC", "%d.%m.%Y, %H:%M:%S UTC"));
                format!(r#"<time datetime="{end}">{when}</time>"#)
            }
            None => text("No end date", "Unbefristet").to_owned(),
        };
        let end = text("Ban ends", "Ende der Sperre");
        let why = text("Reason for the ban", "Grund für die Sperre");
        let reason = escape(&status.reason);
        body += &format!(
            r#"<div><dt>{end}</dt><dd>{until}</dd></div>
<div><dt>{why}</dt><dd dir="auto">{reason}</dd></div></dl>"#
        );
    } else {
        body += "</dl><p>";
        body += text(
            "This ban has ended. Try joining again.",
            "Diese Sperre ist vorbei. Versuche erneut beizutreten.",
        );
        body += "</p>";
    }
    if status.pending {
        body += "<p>";
        body += text(
            "The team has your appeal. Use the same code to check back later.",
            "Dein Einspruch ist beim Team angekommen. Mit demselben Code kannst du später nach der Antwort sehen.",
        );
        body += "</p>";
    } else if let Some((outcome, answer)) = &status.answer {
        if status.active && matches!(outcome, Outcome::Reduce { .. }) {
            body += text(
                "<p>The team shortened your ban.</p>",
                "<p>Das Team hat deine Sperre verkürzt.</p>",
            );
        }
        let heading = text("The team’s answer", "Antwort des Teams");
        let answer = escape(answer);
        body += &format!(
            r#"<section class="ui-stack"><h2>{heading}</h2><p dir="auto">{answer}</p></section>"#
        );
    } else if status.active && !status.can_file {
        body += text(
            "<p>You can’t send another appeal with this code.</p>",
            "<p>Mit diesem Code kannst du keinen weiteren Einspruch einlegen.</p>",
        );
    }
    if status.active && (status.pending || status.can_file || status.answer.is_some()) {
        let code = escape(code);
        body += &format!(
            r#"<form action="/appeal" method="post" autocomplete="off"><input type="hidden" name="code" value="{code}">"#
        );
        if status.can_file && !status.pending {
            if status.answer.is_some() {
                body += text(
                    "<p>You can send another appeal.</p>",
                    "<p>Du kannst erneut Einspruch einlegen.</p>",
                );
            }
            body += &statement(text, status.round, invalid);
        } else {
            body += &submit(text("Check again", "Erneut prüfen"));
        }
        body += "</form>";
    }
    let restart = text("Use another code", "Anderen Code eingeben");
    body += &format!(r#"<a href="/appeal">{restart}</a>"#);
    (title, body)
}

fn statement(text: Text, round: u8, invalid: Option<&str>) -> String {
    let label = text("What should the team know?", "Was sollte das Team wissen?");
    let hint = text(
        "Explain what happened in up to 1,000 characters. Leave out names, contact details and passwords.",
        "Erkläre in höchstens 1.000 Zeichen, was passiert ist. Lass Namen, Kontaktdaten und Passwörter weg.",
    );
    let (bad, draft, alert) = if let Some(draft) = invalid {
        let message = text(
            "Your appeal wasn’t sent. Write 1 to 1,000 characters of plain text and try again.",
            "Dein Einspruch wurde nicht gesendet. Schreibe 1 bis 1.000 Zeichen als einfachen Text und versuche es erneut.",
        );
        (
            "true",
            escape(draft),
            format!(r#"<p role="alert">{message}</p>"#),
        )
    } else {
        ("false", String::new(), String::new())
    };
    let action = submit(text("Send appeal", "Einspruch senden"));
    format!(
        r#"<input type="hidden" name="round" value="{round}">
<label for="statement">{label}</label>
<textarea required rows="6" id="statement" name="statement" aria-invalid="{bad}" aria-describedby="hint">{draft}</textarea>
<div id="hint" class="ui-stack">{alert}<p class="ui-caption">{hint}</p></div>
{action}"#
    )
}
