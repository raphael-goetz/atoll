//! Read-only workspace browser. The node resolves every path inside the
//! instance workspace and refuses links, so links are listed but not opened.

use atoll_client::Client;
use atoll_types::{
    ApiError, ErrorCode, GroupId, InstanceId, NetworkId, Timestamp,
    instances::{FileContent, FileKind, FileListing, InstanceFile, MAX_FILE_BYTES, workspace_path},
};
use atoll_ui::{
    Alert, AlertTone, Button, ButtonVariant, CodeBlock, DataTable, ReadState, TableCell,
    TableColumn, TableIntent, TableRow, format_number, format_quantity, page::Ago,
};
use dioxus::prelude::*;

use super::failure;
use crate::{Route, live};

fn join(path: &str, name: &str) -> String {
    if path.is_empty() {
        name.to_owned()
    } else {
        format!("{path}/{name}")
    }
}

fn size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{} B", format_number(bytes))
    }
}

async fn call<T: serde::de::DeserializeOwned>(
    client: &Client,
    operation: &str,
    input: &InstanceFile,
) -> Result<T, ApiError> {
    Ok(client.read::<T>(operation, input).await?.output)
}

fn state<T: Clone>(result: &live::Kept<T>) -> ReadState<T> {
    match (&result.value, &result.error) {
        (Some(data), _) => ReadState::Ready(data.clone()),
        (_, Some(error)) => ReadState::Failed {
            message: failure(error),
        },
        _ => ReadState::Loading,
    }
}

#[derive(Default)]
struct Preview {
    file: Option<String>,
    data: live::Kept<FileContent>,
}

impl Preview {
    fn select(&mut self, file: Option<String>) {
        if self.file != file {
            self.file = file;
            self.data = live::Kept::default();
        }
    }
}

// Keep dates sortable as instants even when multiple rows say “a minute ago”.
fn modified(at: Timestamp, now: Timestamp) -> TableCell {
    let seconds = now.duration_since(at).unwrap_or_default().as_secs();
    let label = match seconds {
        0..60 => "Just now".into(),
        60..3600 => format!(
            "{} ago",
            format_quantity((seconds / 60) as usize, "minute", "minutes")
        ),
        3600..86400 => format!(
            "{} ago",
            format_quantity((seconds / 3600) as usize, "hour", "hours")
        ),
        _ => crate::staff::history::day(at),
    };
    TableCell::Number(at.into_jiff().as_second() as f64, label)
}

/// Loads the directory and the selected file named by the route.
#[component]
pub(crate) fn FileBrowser(
    client: Signal<Client>,
    network: NetworkId,
    group_id: GroupId,
    instance_id: InstanceId,
    path: String,
    file: Option<String>,
    can_read: bool,
) -> Element {
    if workspace_path(&path).is_err()
        || file
            .as_deref()
            .is_some_and(|f| f.is_empty() || workspace_path(f).is_err())
    {
        return rsx! {
            Alert { tone: AlertTone::Danger, title: "Path outside the workspace",
                body: "Choose a file or folder in this server’s workspace." }
            Button { label: "Open workspace", shell_link: true,
                href: Route::instance(Some(network), group_id, instance_id, Some("files"), None, None).to_string() }
        };
    }
    let path = path.trim_end_matches('/').to_owned();
    let key = format!("{network}/{group_id}/{instance_id}/{can_read}/{path}");
    let requests = rsx! {
        FileRequests { key: "{key}",
            client, network, group_id, instance_id, path, file, can_read }
    };
    // Reconcile inside a fragment so a folder change cancels its old reads.
    rsx! { {requests} }
}

#[component]
fn FileRequests(
    client: Signal<Client>,
    network: NetworkId,
    group_id: GroupId,
    instance_id: InstanceId,
    path: String,
    file: Option<String>,
    can_read: bool,
) -> Element {
    let target = move |path: String| InstanceFile {
        network_id: network,
        group_id,
        instance_id,
        path,
    };
    let directory = target(path.clone());
    let (listing, retry) = live::use_kept(move || {
        let directory = directory.clone();
        async move { call::<FileListing>(&client(), "instance.files.list", &directory).await }
    });
    let lost_access = use_memo(move || {
        listing
            .read()
            .error
            .as_ref()
            .is_some_and(|e| matches!(e.code, ErrorCode::Forbidden | ErrorCode::Unauthorized))
    });
    let mut preview = use_signal(Preview::default);
    let mut content = use_resource(use_reactive((&file,), move |(file,)| async move {
        let file = file.filter(|_| can_read && !lost_access());
        preview.write().select(file.clone());
        if let Some(path) = file {
            let result = call::<FileContent>(&client(), "instance.files.read", &target(path)).await;
            preview.write().data.update(result);
        }
    }));
    let entries = listing.read();
    let selected = preview.read();
    // Never display text or even its age under a different file's name.
    let entry = file
        .as_ref()
        .filter(|_| can_read && !lost_access())
        .map(|name| {
            if selected.file.as_ref() == Some(name) {
                state(&selected.data)
            } else {
                ReadState::Loading
            }
        });
    rsx! {
        if let Some(at)=entries.stale_since(){live::RefreshNotice {last_success:at,on_retry:retry}}
        if entry.is_some() && selected.file==file && let Some(at)=selected.data.stale_since(){
            live::RefreshNotice {last_success:at,on_retry:move |_|content.restart()}
        }
        FilePanel { network, group_id, instance_id, path, listing:state(&entries), file,
            content:entry, can_read, on_retry: retry, on_read_again: move |_| content.restart() }
    }
}

/// Presentational browser: breadcrumb, listing and the read-only viewer.
#[component]
pub(crate) fn FilePanel(
    network: NetworkId,
    group_id: GroupId,
    instance_id: InstanceId,
    path: String,
    listing: ReadState<FileListing>,
    file: Option<String>,
    content: Option<ReadState<FileContent>>,
    #[props(default = true)] can_read: bool,
    on_retry: Option<EventHandler<()>>,
    on_read_again: Option<EventHandler<()>>,
) -> Element {
    let href = |path: &str, file: Option<String>| {
        Route::instance(
            Some(network),
            group_id,
            instance_id,
            Some("files"),
            Some(path.to_owned()),
            file,
        )
        .to_string()
    };
    let mut crumbs = vec![("Workspace".to_owned(), href("", None))];
    let mut prefix = String::new();
    for part in path.split('/').filter(|p| !p.is_empty()) {
        prefix = join(&prefix, part);
        crumbs.push((part.to_owned(), href(&prefix, None)));
    }
    let last = crumbs.len() - 1;
    let truncated = matches!(&listing, ReadState::Ready(l) if l.truncated);
    let now = Timestamp::now();
    let mut changed = None;
    let rows = match listing {
        ReadState::Ready(listing) if listing.entries.is_empty() => ReadState::Empty,
        ReadState::Ready(listing) => ReadState::Ready(
            listing
                .entries
                .iter()
                .enumerate()
                .map(|(index, entry)| {
                    let full = join(&path, &entry.name);
                    let (label, target, kind) = match entry.kind {
                        FileKind::Directory => {
                            (format!("{}/", entry.name), href(&full, None), "Folder")
                        }
                        FileKind::File if can_read => {
                            (entry.name.clone(), href(&path, Some(full.clone())), "File")
                        }
                        FileKind::File => (entry.name.clone(), href(&path, None), "File"),
                        FileKind::Link => {
                            (entry.name.clone(), href(&path, None), "Link, not followed")
                        }
                        FileKind::Other => (entry.name.clone(), href(&path, None), "Special file"),
                    };
                    if file.as_deref() == Some(full.as_str()) {
                        changed = entry.modified;
                    }
                    TableRow {
                        id: format!("entry-{index}"),
                        label,
                        href: target,
                        cells: vec![
                            TableCell::Text(kind.into()),
                            if entry.kind == FileKind::File {
                                TableCell::Number(entry.size as f64, size(entry.size))
                            } else {
                                TableCell::Text(String::new())
                            },
                            entry
                                .modified
                                .map_or(TableCell::Unavailable, |at| modified(at, now)),
                        ],
                        selected: file.as_deref() == Some(full.as_str()),
                        actions: vec![],
                    }
                })
                .collect(),
        ),
        ReadState::Stale { .. } | ReadState::Loading => ReadState::Loading,
        ReadState::Empty => ReadState::Empty,
        ReadState::Failed { message } => ReadState::Failed { message },
    };
    let column = |label: &str, numeric: bool| TableColumn {
        label: label.into(),
        numeric,
        secondary: true,
    };
    rsx! {
        div { class: "ui-stack server-files",
            if last > 0 {
                nav { class: "ui-row", aria_label: "Workspace path",
                    for (index, (name, link)) in crumbs.into_iter().enumerate() {
                        if index == last {
                            span { key: "{index}", aria_current: "page", strong { "{name}" } }
                        } else {
                            span { key: "{index}", class: "ui-row",
                                Button { label: name, variant: ButtonVariant::Quiet, shell_link: true, href: link }
                                span { aria_hidden: "true", "/" }
                            }
                        }
                    }
                }
            }
            if !can_read {
                p { class: "ui-caption", "You can browse folders. Ask an administrator for access to read files." }
            }
            if truncated {
                Alert { tone: AlertTone::Warning, title: "Listing shortened", body: "Only the first 1,000 entries are shown." }
            }
            DataTable { id: "instance-files", title: "Folder contents", primary: "Name", shell_links: true,
                columns: vec![column("Type", false), column("Size", true), column("Modified", true)],
                rows, on_intent: move |intent| if intent == TableIntent::Retry && let Some(retry) = on_retry { retry.call(()); },
                empty: rsx! { p { "This folder is empty." } } }
            if can_read && let (Some(name), Some(content)) = (file, content) {
                FileViewer { name, content, changed, on_read_again }
            }
        }
    }
}

#[component]
fn FileViewer(
    name: String,
    content: ReadState<FileContent>,
    changed: Option<Timestamp>,
    on_read_again: Option<EventHandler<()>>,
) -> Element {
    rsx! {
        section { class: "ui-stack", aria_label: "File preview",
            h3 { class: "ui-data-heading", "{name}" }
            match content {
                ReadState::Loading | ReadState::Stale { .. } => rsx! { p { role: "status", aria_busy: "true", "Reading the file" } },
                ReadState::Empty => rsx! { p { "Empty file" } },
                ReadState::Failed { message } => rsx! {
                    Alert { tone: AlertTone::Danger, title: "File unavailable", body: message }
                    if let Some(retry) = on_read_again {
                        Button { label: "Try again", on_press: retry }
                    }
                },
                ReadState::Ready(content) => rsx! {
                    div { class: "ui-stack",
                        p { class: "ui-caption", "{size(content.size)}"
                            if let Some(at) = changed { " · Modified " Ago { at: at.to_string() } }
                            " · Atoll records who opens this file."
                        }
                        if content.redacted {
                            Alert { tone: AlertTone::Info, title: "Values masked",
                                body: "Credentials and personal data in this file are shown as [redacted]." }
                        }
                        if content.binary {
                            Alert { tone: AlertTone::Info, title: "Binary file",
                                body: "This file is not text, so it is not shown." }
                        } else {
                            if content.truncated {
                                Alert { tone: AlertTone::Warning, title: "Preview shortened",
                                    body: format!("Showing the first {} of {}.", size(MAX_FILE_BYTES), size(content.size)) }
                            }
                            CodeBlock { filename: name.clone(), code: content.text.clone().unwrap_or_default() }
                        }
                    }
                },
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use atoll_types::instances::FileEntry;

    #[test]
    fn browsing_without_read_access_never_offers_or_displays_a_file() {
        let listing = FileListing {
            entries: vec![FileEntry {
                name: "settings.toml".into(),
                kind: FileKind::File,
                size: 12,
                modified: None,
            }],
            ..FileListing::default()
        };
        let content = FileContent {
            path: "settings.toml".into(),
            text: Some("example = 42".into()),
            ..FileContent::default()
        };
        let html = dioxus::ssr::render_element(rsx! {
            FilePanel {
                network: NetworkId::generate(), group_id: GroupId::generate(), instance_id: InstanceId::generate(),
                path: "", listing: ReadState::Ready(listing), file: "settings.toml",
                content: ReadState::Ready(content), can_read: false,
            }
        });
        assert!(html.contains("settings.toml") && html.contains("access to read files"));
        assert!(!html.contains("file=settings.toml") && !html.contains("example = 42"));
    }

    #[test]
    fn only_a_retry_of_the_same_file_can_keep_its_last_preview() {
        let mut preview = Preview::default();
        preview.select(Some("notes.txt".into()));
        preview.data.update(Ok(FileContent {
            text: Some("saved text".into()),
            ..Default::default()
        }));
        preview.select(Some("notes.txt".into()));
        preview
            .data
            .update(Err(ApiError::new(ErrorCode::Unavailable, "Offline")));
        assert!(preview.data.stale_since().is_some());
        assert!(
            matches!(state(&preview.data),ReadState::Ready(content) if content.text.as_deref()==Some("saved text"))
        );
        preview.select(Some("rules.txt".into()));
        assert!(preview.data.stale_since().is_none());
        assert!(matches!(state(&preview.data), ReadState::Loading));
    }

    #[test]
    fn modification_age_keeps_a_numeric_sort_key_across_units() {
        let now: Timestamp = "2026-12-20T12:00:00Z".parse().unwrap();
        let earlier = now
            .checked_sub(std::time::Duration::from_secs(7200))
            .unwrap();
        let recent = now.checked_sub(std::time::Duration::from_secs(60)).unwrap();
        let (TableCell::Number(a, hours), TableCell::Number(b, minute)) =
            (modified(earlier, now), modified(recent, now))
        else {
            panic!("Modified must sort by time");
        };
        assert!(a < b);
        assert_eq!(hours, "2 hours ago");
        assert_eq!(minute, "1 minute ago");
        let yesterday = now
            .checked_sub(std::time::Duration::from_secs(86_400))
            .unwrap();
        assert!(matches!(modified(yesterday,now),TableCell::Number(_,s) if s=="2026-12-19"));
    }
}
