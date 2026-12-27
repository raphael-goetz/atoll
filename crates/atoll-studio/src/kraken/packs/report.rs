use super::*;
use atoll_ui::{format_number, format_quantity};

#[derive(Deserialize, PartialEq)]
pub(super) struct Check {
    profile: Profile,
    edit_version: Option<u64>,
    pinned: bool,
    pub published: bool,
    summary: Option<Summary>,
    diagnostics: Vec<Issue>,
}

#[derive(Deserialize, PartialEq)]
struct Profile {
    target: String,
    format: String,
    max_bytes: u64,
    max_files: usize,
    playable: bool,
}

#[derive(Deserialize, PartialEq)]
struct Issue {
    message: String,
    path: String,
    entry: Option<String>,
    schema: Option<String>,
    version: Option<u32>,
}

#[derive(Deserialize, PartialEq)]
struct Summary {
    source: String,
    packs: Vec<Layer>,
    bytes: u64,
    files: usize,
    carriers: usize,
    items: usize,
    rigs: usize,
    diff: Option<Diff>,
}

#[derive(Deserialize, PartialEq)]
struct Layer {
    name: String,
    required: bool,
    sha1: String,
    pack: Artifact,
}

#[derive(Deserialize, PartialEq)]
struct Artifact {
    blake3: String,
    size: u64,
}

#[derive(Deserialize, PartialEq)]
struct Diff {
    base: String,
    bytes_before: u64,
    carriers_before: usize,
    added: usize,
    removed: usize,
    modified: usize,
    paths: Vec<String>,
}

pub(super) fn size(bytes: u64) -> String {
    match bytes {
        0..=999 => exact(bytes),
        1_000..=999_999 => format!("{:.1} kB", bytes as f64 / 1_000.0),
        _ => format!("{:.1} MB", bytes as f64 / 1_000_000.0),
    }
}

fn exact(bytes: u64) -> String {
    if bytes == 1 {
        "1 byte".into()
    } else {
        format!("{} bytes", format_number(bytes))
    }
}

impl Check {
    pub(super) fn action(&self, source: &Source) -> Option<Action> {
        if source.draft || self.summary.is_none() || self.published {
            return None;
        }
        if self.pinned {
            self.profile.playable.then_some(Action::Send)
        } else {
            Some(Action::Build)
        }
    }

    fn status(&self) -> (Mood, String) {
        let Some(summary) = &self.summary else {
            return (Mood::Bad, "Can’t build the pack yet".into());
        };
        let status = if self.published {
            "Ready for players"
        } else if self.pinned {
            "Built privately"
        } else if self.edit_version.is_some() {
            "Ready to build after publishing"
        } else {
            "Ready to build"
        };
        (Mood::Good, format!("{status} · {}", size(summary.bytes)))
    }
}

impl Issue {
    fn destination(&self, source: &Source) -> Option<View> {
        Some(View::Entry {
            id: self.entry.clone()?,
            schema: self.schema.clone()?,
            version: self.version?,
            draft: if source.draft {
                source.id.clone()
            } else {
                String::new()
            },
        })
    }
}

#[component]
pub(super) fn Report(
    data: Rc<Check>,
    source: Source,
    on_open: EventHandler<View>,
    actions: Option<Element>,
) -> Element {
    let profile = &data.profile;
    let (mood, status) = data.status();
    rsx! {
        div { class: "k-stack",
            div { class: "k-pack-result",
                StateText { mood, text: status }
                {actions}
            }
            if !profile.playable {
                p { "You can test a build for this Minecraft version, but you can’t send it to players." }
            }
            if source.draft {
                p { class: "k-pack-note", "This preview uses the last saved changes." }
                if data.summary.is_some() && profile.playable {
                    div { class: "ui-row",
                        Button { label: "Review changes", on_press: {
                            let draft = source.id.clone();
                            move |_| on_open.call(View::Review { draft: draft.clone() })
                        } }
                    }
                }
            } else if data.published {
                p { class: "k-pack-note", "Servers on this version offer the pack when players join." }
            } else if data.summary.is_some() && profile.playable {
                p { class: "k-pack-note", "The files stay private until you send the pack." }
            }
        }
        if !data.diagnostics.is_empty() {
            section { class: "k-stack k-pack-section",
                h2 { if data.summary.is_some() { "Worth checking" } else { "What needs fixing" } }
                for issue in &data.diagnostics {
                    div { class: "k-pack-result",
                        p { "{issue.message}" }
                        if let Some(view) = issue.destination(&source) {
                            Button { label: if source.draft { "Fix this in Content" } else { "Open in Content" },
                                size: ControlSize::Small, on_press: move |_| on_open.call(view.clone()) }
                        }
                    }
                }
            }
        }
        if let Some(summary) = &data.summary {
            if let Some(diff) = &summary.diff {
                section { class: "k-stack k-pack-section",
                    h2 { "Compared with the previous build" }
                    if diff.paths.is_empty() {
                        p { "All files are unchanged." }
                    } else {
                        p { "{format_number(diff.added)} added · {format_number(diff.modified)} changed · {format_number(diff.removed)} removed" }
                    }
                    p { "Download size · {size(diff.bytes_before)} → {size(summary.bytes)}" }
                    if !diff.paths.is_empty() {
                        Details { label: "Changed files", remember: "content.pack-changes",
                            ul { for path in &diff.paths { li { code { "{path}" } } } }
                            if diff.paths.len() < diff.added + diff.removed + diff.modified {
                                p { class: "k-pack-note", "Showing the first {diff.paths.len()} changes." }
                            }
                        }
                    }
                }
            }
        }
    }
}

pub(super) fn technical(data: &Check, source: &Source, connections: Element) -> Element {
    let profile = &data.profile;
    rsx! {
        Details { label: "Technical details", remember: "content.pack-details",
            div { class: "k-stack",
                p { "{profile.target} · Format {profile.format} · Limit of {exact(profile.max_bytes)} and {format_number(profile.max_files)} files" }
                CopyField { label: if source.draft { "Draft ID" } else { "Version ID" }, value: source.id.clone(), compact: true }
                if let Some(version) = data.edit_version { p { "Saved edit {version}" } }
                for issue in &data.diagnostics {
                    p { code { "{issue.path}" } " · {issue.message}" }
                }
                if let Some(summary) = &data.summary {
                    CopyField { label: "Source", value: summary.source.clone(), compact: true }
                    p {
                        "{exact(summary.bytes)} · " {format_quantity(summary.files, "file", "files")}
                        " · " {format_quantity(summary.items, "item", "items")}
                        " · " {format_quantity(summary.rigs, "rig", "rigs")}
                    }
                    if let Some(diff) = &summary.diff {
                        CopyField { label: "Previous build", value: diff.base.clone(), compact: true }
                        p { "Size · {exact(diff.bytes_before)} → {exact(summary.bytes)}" }
                        p { "Block reservations · {format_number(diff.carriers_before)} → {format_number(summary.carriers)}" }
                    } else {
                        p { "Block reservations · {format_number(summary.carriers)}" }
                        p { "No previous build is available for this Minecraft version." }
                    }
                    for layer in &summary.packs {
                        div { class: "k-stack",
                            strong { "{layer.name} · {exact(layer.pack.size)} · " if layer.required { "Required" } else { "Optional" } }
                            CopyField { label: "BLAKE3", value: layer.pack.blake3.clone(), compact: true }
                            CopyField { label: "Java SHA-1", value: layer.sha1.clone(), compact: true }
                        }
                    }
                }
                {connections}
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
pub(in crate::kraken) fn render_draft(
    result: &Value,
    id: &str,
) -> serde_json::Result<(String, Option<View>)> {
    let source = Source {
        id: id.into(),
        label: String::new(),
        draft: true,
    };
    let data: Check = serde_json::from_value(result.clone())?;
    let destination = data
        .diagnostics
        .first()
        .and_then(|issue| issue.destination(&source));
    #[component]
    fn Preview(data: Rc<Check>, source: Source) -> Element {
        rsx! {
            Report { data: data.clone(), source: source.clone(), on_open: move |_| {} }
            {technical(&data, &source, rsx! {})}
        }
    }
    let html = dioxus::ssr::render_element(rsx! { Preview { data: Rc::new(data), source } });
    Ok((html, destination))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn only_a_private_build_for_a_playable_version_can_be_sent() {
        let mut source = Source {
            id: "version".into(),
            label: "Version 1".into(),
            draft: false,
        };
        let mut data = Check {
            profile: Profile {
                target: JAVA.into(),
                format: "104.0".into(),
                max_bytes: 4096,
                max_files: 32,
                playable: true,
            },
            edit_version: None,
            pinned: false,
            published: false,
            summary: None,
            diagnostics: Vec::new(),
        };
        assert_eq!(data.action(&source), None);
        assert!(data.status().1.contains("Can’t build"));
        data.summary = Some(Summary {
            source: "content".into(),
            packs: Vec::new(),
            bytes: 1500,
            files: 1,
            carriers: 0,
            items: 1,
            rigs: 0,
            diff: None,
        });
        assert_eq!(data.status().1, "Ready to build · 1.5 kB");
        assert_eq!(data.action(&source), Some(Action::Build));
        source.draft = true;
        assert_eq!(data.action(&source), None);
        source.draft = false;
        data.pinned = true;
        assert_eq!(data.action(&source), Some(Action::Send));
        assert!(data.status().1.contains("Built privately"));
        data.profile.playable = false;
        assert_eq!(data.action(&source), None);
        data.profile.playable = true;
        data.published = true;
        assert_eq!(data.action(&source), None);
        assert!(data.status().1.contains("Ready for players"));
    }

    #[test]
    fn only_unpublished_changes_here_appear_as_alternate_sources() {
        let mut row =
            json!({"environment":"dev", "draft_id":"draft", "name":"New song", "status":"editing"});
        let draft = Source::draft(&row, "dev").unwrap();
        assert_eq!(draft.label, "New song · Not published");
        assert_eq!(draft.input(), json!({"draft":"draft"}));
        assert!(Source::draft(&row, "production").is_none());
        for status in [json!("discarded"), json!({"published":"version"})] {
            row["status"] = status;
            assert!(Source::draft(&row, "dev").is_none());
        }
    }
}
