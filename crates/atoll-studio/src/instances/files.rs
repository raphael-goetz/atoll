//! Read-only workspace browser. The node resolves every path inside the
//! instance workspace and refuses links, so links are listed but not opened.

use atoll_client::Client;
use atoll_types::{
    ApiError, GroupId, InstanceId, NetworkId,
    instances::{FileContent, FileKind, FileListing, InstanceFile, MAX_FILE_BYTES, workspace_path},
};
use atoll_ui::{
    Alert, AlertTone, Button, ButtonVariant, Card, CodeBlock, DataTable, EmptyKind, EmptyState,
    ReadState, TableCell, TableColumn, TableRow, format_number,
};
use dioxus::prelude::*;

use super::failure;
use crate::Route;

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

fn state<T>(result: Option<Result<T, ApiError>>) -> ReadState<T> {
    match result {
        None => ReadState::Loading,
        Some(Ok(data)) => ReadState::Ready(data),
        Some(Err(error)) => ReadState::Failed {
            message: failure(&error),
        },
    }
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
) -> Element {
    let valid =
        workspace_path(&path).is_ok() && file.as_deref().is_none_or(|f| workspace_path(f).is_ok());
    let target = move |path: String| InstanceFile {
        network_id: network,
        group_id,
        instance_id,
        path,
    };
    let listing = use_resource(use_reactive((&path,), move |(path,)| async move {
        if workspace_path(&path).is_err() {
            return None;
        }
        Some(call::<FileListing>(&client(), "instance.files.list", &target(path)).await)
    }));
    let content = use_resource(use_reactive((&file,), move |(file,)| async move {
        let file = file.filter(|f| workspace_path(f).is_ok())?;
        Some(call::<FileContent>(&client(), "instance.files.read", &target(file)).await)
    }));
    if !valid {
        return rsx! {
            Alert { tone: AlertTone::Danger, title: "Path outside the workspace",
                body: "Use a relative path inside the instance workspace." }
        };
    }
    let listing = state(listing.read().clone().flatten());
    let content = file
        .as_ref()
        .map(|_| state(content.read().clone().flatten()));
    rsx! {
        FilePanel { network, group_id, instance_id, path, listing, file, content }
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
                        FileKind::File => {
                            (entry.name.clone(), href(&path, Some(full.clone())), "File")
                        }
                        FileKind::Link => {
                            (entry.name.clone(), href(&path, None), "Link, not followed")
                        }
                        FileKind::Other => (entry.name.clone(), href(&path, None), "Special file"),
                    };
                    TableRow {
                        id: format!("entry-{index}"),
                        label,
                        href: target,
                        cells: vec![
                            TableCell::Text(kind.into()),
                            if entry.kind == FileKind::File {
                                TableCell::Number(entry.size as f64, size(entry.size))
                            } else {
                                TableCell::Unavailable
                            },
                            entry.modified.map_or(TableCell::Unavailable, |at| {
                                TableCell::Text(
                                    at.into_jiff().strftime("%Y-%m-%d %H:%M UTC").to_string(),
                                )
                            }),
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
        div { class: "ui-stack",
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
            p { class: "ui-caption", "Read only. Files outside the instance workspace and linked files cannot be opened." }
            if truncated {
                Alert { tone: AlertTone::Warning, title: "Listing shortened", body: "Only the first 1,000 entries are shown." }
            }
            DataTable { id: "instance-files", title: "Files in {crumbs_label(&path)}", primary: "Name", shell_links: true,
                columns: vec![column("Type", false), column("Size", true), column("Modified", false)],
                rows, on_intent: |_| {},
                empty: rsx! { EmptyState { title: "Empty folder", kind: EmptyKind::NoMatches, compact: true,
                    guidance: "This folder has no files." } } }
            if let (Some(name), Some(content)) = (file, content) {
                FileViewer { name, content }
            }
        }
    }
}

fn crumbs_label(path: &str) -> String {
    if path.is_empty() {
        "the workspace".into()
    } else {
        path.to_owned()
    }
}

#[component]
fn FileViewer(name: String, content: ReadState<FileContent>) -> Element {
    rsx! {
        Card { title: "{name}",
            match content {
                ReadState::Loading | ReadState::Stale { .. } => rsx! { p { role: "status", aria_busy: "true", "Reading the file" } },
                ReadState::Empty => rsx! { p { "Empty file" } },
                ReadState::Failed { message } => rsx! {
                    Alert { tone: AlertTone::Danger, title: "File unavailable", body: message }
                },
                ReadState::Ready(content) => rsx! {
                    div { class: "ui-stack",
                        p { class: "ui-caption", "{size(content.size)} · read access is audited" }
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
