//! Server-side renders of the content editors through the real API and
//! router: the item and furniture editors and the model workbench.
#![cfg(test)]

use super::*;

#[tokio::test]
async fn content_editors_and_the_model_workbench_render_for_staff() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open(temp.path()).unwrap();
    let limits = Limits {
        requests_per_minute: 2000,
        ..Limits::default()
    };
    let (base, server, _, _) = serve_raw(&store, limits).await;
    let network = change(
        &base,
        "network.create",
        json!({"name":"editor-fixture","budget":{"cpu_millis":1000,"memory_mib":1024}}),
    )
    .await;
    let n = serde_json::from_value(network["id"].clone()).unwrap();
    let staff = base.clone().with_scope(Scope::Network(n));
    change(&staff, "kraken.schema.install_packs", json!({})).await;
    // Furniture uses the standard registration with the content model's schema.
    let schema = crate::content::furniture_schema();
    change(
        &staff,
        "kraken.schema.register",
        json!({ "schema": schema }),
    )
    .await;
    let route = |view: View| view.route(Some(n), "dev").to_string();
    open(
        &base,
        &route(View::Models),
        &[
            "Model and mob editor",
            "Blockbench project",
            "Load generated sample",
            "No model loaded",
            "Preview in game",
            "Spawn actor",
            "Register furniture schema",
        ],
    )
    .await;
    let entry = |schema: &str| View::Entry {
        schema: schema.into(),
        version: 1,
        id: String::new(),
        draft: String::new(),
    };
    open(
        &base,
        &route(entry("atoll.item")),
        &["3D preview", "Preview model", "Save draft"],
    )
    .await;
    open(&base, &route(entry("atoll.block")), &["3D preview"]).await;
    open(
        &base,
        &route(entry("atoll.furniture")),
        &[
            "3D preview",
            "Placing furniture in game is not available yet",
        ],
    )
    .await;
    server.abort();
}
