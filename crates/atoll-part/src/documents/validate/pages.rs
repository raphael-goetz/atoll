//! An operation's schema and authority are the same in a page as in the CLI.
use serde_json::Value;

use super::{Files, Scope, issue};
use crate::{
    Definition, HostKind, Problems, Risk,
    page::{Call, Field, Page, Widget, cell},
};

struct Request<'a> {
    right: &'a str,
    risk: Risk,
    input: &'a Value,
    output: &'a Value,
}

impl Scope<'_> {
    fn request(&self, id: &str) -> Option<Request<'_>> {
        if let Some(op) = self.owners().find_map(|(_, docs)| docs.operations.get(id)) {
            return Some(Request {
                right: &op.right,
                risk: op.risk,
                input: &op.input,
                output: &op.output,
            });
        }
        let item = self
            .host
            .get(id)
            .filter(|h| h.kind == HostKind::Operation)?;
        Some(Request {
            right: item.right.as_deref()?,
            risk: item.risk?,
            input: &item.input,
            output: &item.output,
        })
    }

    /// Studio joins the rows of the read to the entries by the first column.
    fn listed(&self, page: &Page, block: &Widget, report: &mut impl FnMut(&str, &str)) {
        let Widget::Table {
            read,
            rows,
            entries: Some(id),
            columns,
        } = block
        else {
            return;
        };
        if !self.content(id) {
            report(id, "Choose an editable content type");
            return;
        }
        let read = page.reads.get(read);
        let output = read.and_then(|call| Some(self.request(&call.operation)?.output));
        let first = columns
            .first()
            .and_then(|column| cell(output?, rows.as_deref(), &column.field));
        if first.is_none_or(|field| field["x-atoll-type"] != **id) {
            report(
                id,
                &format!("Let the first column hold the entry, a field with the x-atoll-type {id}"),
            );
        }
    }

    fn authorize(
        &self,
        id: &str,
        read: bool,
        report: &mut impl FnMut(&str, &str),
    ) -> Option<&Value> {
        let Some(op) = self.request(id) else {
            report(
                id,
                &format!("Choose a registered operation instead of {id}"),
            );
            return None;
        };
        if read && op.risk != Risk::Read {
            report(id, "Bind this read to a read operation");
        }
        if !self.part.rights.contains(op.right) {
            report(id, &format!("Request {} in part.toml", op.right));
        }
        Some(op.input)
    }

    fn call(&self, call: &Call, read: bool, report: &mut impl FnMut(&str, &str)) {
        let id = &call.operation;
        let Some(input) = self.authorize(id, read, report) else {
            return;
        };
        if let Some(required) = input["required"].as_array() {
            for arg in required.iter().filter_map(Value::as_str) {
                if !call.arguments.contains_key(arg) && !call.constants.contains_key(arg) {
                    report(id, &format!("Supply the required argument {arg} for {id}"));
                }
            }
        }
        for arg in call.arguments.keys().chain(call.constants.keys()) {
            let Some(field) = input["properties"].get(arg) else {
                report(
                    arg,
                    &format!("Choose a declared argument of {id} instead of {arg}"),
                );
                continue;
            };
            if let Some(value) = call.constants.get(arg)
                && (field.get("type").is_some_and(|ty| {
                    ty != "string"
                        && !ty
                            .as_array()
                            .is_some_and(|types| types.iter().any(|t| t == "string"))
                }) || field["enum"]
                    .as_array()
                    .is_some_and(|choices| !choices.iter().any(|t| t == value)))
            {
                report(
                    arg,
                    &format!("Use a permitted string constant for {id}.{arg}"),
                );
            }
        }
    }
}

fn fields(t: &Definition, fields: &[Field], report: &mut impl FnMut(&str, &str)) {
    for field in fields {
        let Some(value) = t.field(&field.path) else {
            report(&field.path, "Choose a field of the form's type");
            continue;
        };
        if field.picker.is_some() && field.picker.as_deref() != t.reference_target(&field.path) {
            report(
                &field.path,
                "Match the picker to the field's reference type or to the x-atoll-type of the input",
            );
        }
        if let Some(key) = &field.reorder_by
            && !t.reorder_key(value, key)
        {
            report(
                &field.path,
                "Reorder a list by a required permanent string ID",
            );
        }
    }
}

fn definition(schema: &Value) -> Definition {
    Definition {
        version: 1,
        json_schema: schema.clone(),
        references: Default::default(),
        players: vec![],
        migrations: Default::default(),
        rhythm: None,
    }
}

/// An operation names the type of an input beside its JSON type.
fn arguments(schema: &Value) -> Definition {
    let mut arguments = definition(schema);
    for (name, field) in schema["properties"].as_object().into_iter().flatten() {
        if let Some(ty) = field["x-atoll-type"].as_str() {
            arguments
                .references
                .insert(format!("/{name}"), ty.to_owned());
        }
    }
    arguments
}

/// Studio finds the choices of a picker with the part's rights.
fn pickers(ctx: &Scope<'_>, page: &Page, report: &mut impl FnMut(&str, &str)) {
    for (used, right, what) in [
        (page.picks_entries(), "content.read", "entries"),
        (page.picks_players(), "players.read", "players"),
    ] {
        if used && !ctx.part.rights.contains(right) {
            report(
                "picker",
                &format!("Request {right} in part.toml to offer {what} on a page"),
            );
        }
    }
}

pub(super) fn check(ctx: &Scope<'_>, files: &Files, errors: &mut Problems) {
    for (_, item) in &ctx.part.provide {
        let Some(page) = ctx.local.pages.get(&item.id) else {
            continue;
        };
        let Some(data) = files.get(&item.file) else {
            continue;
        };
        let mut report = issue(item, data, errors);
        for call in page.reads.values() {
            ctx.call(call, true, &mut report);
        }
        pickers(ctx, page, &mut report);
        let mut todo: Vec<_> = page.blocks.iter().collect();
        while let Some(block) = todo.pop() {
            match &block.widget {
                Widget::Form {
                    definition: id,
                    fields: controls,
                    ..
                } => {
                    if !ctx.content(id) {
                        report(id, "Choose an editable content type");
                    } else if let Some(t) =
                        ctx.owners().find_map(|(_, docs)| docs.definitions.get(id))
                    {
                        fields(t, controls, &mut report);
                    } else if let Some(t) = ctx.host_item(id) {
                        fields(&definition(&t.output), controls, &mut report);
                    }
                }
                Widget::OperationForm {
                    operation,
                    fields: controls,
                } => {
                    if let Some(schema) = ctx.authorize(operation, false, &mut report) {
                        fields(&arguments(schema), controls, &mut report);
                    }
                }
                Widget::Section { children } | Widget::Details { children } => {
                    todo.extend(children)
                }
                Widget::Action { call, .. } => ctx.call(call, false, &mut report),
                table @ Widget::Table { .. } => ctx.listed(page, table, &mut report),
                _ => {}
            }
        }
    }
}
