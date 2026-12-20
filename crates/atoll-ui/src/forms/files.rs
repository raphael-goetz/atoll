//! File selection and presentation only. The caller owns every upload.

use crate::{
    Button, ButtonVariant, ControlSize, Field, Glyph, Icon, Progress, ProgressVariant,
    described_by, focus_id,
};
use dioxus::html::{FileData, HasFileData};
use dioxus::prelude::*;

/// A file accepted by the picker. Treat the name and media type as untrusted
/// hints. Verify the actual content and size again at the upload boundary.
#[derive(Clone, PartialEq)]
pub struct ChosenFile {
    /// File name without a path.
    pub name: String,
    /// Size in bytes.
    pub size: u64,
    /// Browser-reported MIME type, empty if unknown.
    pub media_type: String,
    /// Original handle. No file data is read during selection.
    #[cfg(target_arch = "wasm32")]
    pub file: web_sys::File,
}

/// Upload feedback supplied by the owner.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum FileStatus {
    /// Accepted and waiting for the owner.
    #[default]
    Queued,
    /// Completion percentage, or unknown while the total is unavailable.
    Uploading(Option<u8>),
    /// The owner has confirmed completion.
    Complete,
    /// A correction or recovery instruction.
    Error(String),
}

/// One visible file. Use a unique ID independent of the file name so two
/// different files with the same name can be removed separately.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEntry {
    /// Stable identifier returned by the remove action.
    pub id: String,
    /// Visible base name.
    pub name: String,
    /// File size in bytes.
    pub size: u64,
    /// Current state, updated by the caller.
    pub status: FileStatus,
}

impl ChosenFile {
    /// Construct a queued entry for the owner's file list.
    pub fn queued(&self, id: impl Into<String>) -> FileEntry {
        FileEntry {
            id: id.into(),
            name: self.name.clone(),
            size: self.size,
            status: FileStatus::Queued,
        }
    }
}

fn accepts(filters: &str, name: &str, media_type: &str) -> bool {
    if filters.trim().is_empty() {
        return true;
    }
    let name = name.to_ascii_lowercase();
    let mime = media_type.to_ascii_lowercase();
    filters.split(',').any(|filter| {
        let filter = filter.trim().to_ascii_lowercase();
        if filter.starts_with('.') {
            return filter.len() > 1 && name.ends_with(&filter);
        }
        if let Some(group) = filter.strip_suffix("/*") {
            return mime.split_once('/').is_some_and(|(kind, subtype)| {
                !subtype.is_empty() && (group == "*" || kind == group)
            });
        }
        !mime.is_empty() && mime == filter
    })
}

fn check_file(
    name: &str,
    size: u64,
    mime: &str,
    filters: &str,
    max_bytes: Option<u64>,
) -> Option<String> {
    if let Some(limit) = max_bytes
        && size > limit
    {
        return Some(format!("Choose a file up to {}.", file_size(limit)));
    }
    (!accepts(filters, name, mime)).then(|| format!("Choose a file matching {filters}."))
}

fn file_size(bytes: u64) -> String {
    for (unit, divisor) in [("GiB", 1 << 30), ("MiB", 1 << 20), ("KiB", 1 << 10)] {
        if bytes >= divisor && bytes.is_multiple_of(divisor) {
            return format!("{} {unit}", bytes / divisor);
        }
    }
    format!("{bytes} B")
}

fn selection(
    batch: Vec<FileData>,
    filters: &str,
    max_bytes: Option<u64>,
) -> (Vec<ChosenFile>, Vec<FileEntry>) {
    #[cfg(target_arch = "wasm32")]
    use dioxus::web::WebFileExt;

    let mut accepted = Vec::new();
    let mut rejected = Vec::new();
    for (index, data) in batch.into_iter().enumerate() {
        let name = data.name();
        let size = data.size();
        let media_type = data.content_type().unwrap_or_default();
        let reject = |message| FileEntry {
            id: index.to_string(),
            name: name.clone(),
            size,
            status: FileStatus::Error(message),
        };
        if let Some(message) = check_file(&name, size, &media_type, filters, max_bytes) {
            rejected.push(reject(message));
            continue;
        }
        #[cfg(target_arch = "wasm32")]
        let Some(file) = data.get_web_file() else {
            rejected.push(reject("Could not open this file. Choose it again.".into()));
            continue;
        };
        accepted.push(ChosenFile {
            name,
            size,
            media_type,
            #[cfg(target_arch = "wasm32")]
            file,
        });
    }
    (accepted, rejected)
}

// Clear the browser's selection once the handles are retained. The next
// change event must also fire when the user chooses the same file again.
fn reset_picker(_id: &str) {
    #[cfg(target_arch = "wasm32")]
    {
        use wasm_bindgen::JsCast;
        if let Some(input) = web_sys::window()
            .and_then(|window| window.document())
            .and_then(|doc| doc.get_element_by_id(_id))
            .and_then(|el| el.dyn_into::<web_sys::HtmlInputElement>().ok())
        {
            input.set_value("");
        }
    }
}

/// A multiple file input with an equivalent drop target. Both paths apply
/// comma-separated extensions, exact MIME types or type wildcards in `accept`
/// and a per-file `max_bytes`. Only accepted files reach `on_choose`.
/// Return their entries via `files` and handle removal by stable ID.
#[component]
pub fn FileDropzone(
    id: String,
    label: String,
    on_choose: EventHandler<Vec<ChosenFile>>,
    on_remove: EventHandler<String>,
    #[props(default)] files: Vec<FileEntry>,
    accept: Option<String>,
    max_bytes: Option<u64>,
    #[props(default)] size: ControlSize,
    #[props(default)] disabled: bool,
    hint: Option<String>,
    error: Option<String>,
) -> Element {
    let mut rejected = use_signal(Vec::<FileEntry>::new);
    let mut depth = use_signal(|| 0usize);
    let dragging = !disabled && depth() > 0;
    let filters = accept.as_deref().unwrap_or_default().trim().to_owned();
    let mut help = Vec::new();
    if !filters.is_empty() {
        help.push(filters.clone());
    }
    if let Some(limit) = max_bytes {
        help.push(format!("Up to {} per file", file_size(limit)));
    }
    if let Some(hint) = hint {
        help.push(hint);
    }
    let hint = (!help.is_empty()).then(|| help.join(" · "));
    let invalid = error.is_some() || !rejected.read().is_empty();
    let mut description = described_by(&id, hint.is_some(), error.is_some(), false);
    if !rejected.read().is_empty() {
        let rejections = format!("{id}-rejections");
        description = Some(match description {
            Some(ids) => format!("{ids} {rejections}"),
            None => rejections,
        });
    }
    let choose = use_callback(move |batch: Vec<FileData>| {
        if disabled || batch.is_empty() {
            return;
        }
        let (accepted, errors) = selection(batch, &filters, max_bytes);
        rejected.set(errors);
        if !accepted.is_empty() {
            on_choose.call(accepted);
        }
    });
    let input_id = id.clone();
    let removal_target = id.clone();
    let rejected_target = id.clone();
    let count = files.len();
    let noun = if count == 1 { "file" } else { "files" };
    rsx! {
        Field { id: id.clone(), label: label.clone(), size, hint, error, label_id: true,
            div {
                class: "ui-dropzone", "data-dragging": dragging.then_some("true"),
                ondragenter: move |event| {
                    event.prevent_default();
                    if !disabled { depth += 1; }
                },
                ondragover: move |event| event.prevent_default(),
                ondragleave: move |_| depth.set(depth().saturating_sub(1)),
                ondrop: move |event| {
                    event.prevent_default();
                    event.stop_propagation();
                    depth.set(0);
                    if !disabled { choose.call(event.files()); }
                },
                span { class: "ui-row", aria_hidden: "true",
                    Icon { glyph: Glyph::Files, size: 20 }
                    if disabled { "File selection unavailable" }
                    else if dragging { "Release to add files" }
                    else { "Drop files here" }
                }
                span { class: "ui-file-pick",
                    span { id: "{id}-choose", "Choose files" }
                    input {
                        id: "{id}", r#type: "file", multiple: true, accept, disabled,
                        aria_labelledby: "{id}-label {id}-choose",
                        aria_invalid: invalid.then_some("true"), aria_describedby: description,
                        onchange: move |event| {
                            let batch = event.files();
                            reset_picker(&input_id);
                            choose.call(batch);
                        }
                    }
                }
            }
            span { class: "ui-sr-only", role: "status", aria_atomic: "true",
                "{label} · {count} {noun} selected"
            }
            if !rejected.read().is_empty() {
                ul { id: "{id}-rejections", class: "ui-file-list", aria_label: "Rejected files",
                    for (index, entry) in rejected().into_iter().enumerate() {
                        FileLine { key: "{entry.id}", entry, size, disabled, position: "rejected file {index + 1}",
                            on_remove: {
                                let target = rejected_target.clone();
                                move |key| {
                                    rejected.write().retain(|file| file.id != key);
                                    focus_id(&target);
                                }
                            }
                        }
                    }
                }
            }
            if !files.is_empty() {
                ul { class: "ui-file-list", aria_label: "{label} files",
                    for (index, entry) in files.into_iter().enumerate() {
                        FileLine { key: "{entry.id}", entry, size, disabled, position: "file {index + 1} of {count}",
                            on_remove: {
                                let target = removal_target.clone();
                                move |key| {
                                    on_remove.call(key);
                                    focus_id(&target);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn FileLine(
    entry: FileEntry,
    position: String,
    size: ControlSize,
    disabled: bool,
    on_remove: EventHandler<String>,
) -> Element {
    let bytes = file_size(entry.size);
    rsx! {
        li {
            div { class: "ui-file-detail",
                div { class: "ui-row",
                    span { "{entry.name}" }
                    code { "{bytes}" }
                }
                match entry.status {
                    FileStatus::Queued => rsx! { span { class: "ui-caption", "Queued" } },
                    FileStatus::Uploading(value) => rsx! {
                        Progress { label: "Uploading {entry.name}", variant: ProgressVariant::Pixel, value: value.map(f64::from) }
                    },
                    FileStatus::Complete => rsx! {
                        span { class: "ui-row ui-file-done", role: "status",
                            Icon { glyph: Glyph::Check }
                            "Uploaded"
                        }
                    },
                    FileStatus::Error(message) => rsx! {
                        span { class: "ui-field-error", role: "alert",
                            span { class: "ui-sr-only", "{entry.name} — " }
                            "{message}"
                        }
                    },
                }
            }
            Button {
                label: "Remove {entry.name}, {position}", icon_only: true, icon: Glyph::Close,
                variant: ButtonVariant::Ghost, size, disabled,
                on_press: move |_| on_remove.call(entry.id.clone()),
            }
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-dropzone {
    background:var(--canvas-band); color:var(--muted);
    display:flex; flex-wrap:wrap; align-items:center; justify-content:center;
    gap:var(--space-3); padding:var(--space-6) var(--space-4);
    border:var(--stroke-hairline) dashed var(--edge);
    transition:border-color var(--motion-base) var(--ease-standard), background-color var(--motion-base) var(--ease-standard);
}
.ui-dropzone:not(:has(:disabled)):is(:hover,.ui-preview-hover *) { color:var(--text); border-color:var(--edge-strong) }
.ui-dropzone:not(:has(:disabled)):is([data-dragging],:active,.ui-preview-press *) {
    background:var(--selected); color:var(--accent); border-color:currentColor; border-style:solid;
}
.ui-dropzone:has([aria-invalid=true]) { border-color:var(--danger) }
.ui-dropzone:has(:disabled) { border-color:var(--border) }
.ui-file-pick {
    position:relative; display:inline-grid; place-items:center;
    padding:var(--space-1) var(--control-padding); min-block-size:var(--control-height);
    color:var(--on-action); background:var(--action); text-transform:uppercase;
    font:var(--type-label); letter-spacing:var(--tracking-label);
    border:var(--stroke-hairline) solid var(--action-edge);
}
.ui-file-pick:has(:disabled) { color:var(--muted); background:var(--canvas); border-color:var(--border) }
.ui-file-pick:has(:enabled):is(:hover,.ui-preview-hover *) { background:var(--action-hover) }
.ui-file-pick:has(:enabled):is(:active,.ui-preview-press *) { background:var(--action-pressed) }
.ui-file-pick:has(:focus-visible),.ui-preview-focus .ui-file-pick {
    outline:var(--stroke-focus) solid var(--focus); outline-offset:var(--stroke-offset);
}
.ui .ui-file-pick input[type=file] {
    position:absolute; inset:0; margin:0; padding:0; border:0;
    opacity:0; inline-size:100%; block-size:100%;
}
.ui-file-pick input:enabled,.ui-file-pick input:enabled::file-selector-button { cursor:pointer }
.ui-file-list { margin:0; padding:0; list-style:none }
.ui-file-list li {
    display:flex; align-items:center; gap:var(--space-3);
    padding-block:var(--space-3); border-block-end:var(--stroke-hairline) solid var(--border);
}
.ui-file-detail { flex:1; display:grid; gap:var(--space-1); grid-template-columns:minmax(0,1fr) }
.ui-file-detail code { color:var(--muted) }
.ui-file-done { color:var(--success) }
@media (forced-colors:active) {
    .ui .ui-file-pick,.ui .ui-dropzone { border-color:ButtonText }
    .ui .ui-dropzone[data-dragging] { border-color:Highlight }
}
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::forms::render;

    #[test]
    fn chooser_and_drop_share_mime_extension_and_inclusive_size_rules() {
        let filters = ".bbmodel, .tar.gz, image/*, audio/ogg";
        for (name, mime) in [
            ("coral.BBMODEL", ""),
            ("map.tar.GZ", "application/gzip"),
            ("tile", "IMAGE/PNG"),
            ("sound.ogg", "audio/ogg"),
        ] {
            assert_eq!(check_file(name, 2048, mime, filters, Some(2048)), None);
            assert!(check_file(name, 2049, mime, filters, Some(2048)).is_some());
        }
        assert!(!accepts(filters, "map.tar.gz.tmp", "application/zip"));
        assert!(!accepts(filters, "map", "imagefake/png"));
        assert!(!accepts(filters, "map", ""));
        assert!(accepts("", "map", ""));
        assert_eq!(file_size(1 << 20), "1 MiB");
        assert_eq!(file_size(1025), "1025 B");
    }

    #[test]
    fn file_list_keeps_duplicate_names_distinct_and_reports_owner_feedback() {
        let html = render(|| {
            let item = ChosenFile {
                name: "tile.png".into(),
                size: 1024,
                media_type: "image/png".into(),
            };
            let mut first = item.queued("ocean");
            let mut second = item.queued("beach");
            first.status = FileStatus::Uploading(Some(32));
            second.status = FileStatus::Error("Choose a smaller tile.".into());
            assert_ne!(first.id, second.id);
            rsx! {
                FileDropzone {
                    id: "tiles", label: "Tiles", accept: "image/*", max_bytes: 4096,
                    files: vec![first,second], on_choose: |_| {}, on_remove: |_| {},
                    error: "Review these files.",
                }
            }
        });
        for part in [
            "type=\"file\"",
            "for=\"tiles\"",
            "accept=\"image/*\"",
            "multiple",
            "Up to 4 KiB per file",
            "aria-labelledby=\"tiles-label tiles-choose\"",
            "aria-describedby=\"tiles-hint tiles-error\"",
            "class=\"ui-dropzone\"",
            "role=\"progressbar\"",
            "aria-valuenow=\"32\"",
            "Choose a smaller tile.",
            "role=\"alert\"",
        ] {
            assert!(html.contains(part), "{part} missing in {html}");
        }
        assert!(html.contains("2 files selected"));
        assert!(html.contains("aria-label=\"Remove tile.png, file 1 of 2\""));
        assert!(html.contains("aria-label=\"Remove tile.png, file 2 of 2\""));
    }
}
