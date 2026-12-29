//! What the server list shows, and what a change makes of the published
//! entry. Nothing here talks to the server.
//!
//! The proxy answers with the first `atoll.server_list` entry of the release,
//! or with the first `atoll.motd` entry without one. It never knows the
//! language of the player, so it uses the default language of the entry.
use std::collections::BTreeSet;

use atoll_content::rich_text::{Kind, Part, Template, Value as Binding, Values};
use atoll_types::Timestamp;
use serde_json::{Value, json};

pub(super) const LIST: &str = "atoll.server_list";
pub(super) const MOTD: &str = "atoll.motd";
/// Both types exist in one version only.
pub(super) const VERSION: u32 = 1;

/// What the proxy says without a published entry.
const UNSET: &str = "Atoll";
/// The limits that the content types set for one line.
const UNITS: usize = 64;
const PIXELS: usize = 270;
/// The proxy leaves the picture out if its whole answer is longer.
const ANSWER: usize = 32_767;
/// Names, counts and brackets around the texts in that answer.
const FRAME: usize = 400;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Entry {
    pub id: String,
    pub schema: String,
    pub version: u32,
    pub revision: u64,
    pub payload: Value,
}

/// The two entries of the current release that the proxy may show.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Published {
    pub generation: u64,
    pub release: Option<String>,
    /// People who have to approve before a publication.
    pub approvals: u64,
    /// The environment is marked as live, so a person confirms each release.
    pub live: bool,
    pub list: Option<Entry>,
    pub motd: Option<Entry>,
}

/// The exact revisions that a form was opened on.
pub(super) type Pins = [Option<(String, u64)>; 2];

/// What a person changed. Lines that the form cannot show stay `None`.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Change {
    pub lines: Option<[String; 2]>,
    pub icon: Option<Value>,
}

/// One drawn entry. Lines are Java text components.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Drawing {
    pub lines: [Value; 2],
    /// Absent if the entry hides the count.
    pub players: Option<String>,
}

/// Find the translation the way the proxy does.
fn find<'a>(
    locales: &'a Value,
    tag: &'a str,
    texts: &'a Value,
    visited: &mut BTreeSet<&'a str>,
) -> Option<&'a str> {
    let language = tag.split_once('-').map(|(language, _)| language);
    let sources = || std::iter::once(tag).chain(language);
    if let Some(found) = sources().find_map(|tag| texts[tag].as_str()) {
        return Some(found);
    }
    if !visited.insert(tag) {
        return None;
    }
    sources()
        .filter_map(|tag| locales["fallbacks"][tag].as_str())
        .find_map(|next| find(locales, next, texts, visited))
}

fn markup<'a>(text: &'a Value, locales: &'a Value) -> &'a str {
    let tag = locales["network_default"].as_str().unwrap_or_default();
    find(locales, tag, &text["translations"], &mut BTreeSet::new())
        .or(text["packaged"].as_str())
        .unwrap_or_default()
}

fn draw(text: &Value, locales: &Value, online: Option<u32>) -> Value {
    let count = online.map_or(Binding::Unknown(Kind::Int), |n| Binding::Int(n.into()));
    let clock = Timestamp::now().to_string();
    let values = Values::from([
        ("online".into(), count.clone()),
        ("server_online".into(), count.clone()),
        ("group_online".into(), count),
        ("server".into(), Binding::Text("proxy".into())),
        ("group".into(), Binding::Text("network".into())),
        (
            "time".into(),
            Binding::Text(clock.get(11..16).unwrap_or_default().into()),
        ),
        ("maintenance".into(), Binding::Bool(false)),
    ]);
    Template::parse(markup(text, locales))
        .and_then(|template| template.render(&values))
        .map_or_else(|_| json!({"text":""}), |line| line.component)
}

/// Turn typed text into markup that shows exactly this text.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '\\' | '<' | '>') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The text of a line without colours, live values or other languages.
fn plain(text: &Value, locales: &Value) -> Option<String> {
    let default = locales["network_default"].as_str()?;
    if let Some(translations) = text["translations"].as_object()
        && translations.keys().any(|tag| tag != default)
    {
        return None;
    }
    let template = Template::parse(markup(text, locales)).ok()?;
    template
        .nodes()
        .iter()
        .map(|node| match &node.part {
            Part::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// Replace a line that [`plain`] could read.
fn set(text: &mut Value, locales: &Value, line: &str) {
    let line = json!(escape(line));
    let default = locales["network_default"].as_str().unwrap_or_default();
    let Some(before) = text["translations"].get(default).cloned() else {
        text["packaged"] = line;
        return;
    };
    // Keep a last resort with other words, but not an outdated copy.
    if text["packaged"] == before {
        text["packaged"] = line.clone();
    }
    text["translations"][default] = line;
}

/// An empty label leaves the game version of the proxy. The languages that
/// the entry requires need their own text, even an empty one.
fn no_version(locales: &Value) -> Value {
    let translations: serde_json::Map<_, _> = locales["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|tag| Some((tag.as_str()?.to_owned(), json!(""))))
        .collect();
    json!({"translations":translations,"packaged":""})
}

/// Why players cannot see this line as it is typed.
pub(super) fn problem(line: &str) -> Option<&'static str> {
    if line.encode_utf16().count() > UNITS {
        return Some("Use at most 64 characters.");
    }
    match Template::parse(&escape(line)).and_then(|line| line.render(&Values::new())) {
        Err(_) => Some("Leave out § and other control characters."),
        Ok(line) if line.pixels > PIXELS => Some("This is too wide for the list. Shorten it."),
        Ok(_) => None,
    }
}

impl Published {
    /// The entry that players see.
    pub(super) fn shown(&self) -> Option<&Entry> {
        self.list.as_ref().or(self.motd.as_ref())
    }

    pub(super) fn pins(&self) -> Pins {
        [&self.list, &self.motd].map(|entry| entry.as_ref().map(|e| (e.id.clone(), e.revision)))
    }

    pub(super) fn icon(&self) -> Option<&Value> {
        self.list
            .as_ref()?
            .payload
            .pointer("/normal/icon")
            .filter(|icon| icon["hash"].is_string())
    }

    fn lines(&self) -> Option<(&Value, &Value)> {
        let entry = self.shown()?;
        let lines = match &self.list {
            Some(_) => &entry.payload["normal"]["lines"],
            None => &entry.payload["lines"],
        };
        Some((&entry.payload["locales"], lines))
    }

    /// Both lines for a form. `Err` if it could not show all of them.
    pub(super) fn text(&self) -> Result<[String; 2], ()> {
        let Some((locales, lines)) = self.lines() else {
            return Ok(Default::default());
        };
        let line = |index: usize| plain(&lines[index], locales).ok_or(());
        Ok([line(0)?, line(1)?])
    }

    pub(super) fn drawing(&self, online: Option<u32>, seats: u32) -> Drawing {
        let count = |most: &Value| {
            let online = online.map_or_else(|| "–".into(), |n| n.to_string());
            format!("{online}/{most}")
        };
        let players = match &self.list {
            None => Some(count(&json!(seats))),
            Some(entry) => entry
                .payload
                .pointer("/normal/players/display_max")
                .map(count),
        };
        let lines = match self.lines() {
            None => [json!({"text":UNSET}), json!({"text":""})],
            Some((locales, lines)) => [0, 1].map(|n| draw(&lines[n], locales, online)),
        };
        Drawing { lines, players }
    }

    /// The largest picture file, in bytes, that fits beside these texts. The
    /// answer carries it as base64, four letters for three bytes.
    pub(super) fn room(&self) -> usize {
        let Some((locales, lines)) = self.lines() else {
            return (ANSWER - FRAME) / 4 * 3;
        };
        let version = self
            .list
            .as_ref()
            .map_or(&Value::Null, |entry| &entry.payload["normal"]["version"]);
        let texts: usize = [&lines[0], &lines[1], version]
            .iter()
            .map(|text| draw(text, locales, Some(u32::MAX)).to_string().len())
            .sum();
        ANSWER.saturating_sub(FRAME + texts) / 4 * 3
    }

    /// The complete entry after the change. Everything that the form does
    /// not show stays as it is: languages, colours, the maintenance text,
    /// the refresh time and the number of places.
    pub(super) fn with(&self, change: &Change, seats: u32) -> Value {
        let mut payload = match (&self.list, &self.motd) {
            (Some(entry), _) => entry.payload.clone(),
            (None, motd) => fresh(motd.as_ref().map(|entry| &entry.payload), seats),
        };
        let locales = payload["locales"].clone();
        if let Some(lines) = &change.lines {
            for (index, line) in lines.iter().enumerate() {
                set(&mut payload["normal"]["lines"][index], &locales, line);
            }
        }
        if let Some(icon) = &change.icon {
            payload["normal"]["icon"] = icon.clone();
        }
        payload
    }

    /// Whether players already have what the change asks for.
    pub(super) fn has(&self, change: &Change, seats: u32) -> bool {
        self.list
            .as_ref()
            .is_some_and(|entry| entry.payload == self.with(change, seats))
    }

    /// What somebody changed on the way from here to `after`.
    pub(super) fn difference(&self, after: &Self) -> Change {
        Change {
            lines: after
                .text()
                .ok()
                .filter(|lines| self.text().as_ref() != Ok(lines)),
            icon: after
                .icon()
                .filter(|icon| self.icon() != Some(*icon))
                .cloned(),
        }
    }

    /// The same release with the change, to draw it before it exists.
    pub(super) fn preview(&self, change: &Change, seats: u32) -> Self {
        let mut next = self.clone();
        let payload = self.with(change, seats);
        next.list = Some(match next.list {
            Some(entry) => Entry { payload, ..entry },
            None => Entry {
                id: String::new(),
                schema: LIST.into(),
                version: VERSION,
                revision: 0,
                payload,
            },
        });
        next
    }
}

/// A first server list entry. It says what an older text entry said.
fn fresh(motd: Option<&Value>, seats: u32) -> Value {
    let text = |line: &str| json!({"translations":{},"packaged":line});
    let unset = json!({
        "locales":{"network_default":"en","required":[]},
        "refresh_ticks":20,
        "lines":[text(UNSET), text("")]
    });
    let source = motd.unwrap_or(&unset);
    let locales = &source["locales"];
    let listing = |lines: &Value| {
        json!({
            "lines":lines,
            "players":{"online_binding":"online","display_max":seats},
            "version":no_version(locales)
        })
    };
    let mut payload = json!({
        "locales":locales,
        "refresh_ticks":source["refresh_ticks"],
        "normal":listing(&source["lines"])
    });
    if source["maintenance"].is_array() {
        payload["maintenance"] = listing(&source["maintenance"]);
    }
    payload
}
