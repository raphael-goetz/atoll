//! Staff see the furniture of a server through its node, and a person decides
//! about every removal.

use super::*;
use atoll_ops::{
    furniture_live::{FurniturePage, FurniturePiece, GRANT, PREFIX, Target, page_file},
    instances::{CONSOLE, CONSOLE_GRANT, NODE_ACCESS},
};
use atoll_types::ContentId;

const LIST: &str = "furniture.list";
const REMOVE: &str = "furniture.remove";

fn principal(kind: PrincipalKind, f: &Fixture) -> Principal {
    let mut principal = Principal::new("keeper", [GRANT, "ops.production"]).authenticated(
        kind,
        TokenId::generate(),
        TestAuthority,
    );
    principal.scope = format!("network:{}", f.network);
    principal
}

#[tokio::test]
async fn a_removal_waits_for_a_person_and_reaches_the_node() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    let replica = f.ready_replica(&host).await;
    let staff = host.client(principal(PrincipalKind::Staff, &f));
    let token = host.client(principal(PrincipalKind::Api, &f));
    let mut input = f.group.clone();
    input["instance_id"] = json!(replica.replica);
    input["generation"] = json!(replica.generation);
    host.operator().denied(LIST, input.clone()).await;
    let kind = ContentId::generate();
    input["target"] = json!({"kind": kind});
    host.operator().denied(REMOVE, input.clone()).await;

    // A token plans, and its plan names what is missing.
    let plan = token.plan(REMOVE, &input).await;
    assert_eq!(
        plan.impact.approvals,
        ["Human confirmation", "ops.production"]
    );
    assert_eq!(plan.impact.changes["remove"], input["target"]);
    // The plan cannot know how many pieces there are, so it says where to look.
    let warnings = &plan.impact.warnings;
    assert!(warnings.iter().any(|text| text.contains(LIST)));
    let refused = token.apply(REMOVE, input.clone(), &plan).await;
    assert_eq!(refused.unwrap_err().code, ErrorCode::Forbidden);
    // Nor can an agent apply the plan in the name of a member of staff.
    let plan = staff.plan(REMOVE, &input).await;
    assert_eq!(plan.impact.approvals, ["ops.production"]);
    let tern = staff
        .ctx
        .fresh()
        .with_approval(&plan, &staff.ctx.principal)
        .with_agent_surface("assistant");
    let refused = host
        .registry
        .dispatch(&tern, REMOVE, apply_call(input.clone(), &plan))
        .await;
    assert_eq!(refused.unwrap_err().code, ErrorCode::Forbidden);

    let node = f.node.client(&host);
    let mut cursor = f.node.reference();
    cursor["console"] = json!([{
        "instance_id": replica.replica, "generation": replica.generation, "after": 0
    }]);
    let queued = async || node.read(NODE_ACCESS, cursor.clone()).await["console"].clone();
    assert_eq!(queued().await, json!([]));
    staff.apply(REMOVE, input.clone(), &plan).await.unwrap();
    let lines = queued().await;
    assert_eq!(lines.as_array().unwrap().len(), 1);
    let line = lines[0]["command"].as_str().unwrap();
    let target: Target = serde_json::from_str(line.strip_prefix(PREFIX).unwrap()).unwrap();
    assert_eq!(target, Target::Kind(kind));

    // The console is no way around the confirmation.
    let console = host.client(Principal::new("console", [CONSOLE_GRANT]));
    let mut raw = f.group.clone();
    raw["instance_id"] = json!(replica.replica);
    raw["generation"] = json!(replica.generation);
    raw["command"] = json!(format!("/ {line}"));
    console.denied(CONSOLE, raw).await;
}

#[tokio::test]
async fn a_token_reads_the_list_of_the_running_process_only() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    let replica = f.ready_replica(&host).await;
    let token = host.client(principal(PrincipalKind::Api, &f));
    let node = f.node.client(&host);
    let mut input = f.group.clone();
    input["instance_id"] = json!(replica.replica);
    let files = host.client(
        Principal::new("workspace", [atoll_ops::instances::FILES_GRANT]).authenticated(
            PrincipalKind::Staff,
            TokenId::generate(),
            TestAuthority,
        ),
    );
    for path in [
        page_file(0),
        page_file(99).to_uppercase(),
        atoll_ops::item_delivery::RECEIPTS.into(),
    ] {
        let mut read = input.clone();
        read["path"] = json!(path);
        let result = host
            .registry
            .dispatch(
                &files.ctx.fresh(),
                atoll_ops::instances::FILES_READ,
                Call {
                    input: read,
                    ..Call::default()
                },
            )
            .await;
        assert_eq!(result.unwrap_err().code, ErrorCode::Forbidden);
    }
    input["generation"] = json!(replica.generation);
    let mut page = FurniturePage {
        instance_id: replica.replica.parse().unwrap(),
        generation: replica.generation,
        total: 1,
        pages: 1,
        pieces: vec![FurniturePiece {
            id: serde_json::from_value(json!("00000000-0000-4000-8000-000000000002")).unwrap(),
            kind: ContentId::generate(),
            known: false,
            cell: [4, 65, -8],
            owner: Some(
                serde_json::from_value(json!("00000000-0000-4000-8000-000000000001")).unwrap(),
            ),
            state: "ready".into(),
        }],
    };
    for current in [true, false] {
        page.generation = replica.generation - u64::from(!current);
        let ctx = token.ctx.fresh();
        let call = Call {
            input: input.clone(),
            ..Call::default()
        };
        let lookup = host.registry.dispatch(&ctx, LIST, call);
        tokio::pin!(lookup);
        let task = loop {
            tokio::select! {
                _ = &mut lookup => panic!("the list did not wait for the node"),
                work = node.read(NODE_ACCESS, f.node.reference()) => {
                    if let Some(task) = work["requests"].as_array().unwrap().first() {
                        break task.clone();
                    }
                }
            }
        };
        let path = page_file(0);
        assert_eq!(task["task"], json!({"kind": "read_file", "path": path}));
        let text = serde_json::to_string(&page).unwrap();
        let mut response = f.node.reference();
        response["responses"] = json!([{
            "id": task["id"], "outcome": {"kind": "content", "content": {
                "path": path, "size": text.len(), "text": text,
                "binary": false, "truncated": false, "redacted": false
            }}
        }]);
        node.read(NODE_ACCESS, response).await;
        let answer = lookup.await;
        if current {
            assert_eq!(answer.unwrap(), json!(page));
        } else {
            assert_eq!(answer.unwrap_err().code, ErrorCode::NotFound);
        }
    }
}
