use super::*;
use atoll_ui::{Icon, PackCard, PackStatus, format_number};

#[derive(Deserialize, PartialEq)]
pub(super) struct Check {
    pub profile: Profile,
    edit_version: Option<u64>,
    pub pinned: bool,
    pub published: bool,
    pub summary: Option<Summary>,
    diagnostics: Vec<Issue>,
}

#[derive(Deserialize, PartialEq)]
pub(super) struct Profile {
    target: String,
    format: String,
    max_bytes: u64,
    max_files: usize,
    pub playable: bool,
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
pub(super) struct Summary {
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

fn bytes(n: u64) -> String {
    format!("{} bytes", format_number(n))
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
pub(super) fn Report(data: Rc<Check>, source: Source, on_open: EventHandler<View>) -> Element {
    let profile = &data.profile;
    rsx! {
        div {class:"k-split",
            Card {title:"Build report",
                div {class:"k-stack",
                    p { "{profile.target} · Format {profile.format}" }
                    p {class:"ui-caption","Profile limit · {bytes(profile.max_bytes)} · {format_number(profile.max_files)} files"}
                    if !profile.playable {Tag {label:"Compiler only",tone:TagTone::Amber}}
                    if let Some(version)=data.edit_version {p {"Saved draft version {version}"}}
                    if let Some(summary)=&data.summary{
                        PackCard{
                            name:if data.published{"Published pack"}else if data.pinned{"Private build"}else{"Verified preview"},
                            icon:rsx!{Icon{glyph:Glyph::Box,size:32}},formats:profile.format.clone(),size:bytes(summary.bytes),
                            layers:summary.packs.len() as u32,status:PackStatus::Ready
                        }
                        p {"{format_number(summary.files)} files · {format_number(summary.carriers)} block reservations · {format_number(summary.items)} items · {format_number(summary.rigs)} rigs"}
                        details{class:"ui-disclosure",
                            summary {"Archive sizes and checksums"}
                            p {"Source " code {"{summary.source}"}}
                            for layer in &summary.packs {
                                h4 {"{layer.name} · {bytes(layer.pack.size)}"}
                                p {if layer.required {"Required"}else{"Optional"}}
                                p {"BLAKE3 " code {"{layer.pack.blake3}"}}
                                p {"Java SHA-1 " code {"{layer.sha1}"}}
                            }
                        }
                    }else{
                        Tag {label:"Validation failed",tone:TagTone::Red}
                    }
                    if !data.diagnostics.is_empty() {
                        h4 {"Validation findings"}
                        for issue in &data.diagnostics {
                            div {class:"k-stack",
                                code {"{issue.path}"}
                                p {"{issue.message}"}
                                if let Some(view)=issue.destination(&source) {
                                    Button {label:if source.draft{"Fix draft entry"}else{"Open source entry"},
                                        size:ControlSize::Small,on_press:move |_|on_open.call(view.clone())}
                                }
                            }
                        }
                    }
                }
            }
            Card {title:"Pack changes",
                if let Some(summary)=&data.summary {
                    if let Some(diff)=&summary.diff {
                        div {class:"k-stack",
                            p {"Compared with " code {"{diff.base}"}}
                            p {"Archive size · {bytes(diff.bytes_before)} → {bytes(summary.bytes)}"}
                            p {"Block reservations · {format_number(diff.carriers_before)} → {format_number(summary.carriers)}"}
                            div {class:"ui-row",
                                Tag{label:"Added {format_number(diff.added)}",tone:TagTone::Green}
                                Tag{label:"Modified {format_number(diff.modified)}",tone:TagTone::Amber}
                                Tag{label:"Removed {format_number(diff.removed)}",tone:TagTone::Red}
                            }
                            if diff.paths.is_empty() {
                                p {"All archive members are unchanged."}
                            }else{
                                ul {for path in &diff.paths {li {code {"{path}"}}}}
                                if diff.paths.len()<diff.added+diff.removed+diff.modified {
                                    p {class:"ui-caption","Showing the first {diff.paths.len()} changes."}
                                }
                            }
                        }
                    }else{
                        p {"The preceding release has no retained build for this target."}
                    }
                }else{p {"Fix validation errors before comparing archives."}}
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
        rsx! { Report { data, source, on_open: move |_| {} } }
    }
    let html = dioxus::ssr::render_element(rsx! { Preview { data: Rc::new(data), source } });
    Ok((html, destination))
}
