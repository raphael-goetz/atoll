//! An operation's schema and authority are the same in a page as in the CLI.
use serde_json::Value;

use super::{Files, Scope, issue};
use crate::{
    Definition, HostKind, Problems, Risk,
    page::{Call, Field, Widget},
};

struct Request<'a> {
    right: &'a str,
    risk: Risk,
    input: &'a Value,
}

impl Scope<'_> {
    fn request(&self, id: &str) -> Option<Request<'_>> {
        if let Some(op) = self.owners().find_map(|(_, docs)| docs.operations.get(id)) {
            return Some(Request {
                right: &op.right,
                risk: op.risk,
                input: &op.input,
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
        })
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
                "Match the picker to the field's reference type",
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
                        fields(&definition(schema), controls, &mut report);
                    }
                }
                Widget::Section { children } | Widget::Details { children } => {
                    todo.extend(children)
                }
                Widget::Action { call, .. } => ctx.call(call, false, &mut report),
                _ => {}
            }
        }
    }
}
