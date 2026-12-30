//! Keep relative names, including nested files with the same base name.
//! Never send the local folder's name or repository metadata to the host.
use std::{collections::BTreeMap, time::Duration};

use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode};
use atoll_ui::{Button, ButtonVariant, Choice, Field, RadioGroup, TextField};
use dioxus::{html::FileData, prelude::*};
use serde_json::{Value, json};

use super::{Change, Session, offers, refusal};

fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::InvalidInput, message)
}

async fn contents(file: &FileData) -> Result<Vec<u8>, ApiError> {
    let changed = || invalid("A file could not be read. Choose the folder again.");
    // FileReader's load event doesn't fire if the file disappears. Await
    // the browser promise so a failed read also releases the form.
    #[cfg(target_arch = "wasm32")]
    let bytes = {
        let file = file
            .inner()
            .downcast_ref::<web_sys::File>()
            .ok_or_else(changed)?;
        let buffer = wasm_bindgen_futures::JsFuture::from(file.array_buffer())
            .await
            .map_err(|_| changed())?;
        js_sys::Uint8Array::new(&buffer).to_vec()
    };
    #[cfg(not(target_arch = "wasm32"))]
    let bytes = file.read_bytes().await.map_err(|_| changed())?.to_vec();
    if bytes.len() as u64 != file.size() {
        return Err(changed());
    }
    Ok(bytes)
}

async fn folder(files: Vec<FileData>) -> Result<Vec<u8>, ApiError> {
    let mut root = None;
    let mut total = 0u64;
    let mut entries = BTreeMap::new();
    for file in files {
        let path = file.path();
        let (first, name) = path.to_str().and_then(|path| path.split_once('/'))
            .ok_or_else(|| invalid("Choose the folder containing part.toml. This browser must support folder uploads."))?;
        if first.is_empty() || root.get_or_insert_with(|| first.to_owned()).as_str() != first {
            return Err(invalid("Choose one part folder."));
        }
        if name == ".git" || name.starts_with(".git/") {
            continue;
        }
        if entries.len() >= 1024 {
            return Err(invalid("Use at most 1,024 files and directories."));
        }
        total = total.saturating_add(file.size());
        if total > 32 * 1024 * 1024 {
            return Err(invalid("Keep the folder within 32 MiB."));
        }
        if entries.insert(name.to_owned(), file).is_some() {
            return Err(invalid("Choose a folder with unique file names."));
        }
    }
    let manifest = entries
        .remove("part.toml")
        .ok_or_else(|| invalid("Choose the folder containing part.toml."))?;
    let header = contents(&manifest).await?;
    let text = std::str::from_utf8(&header).map_err(|_| invalid("Save part.toml as UTF-8."))?;
    atoll_part::parse(text).map_err(|problems| {
        invalid(
            problems
                .first()
                .map_or_else(|| "Check part.toml.".into(), ToString::to_string),
        )
    })?;
    let mut bytes = BTreeMap::from([("part.toml".into(), header)]);
    for (name, file) in entries {
        bytes.insert(name, contents(&file).await?);
    }
    atoll_part::encode_folder(&bytes).map_err(|error| invalid(error.to_string()))
}

enum Selection {
    Files(Vec<FileData>),
    Git(atoll_part::Git),
}

impl Selection {
    async fn stage(self, client: Client, id: Option<String>) -> Result<Change, ApiError> {
        let client = client.with_timeout(Duration::from_secs(120));
        let receipt = match self {
            Self::Files(files) => {
                use futures_util::future::{Either, select};
                let read = std::pin::pin!(folder(files));
                let deadline = std::pin::pin!(crate::live::wait(30_000));
                let Either::Left((bundle, _)) = select(read, deadline).await else {
                    return Err(invalid(
                        "Reading the folder took over 30 seconds. Try a local copy.",
                    ));
                };
                client.upload::<Value>("part", None, bundle?).await?
            }
            Self::Git(git) => {
                if !git.valid() {
                    return Err(invalid(
                        "Use a public HTTPS address without credentials and a full commit ID of 40 or 64 lowercase hex digits.",
                    ));
                }
                crate::library::change(&client, "part.fetch", json!(git)).await?
            }
        };
        let upload = receipt["upload"]
            .as_str()
            .ok_or_else(|| invalid("Atoll did not return the checked folder. Try again."))?;
        let (op, action, input) = match id {
            Some(id) => ("part.update", "Update", json!({"id":id,"upload":upload})),
            None => ("part.install", "Install", json!({"upload":upload})),
        };
        Ok(Change {
            op,
            action: action.into(),
            input,
            summary: String::new(),
            destructive: false,
        })
    }
}

#[component]
pub(super) fn Source(
    id: Option<String>,
    mut request: Signal<Option<Change>>,
    mut sending: Signal<bool>,
) -> Element {
    let session = use_context::<Session>();
    let mut choice = use_signal(|| "folder".to_owned());
    let mut files = use_signal(Vec::<FileData>::new);
    let mut url = use_signal(String::new);
    let mut commit = use_signal(String::new);
    let mut error = use_signal(String::new);
    let fetch = offers(&session.catalog.read(), "part.fetch");
    let git = fetch && choice() == "git";
    let locked = sending() || request.read().is_some();
    let ready = if git {
        !url.read().trim().is_empty() && !commit.read().trim().is_empty()
    } else {
        !files.read().is_empty()
    };
    rsx! {
        div { class:"ui-stack",
            if fetch {
                RadioGroup { id:"part-source", label:"Where is the part?",
                    options:vec![Choice::new("folder","Folder"),Choice::new("git","Git address")],
                    value:choice(), disabled:locked, on_select:move |value| {
                        files.set(Vec::new());
                        error.set(String::new());
                        choice.set(value);
                    }
                }
            }
            if git {
                TextField { id:"part-url", label:"Public Git address", value:url(), required:true,
                    hint:"Use an HTTPS address without a password or access key.",
                    max_length:512, disabled:locked, on_edit:move |value|url.set(value) }
                TextField { id:"part-commit", label:"Full commit ID", value:commit(), required:true,
                    hint:"Copy all 40 or 64 characters of the commit ID.",
                    disabled:locked, on_edit:move |value|commit.set(value) }
            } else {
                Field { id:"part-folder", label:"Part folder",
                    hint:"Choose the folder containing part.toml. Review sends every file except Git history to Atoll. Leave out private files.",
                    input { id:"part-folder", r#type:"file", "webkitdirectory":"true", multiple:true,
                        aria_describedby:"part-folder-hint", disabled:locked,
                        onchange:move |event| {
                            error.set(String::new());
                            files.set(event.files());
                        }
                    }
                }
            }
            if !error.read().is_empty() { p { role:"alert", "{error}" } }
            Button { id:"part-review", variant:ButtonVariant::Game,
                label:if id.is_some() { "Review update" } else { "Review part" },
                disabled:locked || !ready || !session.connected(), pending:sending().then(||"Checking".to_owned()),
                on_press:move |_| {
                    if *sending.peek() || request.peek().is_some() || !session.connected() { return; }
                    let selection = if git {
                        Selection::Git(atoll_part::Git { url:url.read().trim().into(), commit:commit.read().trim().into() })
                    } else {
                        Selection::Files(files())
                    };
                    let client = session.client.peek().clone();
                    let id = id.clone();
                    sending.set(true);
                    error.set(String::new());
                    spawn(async move {
                        let result = selection.stage(client, id).await;
                        sending.set(false);
                        match result {
                            Ok(change) if request.peek().is_none() => request.set(Some(change)),
                            Ok(_) => {}
                            Err(e) if e.code == ErrorCode::Unauthorized => session.expired.call(()),
                            Err(e) => error.set(refusal(&e)),
                        }
                    });
                }
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use dioxus_html::SerializedFileData;

    fn file(name: &str, size: u64) -> FileData {
        FileData::new(SerializedFileData {
            path: name.into(),
            size,
            last_modified: 0,
            content_type: None,
            contents: Some("abc".into()),
        })
    }

    #[tokio::test]
    async fn a_wrong_folder_or_changed_file_stops_before_upload() {
        let header = file("part/part.toml", 3);
        for (files, why) in [
            (vec![file("part.toml", 3)], "folder uploads"),
            (vec![file("part/info.txt", 3)], "containing part.toml"),
            (
                vec![header.clone(), file("other/file", 3)],
                "one part folder",
            ),
            (vec![header.clone(), header.clone()], "unique file names"),
            (vec![header.clone(), file("part/large", u64::MAX)], "32 MiB"),
            (vec![file("part/part.toml", 5)], "Choose the folder again"),
            (vec![header], "part.toml"),
        ] {
            let error = folder(files).await.unwrap_err();
            assert!(error.message.contains(why), "{}", error.message);
        }
    }
}
