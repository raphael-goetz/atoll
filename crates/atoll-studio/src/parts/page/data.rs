//! No expression evaluation. A binding is a sequence of object fields in a
//! permitted result, the current selection, the environment or an edited form.
use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

use atoll_part::page::{Call, Page};
use atoll_types::{ApiError, CallRequest, Cursor, ErrorCode, OperationDescriptor, Risk, Timestamp};
use dioxus::prelude::ReadableExt;
use serde_json::{Value, json};

use crate::{
    Route, console,
    live::{Kept, reads::patient},
    workspace::Session,
};

pub(super) type Catalog = BTreeMap<String, OperationDescriptor>;
pub(super) type Sources = BTreeMap<String, Kept<Rc<Value>>>;

pub(super) fn permitted(catalog: &[OperationDescriptor], operations: &BTreeSet<String>) -> Catalog {
    catalog
        .iter()
        .filter(|op| operations.contains(&op.name) && super::super::review::available(op))
        .map(|op| (op.name.clone(), op.clone()))
        .collect()
}

pub(super) fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::InvalidInput, message)
}

pub(super) fn missing(name: &str) -> ApiError {
    ApiError::new(
        ErrorCode::Forbidden,
        format!("You can’t use {name} on this page."),
    )
}

pub(super) fn field<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.').try_fold(value, |node, name| node.get(name))
}

pub(super) fn text(value: &Value) -> String {
    match value {
        Value::Null => "No value".to_owned(),
        Value::String(text) => text.clone(),
        Value::Bool(value) => if *value { "Yes" } else { "No" }.into(),
        _ => value.to_string(),
    }
}

#[derive(Clone, Default)]
pub(super) struct Snapshot {
    pub sources: Sources,
    pub redacted: BTreeSet<String>,
    /// The labels of an operation's inputs, by the name of the form.
    pub operation_forms: BTreeMap<String, BTreeMap<String, String>>,
    // If a dependency changed, the old reading belongs to a different
    // question. It must not survive even a temporary failure.
    inputs: BTreeMap<String, Value>,
    pub windows: BTreeMap<String, Window>,
}

/// One bounded result at a time. Never put a continuation in a route, a
/// form or another read. Some operations declare a cursor input explicitly.
#[derive(Clone, Default)]
pub(super) struct Window {
    query: Value,
    history: Vec<Cursor>,
    next: Option<Cursor>,
}

impl Window {
    pub(super) fn previous(&self) -> bool {
        !self.history.is_empty()
    }
    pub(super) fn more(&self) -> bool {
        self.next.is_some()
    }
    pub(super) fn turn(&mut self, forward: bool) {
        if forward {
            if let Some(next) = self.next.take() {
                self.history.push(next);
            }
        } else {
            self.history.pop();
        }
    }

    fn request(&mut self, input: Value, explicit: bool) -> CallRequest {
        if self.query != input {
            *self = Self {
                query: input.clone(),
                ..Self::default()
            };
        }
        let mut call = CallRequest {
            input,
            ..CallRequest::default()
        };
        if let Some(cursor) = self.history.last() {
            if explicit {
                call.input["cursor"] = json!(cursor);
            } else {
                call.cursor = Some(cursor.clone());
            }
        }
        call
    }

    fn receive(&mut self, output: &mut Value, next: Option<Cursor>, explicit: bool) {
        let next = if explicit {
            output
                .get_mut("next_cursor")
                .map(Value::take)
                .and_then(|v| v.as_str().filter(|s| !s.is_empty()).map(Cursor::new))
        } else {
            next
        };
        self.next = next.filter(|cursor| !self.history.contains(cursor));
    }
}

impl Snapshot {
    pub(super) fn from_route(route: &Route) -> Self {
        let mut snapshot = Self::default();
        if let Route::PartPage {
            environment,
            entry,
            revision,
            draft,
            expected,
            ..
        } = route
        {
            let mut selected = json!({});
            if let Some(id) = entry
                .as_deref()
                .and_then(|id| id.parse::<atoll_types::ContentId>().ok())
            {
                selected["id"] = json!(id);
                if let Some(n) = revision.as_deref().and_then(|v| v.parse::<u64>().ok()) {
                    selected["revision"] = json!(n);
                }
            }
            if let Some(id) = draft
                .as_deref()
                .and_then(|id| id.parse::<super::DraftId>().ok())
            {
                selected["draft_id"] = json!(id);
                if let Some(n) = expected.as_deref().and_then(|v| v.parse::<u64>().ok()) {
                    selected["edit_version"] = json!(n);
                }
            }
            snapshot.put(
                "context",
                json!({"environment":environment.as_deref().unwrap_or("dev")}),
            );
            snapshot.put("selection", selected);
        }
        snapshot
    }

    pub(super) fn put(&mut self, name: &str, value: Value) {
        self.sources
            .entry(name.to_owned())
            .or_default()
            .update(Ok(Rc::new(value)));
    }

    /// The player whom staff chose above the page. It stays in this page and
    /// in no link.
    pub(super) fn select_player(&mut self, player: Option<&str>) {
        let selection = self.sources.get("selection");
        let known = selection.and_then(|kept| kept.value.as_deref().cloned());
        let mut selected = known.unwrap_or_else(|| json!({}));
        if let Some(fields) = selected.as_object_mut() {
            fields.remove("player");
            fields.extend(player.map(|id| ("player".to_owned(), json!(id))));
        }
        self.put("selection", selected);
        self.windows.clear();
    }

    pub(super) fn value(&self, path: &str) -> Result<&Value, ApiError> {
        let (root, rest) = path
            .split_once('.')
            .map_or((path, None), |(root, tail)| (root, Some(tail)));
        let Some(answer) = self.sources.get(root) else {
            return Err(invalid(format!("This page has no source called {root}.")));
        };
        if let Some(error) = &answer.error {
            return Err(error.clone());
        }
        let Some(value) = answer.value.as_deref() else {
            return Err(invalid("Wait for this value to load."));
        };
        match rest {
            None => Ok(value),
            Some(name) => field(value, name).ok_or_else(|| {
                if root == "selection" {
                    invalid(match name {
                        "draft_id" | "edit_version" => "Select a draft first.",
                        "player" => "Choose a player first.",
                        _ => "Select an entry first.",
                    })
                } else if let Some(label) = self.operation_forms.get(root).and_then(|f| f.get(name))
                {
                    invalid(format!("Fill in {label} first."))
                } else {
                    invalid(format!("The field {path} is missing."))
                }
            }),
        }
    }

    pub(super) fn input(&self, call: &Call, op: &OperationDescriptor) -> Result<Value, ApiError> {
        let properties = &op.input_schema["properties"];
        let required = op.input_schema["required"].as_array();
        let needed =
            |name: &str| required.is_some_and(|fields| fields.iter().any(|field| field == name));
        let mut input = json!(call.constants);
        for name in call.arguments.keys().chain(call.constants.keys()) {
            if properties.get(name).is_none() {
                return Err(invalid(format!("{} has no input called {name}.", op.name)));
            }
        }
        for (name, path) in &call.arguments {
            match self.value(path) {
                Ok(value) => input[name] = value.clone(),
                // Omission is meaningful for the first page of a read and
                // for a latest revision. Never ignore a failed dependency.
                Err(_) if !needed(name) && path.starts_with("selection.") => {}
                Err(_)
                    if !needed(name)
                        && path.split_once('.').is_some_and(|(root, _)| {
                            self.operation_forms.contains_key(root) && self.value(root).is_ok()
                        }) => {}
                Err(error) => return Err(error),
            }
        }
        for name in required.into_iter().flatten().filter_map(Value::as_str) {
            if input.get(name).is_none() {
                return Err(invalid(format!("Supply {name} for {}.", op.name)));
            }
        }
        if console::public_copy(&input, &op.input_schema) != input {
            return Err(invalid(
                "Use the dedicated settings page for private values.",
            ));
        }
        Ok(input)
    }

    fn record(&mut self, alias: &str, input: Option<Value>, result: Result<Value, ApiError>) {
        let previous = self.inputs.remove(alias);
        let same = input.is_some() && previous == input;
        if let Some(input) = input {
            self.inputs.insert(alias.to_owned(), input);
        }
        let answer = self.sources.entry(alias.to_owned()).or_default();
        if !same
            || result.as_ref().is_err_and(|e| {
                !matches!(
                    e.code,
                    ErrorCode::RateLimited | ErrorCode::Unavailable | ErrorCode::Internal
                )
            })
        {
            *answer = Kept::default();
        }
        answer.update(result.map(Rc::new));
    }

    pub(super) fn stale(&self) -> Option<Timestamp> {
        self.sources.values().filter_map(Kept::stale_since).min()
    }

    /// The page contract bounds this graph to sixteen reads. Run each once
    /// after its dependencies. One bad call only affects its dependents.
    pub(super) async fn refresh(&mut self, page: &Page, catalog: &Catalog, session: Session) {
        let mut pending = page
            .reads
            .keys()
            .map(String::as_str)
            .collect::<BTreeSet<_>>();
        let client = session.client.peek().clone();
        while !pending.is_empty() {
            let ready = pending.iter().copied().find(|alias| {
                page.reads[*alias].arguments.values().all(|path| {
                    let root = path.split('.').next().unwrap_or_default();
                    !pending.contains(root)
                })
            });
            let Some(alias) = ready else {
                for alias in pending {
                    self.record(
                        alias,
                        None,
                        Err(invalid("The page reads depend on one another.")),
                    );
                }
                break;
            };
            pending.remove(alias);
            let call = &page.reads[alias];
            let Some(op) = catalog
                .get(&call.operation)
                .filter(|op| op.risk == Risk::Read)
            else {
                self.record(alias, None, Err(missing(&call.operation)));
                continue;
            };
            let input = match self.input(call, op) {
                Ok(input) => input,
                Err(problem) => {
                    self.record(alias, None, Err(problem));
                    continue;
                }
            };
            let explicit = call
                .arguments
                .get("cursor")
                .is_some_and(|path| path.starts_with("selection."));
            let window = self.windows.entry(alias.to_owned()).or_default();
            let request = window.request(input, explicit);
            let key = json!([request.input, request.cursor]);
            let result = patient(async || client.invoke::<Value>(&op.name, &request).await).await;
            if result
                .as_ref()
                .is_err_and(|e| e.code == ErrorCode::Unauthorized)
            {
                session.expired.call(());
                self.sources.clear();
                return;
            }
            let result = result.map(|mut response| {
                window.receive(&mut response.output, response.next_cursor, explicit);
                let value = response.output;
                let public = console::public_copy(&value, &op.output_schema);
                if public == value {
                    self.redacted.remove(alias);
                } else {
                    self.redacted.insert(alias.to_owned());
                }
                public
            });
            if result.is_err() {
                self.windows.remove(alias);
            }
            self.record(alias, Some(key), result);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursors_follow_only_the_read_and_query_that_issued_them() {
        let query = json!({"quest":"first"});
        let mut window = Window::default();
        assert_eq!(window.request(query.clone(), true).input, query);
        let mut row = json!({"active":7,"next_cursor":"more"});
        window.receive(&mut row, None, true);
        assert!(row["next_cursor"].is_null() && window.more());
        window.turn(true);
        let call = window.request(query.clone(), true);
        assert_eq!(call.input["cursor"], "more");
        assert!(call.cursor.is_none());
        window.receive(&mut json!({"next_cursor":"more"}), None, true);
        assert!(!window.more() && window.previous());
        window.turn(false);
        assert_eq!(window.request(query.clone(), true).input, query);
        window.receive(&mut Value::Null, Some(Cursor::new("other")), false);
        window.turn(true);
        let call = window.request(query.clone(), false);
        assert_eq!(call.input, query);
        assert_eq!(call.cursor, Some(Cursor::new("other")));
        assert!(
            window
                .request(json!({"quest":"second"}), false)
                .cursor
                .is_none()
        );
        assert!(!window.previous());
    }

    #[test]
    fn only_a_transient_failure_of_the_same_read_can_keep_its_rows() {
        let mut snapshot = Snapshot::default();
        let fail = |code| Err(ApiError::new(code, "Couldn’t load the list."));
        for code in [
            ErrorCode::Forbidden,
            ErrorCode::NotFound,
            ErrorCode::Unauthorized,
        ] {
            snapshot.record("list", Some(json!({"page":1})), Ok(json!({"count":2})));
            snapshot.record(
                "list",
                Some(json!({"page":1})),
                fail(ErrorCode::Unavailable),
            );
            assert!(snapshot.stale().is_some());
            assert!(snapshot.value("list.count").is_err());
            snapshot.record("list", Some(json!({"page":1})), fail(code));
            assert!(snapshot.sources["list"].value.is_none());
        }
        snapshot.record("list", Some(json!({"page":1})), Ok(json!(2)));
        snapshot.record(
            "list",
            Some(json!({"page":2})),
            fail(ErrorCode::Unavailable),
        );
        assert!(snapshot.sources["list"].value.is_none());
    }
}
