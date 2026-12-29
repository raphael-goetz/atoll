use super::*;
use atoll_types::{ApiError, CallResponse, Cursor, OperationId, Plan, PlanId, Timestamp};
use run::Reply;
use schema::Form;
use serde_json::json;

fn descriptor() -> OperationDescriptor {
    OperationDescriptor {
        name: "role.create".into(),
        version: 1,
        risk: Risk::Write,
        summary: "Create a role".into(),
        description: "Define exact grants.".into(),
        capability: "auth.admin".into(),
        idempotent: false,
        supports_plan: true,
        input_schema: json!({"type":"object", "properties":{
            "name":{"type":"string"}, "capabilities":{"type":"array","items":{"type":"string"}}
        },"required":["name","capabilities"]}),
        output_schema: json!({"type":"string"}),
    }
}

fn scope() -> Scope {
    Scope {
        network: "This installation".into(),
        environment: "Installation-wide".into(),
        target: descriptor().name,
    }
}

fn planned() -> Run {
    let op = descriptor();
    let mut run = Run::new(&op.input_schema);
    for field in &mut run.form.fields {
        field.raw = if field.name == "name" {
            "observer"
        } else {
            r#"["system.read"]"#
        }
        .into();
    }
    let Some(request) = run.begin(Action::Plan, &op, &scope(), true) else {
        panic!("valid input must produce a plan request");
    };
    assert!(run.begin(Action::Plan, &op, &scope(), true).is_none());
    let plan = Plan {
        plan_id: PlanId::generate(),
        digest: "reviewed-digest".into(),
        expires_at: Timestamp::now(),
        impact: Impact {
            resources: vec!["observer".into()],
            changes: json!({"grants":["system.read"]}),
            approvals: vec!["Human confirmation".into()],
            ..Impact::default()
        },
    };
    assert!(run.finish(request, Ok(Reply::Planned(plan))));
    run
}

fn render(root: fn() -> Element) -> String {
    let mut dom = VirtualDom::new(root);
    dom.rebuild_in_place();
    dioxus::ssr::render(&dom)
}

#[test]
fn switching_named_routes_remounts_the_editor_with_only_the_authorized_schema() {
    let mut dom = VirtualDom::new(|| {
        let client = use_signal(|| Client::new("http://localhost").unwrap());
        let catalog = use_signal(|| {
            vec![
                OperationDescriptor {
                    name: "account.create".into(),
                    ..descriptor()
                },
                descriptor(),
                OperationDescriptor {
                    name: "system.info".into(),
                    risk: Risk::Read,
                    supports_plan: false,
                    input_schema: json!({"type":"object","additionalProperties":false}),
                    ..descriptor()
                },
            ]
        });
        let selected = if dioxus::dioxus_core::generation() == 0 {
            "role.create"
        } else {
            "system.info"
        };
        rsx! {
            Console { client, catalog, network: "This installation", environment: "Current host",
                scoped: false, connected: true, selected,
                on_select: |_| {}, on_expired: |_| {}, on_applied: |_| {} }
        }
    });
    dom.rebuild_in_place();
    let html = dioxus::ssr::render(&dom);
    for fragment in [
        "role.create",
        "op-capabilities",
        "op-name",
        "Dry run",
        "Review change",
        "Command line and MCP",
        "atoll ops call role.create --plan",
        "role_create",
        "Input schema",
    ] {
        assert!(html.contains(fragment), "missing {fragment}");
    }
    for hidden in [
        "account.create",
        "Apply role.create",
        "Run query",
        "system.info",
    ] {
        assert!(!html.contains(hidden));
    }
    dom.mark_dirty(ScopeId::APP);
    dom.render_immediate(&mut dioxus::dioxus_core::NoOpMutations);
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("Run query") && html.contains("No input required."));
    assert!(html.contains("atoll ops call system.info"));
    assert!(!html.contains("op-name") && !html.contains("Review change"));
}

#[test]
fn catalog_groups_only_authorized_matches_and_opens_without_a_form() {
    let ops = || {
        vec![
            descriptor(),
            OperationDescriptor {
                name: "account.create".into(),
                ..descriptor()
            },
            OperationDescriptor {
                name: "system.info".into(),
                summary: "Show the version".into(),
                ..descriptor()
            },
        ]
    };
    let catalog = ops();
    assert_eq!(groups(&catalog, "").len(), 2);
    assert_eq!(
        groups(&catalog, "  VERSION  system ")["system"][0].name,
        "system.info"
    );
    assert!(groups(&catalog, "account").is_empty());
    assert_eq!(
        groups(&catalog, "rights exact grants")["role"][0].name,
        "role.create"
    );
    let content = [OperationDescriptor {
        name: "kraken.publish".into(),
        ..descriptor()
    }];
    assert_eq!(
        groups(&content, "content grants")["kraken"][0].name,
        "kraken.publish"
    );
    let html = render(|| {
        let client = use_signal(|| Client::new("http://localhost").unwrap());
        let catalog = use_signal(|| vec![descriptor()]);
        rsx! { Console { client, catalog, network: "This installation", environment: "Current host",
        scoped: false, connected: true, selected: "", on_select: |_| {}, on_expired: |_| {}, on_applied: |_| {} } }
    });
    assert!(html.contains("Find an operation") && html.contains("role.create"));
    assert!(html.contains("Roles and rights"));
    assert!(!html.contains("radiogroup") && !html.contains("operation-inputs"));
}

#[test]
fn examples_quote_the_cli_and_wrap_reserved_mcp_fields_without_copying_secrets() {
    let mut op = descriptor();
    op.input_schema = json!({"type":"object","properties":{"mode":{"type":"string"}}});
    let mut form = Form::new(&op.input_schema);
    form.fields[0].raw = "it's a test".into();
    let id = atoll_types::NetworkId::generate();
    let lines = examples::lines(&op, Some(id), &form);
    assert!(lines.cli.contains(r"it'\''s") && lines.cli.contains(&id.to_string()));
    assert_eq!(
        serde_json::from_str::<Value>(&lines.mcp).unwrap(),
        json!({"name":"role_create","arguments":{"input":{"mode":"it's a test"},"mode":"plan"}})
    );
    for (field, schema) in [
        ("url", json!({"type":"string"})),
        ("api_key", json!({"type":"string"})),
        ("value", json!({"type":"string","writeOnly":true})),
        ("config", json!({"type":"object"})),
    ] {
        op.input_schema = json!({"type":"object","properties":{(field):schema}});
        let mut form = Form::new(&op.input_schema);
        form.fields[0].raw = json!({"secret":"test-marker"}).to_string();
        let lines = examples::lines(&op, None, &form);
        assert!(lines.template && lines.cli.ends_with("--input -"));
        assert!(!lines.mcp.contains("test-marker") && !lines.cli.contains("test-marker"));
    }
}

#[test]
fn schema_fields_keep_json_types_and_omit_empty_options() {
    let mut form = Form::new(&json!({"type":"object", "properties":{
        "limit":{"type":["integer","null"]},"remove":{"type":"boolean","default":false},
        "tags":{"type":"array"}, "optional":{"type":"string"}, "cursor":{"type":"null"}
    },"required":["tags"]}));
    assert!(form.input().is_none());
    for field in &mut form.fields {
        match field.name.as_str() {
            "limit" => field.raw = "42".into(),
            "tags" => field.raw = r#"["network.read"]"#.into(),
            _ => (),
        }
    }
    assert_eq!(
        form.input(),
        Some(json!({"limit":42, "remove":false, "tags":["network.read"]}))
    );
    assert_eq!(form.fields.len(), 4);
    let mut selector = Form::new(&json!({"oneOf":[
        {"properties":{"name":{"type":"string"}}, "required":["name"]},
        {"properties":{"reference":{"type":"string"}}, "required":["reference"]}
    ]}));
    selector.fields[0].raw = "ignored".into();
    selector.fields[1].raw = "chosen".into();
    selector.variant = Some(1);
    assert_eq!(selector.input(), Some(json!({"reference":"chosen"})));
}

#[test]
fn multiline_secret_pastes_are_refused_before_password_input_normalization() {
    for text in [
        Some("line one\nline two"),
        Some("multiple\rlines"),
        Some("trailing\r\n"),
        None,
    ] {
        let issue = schema::check_secret_paste(text).unwrap_err();
        assert!(
            issue.contains("secret.set") && issue.contains("stdin") && issue.contains("--input -")
        );
    }
    assert!(schema::check_secret_paste(Some("one line")).is_ok());
    let html = render(|| {
        let form = Form::new(
            &json!({"properties":{"value":{"type":"string","format":"password","writeOnly":true}}, "required":["value"]}),
        );
        rsx! { Control { field: form.fields[0].clone(), service_secret: true, disabled: false, on_edit: |_| {}, on_validate: |_| {} } }
    });
    assert!(html.contains("type=\"password\"") && html.contains("op-value"));
}

#[test]
fn nested_credentials_are_omitted_from_examples_and_cleared_after_use() {
    let mut form = Form::new(&json!({"properties":{
        "entries":{"type":"array"}, "limits":{"type":"object"},
        "credentials":{"type":"object","properties":{"value":{"type":"string","writeOnly":true}}}
    }}));
    let private = atoll_types::OperationId::generate().to_string();
    for field in &mut form.fields {
        field.raw = if field.name == "entries" {
            json!([{"provider":{"api_key":private}}]).to_string()
        } else if field.name == "credentials" {
            json!({"value":private}).to_string()
        } else {
            json!({"limit":3}).to_string()
        };
    }
    let (example, template, sensitive) = form.example();
    assert!(sensitive && template);
    assert!(!example.to_string().contains(&private));
    form.clear_secrets();
    assert_eq!(form.input(), Some(json!({"limits":{"limit":3}})));
}

#[test]
fn schema_drives_controls_and_validation_feedback() {
    let html = render(|| {
        let mut form = Form::new(
            &json!({"$defs":{"Kind":{"oneOf":[{"const":"success"},{"const":"failed"}]}},
            "properties":{"outcome":{"anyOf":[{"$ref":"#/$defs/Kind"},{"type":"null"}]},
            "count":{"type":"integer"}, "confirmation":{"type":"string"}}, "required":["count"]}),
        );
        assert!(form.input().is_none());
        rsx! { for field in form.fields {
            Control { field: field.clone(), disabled: false, on_edit: |_| {}, on_validate: |_| {} }
        } }
    });
    for fragment in [
        "<select",
        "success",
        "failed",
        "type=\"password\"",
        "type=\"number\"",
        "aria-invalid=\"true\"",
        "op-count-error",
    ] {
        assert!(html.contains(fragment), "missing {fragment}");
    }
}

#[test]
fn review_rejects_retargeting_disconnection_changed_input_and_conflicts() {
    let mut run = planned();
    let op = descriptor();
    let changed = Scope {
        environment: "Different".into(),
        ..scope()
    };
    assert!(run.begin(Action::Apply, &op, &changed, true).is_none());
    assert!(run.begin(Action::Apply, &op, &scope(), false).is_none());
    let original = std::mem::replace(&mut run.form.fields[0].raw, "[]".into());
    assert!(run.begin(Action::Apply, &op, &scope(), true).is_none());
    run.form.fields[0].raw = original;
    let request = run.begin(Action::Apply, &op, &scope(), true).unwrap();
    assert!(run.begin(Action::Apply, &op, &scope(), true).is_none());
    run.finish(
        request,
        Err(ApiError::new(ErrorCode::Conflict, "Plan expired")),
    );
    assert!(run.begin(Action::Apply, &op, &scope(), true).is_none());
    let request = run.begin(Action::Plan, &op, &scope(), true).unwrap();
    run.finish(
        request,
        Err(ApiError::new(ErrorCode::Unavailable, "Try later")),
    );
    assert!(run.begin(Action::Apply, &op, &scope(), true).is_none());
}

#[test]
fn a_receipt_keeps_only_the_confirmed_reference_until_the_next_edit() {
    let mut run = planned();
    let id = run.review.as_ref().unwrap().plan.plan_id;
    let request = run
        .begin(Action::Apply, &descriptor(), &scope(), true)
        .unwrap();
    assert!(run.confirmed.is_none());
    run.finish(request, Ok(Reply::Output(response(json!({"ok":true})))));
    assert_eq!(run.confirmed, Some((id, "reviewed-digest".into())));
    assert!(run.review.is_none());
    run.edit(0, String::new());
    assert!(run.confirmed.is_none() && run.response().is_none());
}

#[test]
fn only_a_failed_answer_leaves_the_outcome_of_an_apply_open() {
    for (code, uncertain) in [(ErrorCode::Conflict, false), (ErrorCode::Unavailable, true)] {
        let mut run = planned();
        let request = run
            .begin(Action::Apply, &descriptor(), &scope(), true)
            .unwrap();
        let mut error = ApiError::new(code, "Not now");
        error.retryable = true;
        run.finish(request, Err(error));
        let message = run.error.unwrap();
        assert_eq!(message.contains("uncertain"), uncertain, "{message}");
    }
}

#[test]
fn review_names_the_server_effect_and_keeps_confirmation_separate() {
    let html = render(|| {
        let run = use_signal(planned);
        rsx! { Confirmation { run, submit: |_| {}, connected: true, risk: Risk::Write, summary: "Create a role" } }
    });
    for fragment in [
        "This installation",
        "What will happen",
        "Installation-wide",
        "Affected scope",
        "observer",
        "system.read",
        "Human confirmation",
        "Technical details",
        "Apply role.create",
        "Cancel",
    ] {
        assert!(html.contains(fragment), "missing {fragment}");
    }
}

#[test]
fn nested_approval_fields_never_reach_the_copyable_result() {
    let mut value = json!({"plans":[{"approval_token":42,"description":"review"}],"api_key":23});
    redact(&mut value);
    assert_eq!(value, json!({"plans":[{"description":"review"}]}));
}

fn response(output: Value) -> CallResponse {
    CallResponse {
        output,
        trace_id: OperationId::generate(),
        summary: String::new(),
        next_cursor: None,
        result_ref: None,
    }
}

#[test]
fn read_keeps_empty_pages_with_continuations_and_preserves_last_good_on_failure() {
    let op = OperationDescriptor {
        risk: Risk::Read,
        supports_plan: false,
        input_schema: json!({"properties":{}}),
        ..descriptor()
    };
    let mut run = Run::new(&op.input_schema);
    let request = run.begin(Action::Read, &op, &scope(), true).unwrap();
    let mut page = response(json!([]));
    page.next_cursor = Some(Cursor::new("more"));
    run.finish(request, Ok(Reply::Output(page)));
    let next = run.begin(Action::Next, &op, &scope(), true).unwrap();
    run.finish(next, Err(ApiError::new(ErrorCode::Unavailable, "Offline")));
    assert!(matches!(run.result, Some(ReadState::Stale { .. })));
    let retry = run.begin(Action::Next, &op, &scope(), true).unwrap();
    run.finish(
        retry,
        Err(ApiError::new(ErrorCode::Forbidden, "Access revoked")),
    );
    assert!(run.response().is_none());
}

#[test]
fn no_account_creation_or_session_exchange_and_no_automatic_secret_disclosure() {
    for name in [
        "account.create",
        "account.enable",
        "account.password.change",
        "account.password.reset",
        "auth.login",
        "auth.logout",
    ] {
        assert!(!available(&OperationDescriptor {
            name: name.into(),
            ..descriptor()
        }));
    }
    let html = render(|| {
        let run = use_signal(|| {
            let mut run = Run::new(&json!({}));
            run.result = Some(ReadState::Ready(response(
                json!({"token":"private-marker", "label":"visible"}),
            )));
            run
        });
        rsx! { Output { run } }
    });
    assert!(html.contains("visible") && html.contains("Reveal credential"));
    assert!(html.contains("aria-label=\"Operation result\"") && html.contains("Read only"));
    assert!(html.contains("aria-controls=\"operation-credential\""));
    assert!(!html.contains("private-marker"));
}

#[test]
fn offline_results_keep_the_last_sample_and_disable_the_page_command() {
    let html = render(|| {
        let run = use_signal(|| {
            let mut run = Run::new(&json!({}));
            let mut page = response(json!([{"status":"visible"}]));
            page.next_cursor = Some(Cursor::new("cursor-marker"));
            run.updated = Timestamp::now().to_string();
            run.result = Some(ReadState::Ready(page));
            run
        });
        rsx! { ResultPane { run, read: true, connected: false, submit: |_| {} } }
    });
    for fragment in [
        "Stale",
        "visible",
        "role=\"region\" aria-label=\"Operation result\"",
        "aria-label=\"Result pages\"",
        "Next page",
    ] {
        assert!(html.contains(fragment), "missing {fragment}");
    }
    let pages = html.split_once("aria-label=\"Result pages\"").unwrap().1;
    assert!(
        pages
            .split_once("</button>")
            .unwrap()
            .0
            .contains("disabled")
    );
    assert!(!html.contains("cursor-marker") && !html.contains("Query complete"));
}
