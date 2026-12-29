//! A staff member with no installation role uses the CLI against a running host.

use atoll_client::Client;
use atoll_types::{ErrorCode, NetworkId, OperationId};
use serde_json::{Value, json};

use super::{change, credentials, person, printed, refused, start_server};

#[tokio::test]
async fn an_assigned_network_works_for_reads_and_changes_unless_scope_overrides_it() {
    let data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let (_, session, _) = credentials(data.path()).await;
    let (_server, base) = start_server(data.path(), false);
    let visitor = Client::new(&base).unwrap();
    let owner = visitor.clone().cookie(session);
    let network = change(
        &owner,
        "network.create",
        json!({"name":"reef","budget":{"cpu_millis":1000,"memory_mib":1024}}),
    )
    .await;
    let id = &network["id"];
    let first = OperationId::generate().to_string();
    let account = change(
        &owner,
        "account.create",
        json!({"handle":"creator","display_name":"Creator","password":first}),
    )
    .await;
    change(
        &owner,
        "role.assign",
        json!({"account_id":account,"scope":{"network":id},"role":"developer"}),
    )
    .await;
    let login = json!({"handle":"creator","password":first});
    let plan = visitor.plan("auth.login", &login).await.unwrap();
    let issued = visitor
        .apply::<Value>("auth.login", &login, plan.plan_id, None)
        .await
        .unwrap();
    let password = OperationId::generate().to_string();
    change(
        &visitor.cookie(issued.output["token"].as_str().unwrap()),
        "account.password.change",
        json!({"current_password":first,"new_password":password}),
    )
    .await;
    printed(&person(
        home.path(),
        &format!("{password}\n"),
        &["auth", "login", "--server", &base, "--handle", "creator"],
    ));
    let run = |args: &[&str]| person(home.path(), "", args);
    let networks = printed(&run(&["ops", "call", "network.directory"]));
    assert_eq!(networks["output"], json!([{"id":id,"name":"reef"}]));

    let input = json!({"network_id":id}).to_string();
    let read = ["ops", "call", "group.list", "--input", &input];
    assert_eq!(printed(&run(&read))["output"], json!([]));
    let other = NetworkId::generate();
    let scope = json!({"network":other}).to_string();
    let explicit = ["--scope", scope.as_str()];
    for args in [
        [&explicit[..], &read[..]].concat(),
        [&read[..], &explicit[..]].concat(),
    ] {
        assert_eq!(refused(&run(&args), 3).code, ErrorCode::Forbidden);
    }
    let outside = json!({"network_id":other}).to_string();
    let denied = run(&["ops", "call", "group.list", "--input", &outside]);
    assert_eq!(refused(&denied, 3).code, ErrorCode::Forbidden);

    let input = json!({"network_id":id,"name":"workshop"}).to_string();
    let create = ["ops", "call", "template.create", "--input", &input];
    let plan = printed(&run(&[&create[..], &["--plan"]].concat()));
    let plan_id = plan["output"]["plan_id"].as_str().unwrap();
    let digest = plan["output"]["digest"].as_str().unwrap();
    let apply = [&create[..], &["--apply", plan_id, "--approve-plan", digest]].concat();
    assert_eq!(printed(&run(&apply))["output"]["name"], "workshop");
}
