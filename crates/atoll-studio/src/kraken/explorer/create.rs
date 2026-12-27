//! Name and starting point only. Nothing is written until the editor has a
//! valid document. The editor owns the normal plan, version check and save.

use super::*;
use atoll_ui::{Modal, ModalKind, TextField};

fn new_key(name: &str, data: &Catalog) -> String {
    let path = name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("_")
        .to_ascii_lowercase();
    let path = if path.is_empty() {
        // Names need not use the Latin alphabet, but keys have a restricted alphabet.
        format!("content_{}", &blake3::hash(name.as_bytes()).to_hex()[..12])
    } else {
        path
    };
    let base = format!("studio:{path}");
    let mut key = base.clone();
    let mut suffix = 2;
    while data.entries.iter().any(|entry| entry.pin.key == key) {
        key = format!("{base}_{suffix}");
        suffix += 1;
    }
    key
}

fn asset_field(schema: &str) -> Option<&'static str> {
    match schema {
        "atoll.rig" | "atoll.block" | "atoll.item" => Some("/model"),
        "atoll.furniture" => Some("/shape/model"),
        "atoll.font" => Some("/glyphs/icon/source"),
        "atoll.sound" => Some("/variants/0/source/asset"),
        _ => None,
    }
}

fn prepare(
    schema: &str,
    mut payload: Value,
    name: &str,
    asset: Option<&Value>,
    copy: bool,
) -> Value {
    if schema == "atoll.item" {
        if !copy {
            payload = json!({"material":"minecraft:paper"});
        }
        payload["display_name"] = json!([{"text":name}]);
    } else if let Some(fields) = payload.as_object_mut() {
        for field in ["display_name", "name", "title"] {
            if let Some(text) = fields.get_mut(field).filter(|v| v.is_string()) {
                *text = json!(name);
                break;
            }
        }
    }
    if let Some(file) = asset {
        match schema {
            "atoll.rig" | "atoll.block" | "atoll.item" => payload["model"] = file.clone(),
            "atoll.furniture" => payload["shape"]["model"] = file.clone(),
            "atoll.sound" => payload["variants"] = json!([{"source":{"kind":"file","asset":file}}]),
            "atoll.font" => {
                payload["glyphs"] =
                    json!({"icon":{"kind":"bitmap","source":file,"height":8,"ascent":7}})
            }
            _ => {}
        }
    }
    payload
}

fn name_problem(name: &str) -> Option<&'static str> {
    if name.trim().is_empty() {
        return Some("Give it a name.");
    }
    if name.len() > 96 {
        return Some("Use a shorter name.");
    }
    None
}

#[component]
pub(super) fn New(
    data: Rc<Catalog>,
    schema: String,
    version: u32,
    draft: String,
    replace: bool,
    faces: Signal<Faces>,
    on_close: EventHandler<()>,
) -> Element {
    let cms = use_context::<Cms>();
    let mut start = use_context::<Signal<Option<editor::Start>>>();
    let mut name = use_signal(String::new);
    let mut method = use_signal(String::new);
    let mut asset = use_signal(|| Value::Null);
    let mut copy = use_signal(String::new);
    let mut pending = use_signal(|| false);
    let mut tried = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let label = kind_name(&schema);
    let sources = data
        .entries
        .iter()
        .filter(|row| {
            row.pin.schema == schema
                && row.pin.schema_version == version
                && !row.pin.tombstone
                && !row.delegated
        })
        .map(|r| {
            let label = faces
                .read()
                .get(&r.selection())
                .map_or_else(|| words(&r.pin.key), |f| f.name.clone());
            let from = if r.name == label || r.name.is_empty() {
                r.detail(&data)
            } else {
                r.name.clone()
            };
            Choice::new(r.selection(), format!("{label} · {from}"))
        })
        .collect::<Vec<_>>();
    let source = if copy().is_empty() {
        sources.first().map(|s| s.id.clone()).unwrap_or_default()
    } else {
        copy()
    };
    let field = asset_field(&schema).filter(|_| {
        cms.session
            .catalog
            .read()
            .iter()
            .any(|op| op.name == "asset.list")
    });
    let mut methods = vec![Choice::new("", "Empty")];
    if !sources.is_empty() {
        methods.push(Choice::new("copy", "Copy of…"));
    }
    if field.is_some() {
        methods.push(Choice::new("asset", "From the asset library"));
    }
    let chosen = method();
    let missing_file = chosen == "asset" && asset.read()["hash"].as_str().is_none();
    let submit = {
        let source = source.clone();
        let kind = schema.clone();
        move |_| {
            if pending() {
                return;
            }
            tried.set(true);
            let name = name().trim().to_owned();
            if name_problem(&name).is_some() || missing_file {
                return;
            }
            let copying = method() == "copy";
            let original = data
                .entries
                .iter()
                .find(|r| r.selection() == source)
                .cloned();
            let file = (method() == "asset").then(|| asset.read().clone());
            let key = new_key(&name, &data);
            let kind = kind.clone();
            let draft = draft.clone();
            pending.set(true);
            error.set(None);
            spawn(async move {
                let initial = if copying {
                    if let Some(row) = original {
                        row.read(cms).await.map(|mut row| row["payload"].take())
                    } else {
                        error.set(Some("Choose something to copy.".into()));
                        pending.set(false);
                        return;
                    }
                } else {
                    cms.read("schema.get", json!({"schema":kind,"version":version}))
                        .await
                        .map(|schema| editor::seed(&schema["json_schema"], &schema["json_schema"]))
                };
                match initial {
                    Ok(value) => {
                        let payload = prepare(&kind, value, &name, file.as_ref(), copying);
                        start.set(Some(editor::Start {
                            schema: kind.clone(),
                            version,
                            key,
                            payload,
                        }));
                        let editor = View::Entry {
                            schema: kind,
                            version,
                            id: String::new(),
                            draft,
                        };
                        if replace {
                            cms.nav.replace(editor.route(Some(cms.network), cms.env));
                        } else {
                            cms.go(editor);
                        }
                    }
                    Err(e) => {
                        error.set(Some(e.message));
                        pending.set(false);
                    }
                }
            });
        }
    };
    let action = rsx! {
        Button { label:"Create {label}", variant:ButtonVariant::Game,
            id:"kr-start", pending:pending().then(|| "Opening editor".to_owned()), on_press: submit }
    };
    rsx! {
        Modal { id:"kr-create",title:"New {label}",kind:ModalKind::Form,on_dismiss:on_close,pending:pending(),actions:action,
            div { class:"k-stack",
                TextField { id:"kr-new-name",label:"Name",value:name(),required:true,disabled:pending(),
                    error:tried().then(|| name_problem(&name())).flatten().map(str::to_owned),
                    on_edit:move |s| name.set(s) }
                if methods.len() > 1 {
                    Select { id:"kr-new-kind",label:"Start with",options:methods,value:chosen.clone(),disabled:pending(),
                        on_select:move |v| { method.set(v); error.set(None); } }
                }
                if chosen == "copy" {
                    Select { id:"kr-new-copy",label:"Copy of",options:sources,value:source,disabled:pending(),
                        on_select:move |v| copy.set(v) }
                }
                if chosen == "asset" && let Some(field) = field {
                    crate::library::AssetField { id:"kr-new-asset",label:"File",field,value:asset(),choose_only:true,
                        error:(tried() && missing_file).then(|| "Choose a file.".to_owned()),
                        on_select: move |v| asset.set(v) }
                }
                if let Some(message) = error() {
                    p { class:"ui-field-error",role:"alert","{message}" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_items_have_a_valid_name_and_copies_keep_their_behavior() {
        let empty = prepare("atoll.item", Value::Null, "Key", None, false);
        let item: atoll_content::Item = serde_json::from_value(empty.clone()).unwrap();
        assert_eq!(item.material.to_string(), "minecraft:paper");
        assert!(crate::content::errors("atoll.item", &empty).is_empty());
        let mut source = empty;
        source["components"] = json!({"max_stack_size":1});
        let next = prepare("atoll.item", source.clone(), "Another key", None, true);
        assert_eq!(title("x:y", &next), "Another key");
        assert_eq!(next["components"], source["components"]);
        assert_eq!(title("x:y", &source), "Key");
    }

    #[test]
    fn names_become_safe_keys_and_do_not_need_latin_letters() {
        assert_eq!(
            new_key("Moon / Sword", &Catalog::default()),
            "studio:moon_sword"
        );
        assert_ne!(
            new_key("空", &Catalog::default()),
            new_key("星", &Catalog::default())
        );
        assert!(name_problem("   ").is_some());
        assert!(name_problem("Blue key").is_none());
    }

    #[test]
    fn library_seeds_bind_the_actual_selected_file() {
        let asset = json!({"path":"port:textures/coin.png","hash":"a".repeat(64)});
        for schema in [
            "atoll.item",
            "atoll.furniture",
            "atoll.sound",
            "atoll.font",
            "atoll.rig",
            "atoll.block",
        ] {
            let value = prepare(schema, json!({}), "Coin", Some(&asset), false);
            assert_eq!(value.pointer(asset_field(schema).unwrap()), Some(&asset));
        }
    }
}
