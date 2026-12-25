use std::sync::Arc;

use acx_env::EnvPlugin;
use acx_testing::Harness;
use app_core::{
    plugins::DocPlugin, DocManager, LocalDocManager, PluginManager, PluginSettings, Scope,
};
use serde_json::{json, Value};

async fn start() -> (Arc<dyn DocManager>, Harness) {
    let docs: Arc<dyn DocManager> = Arc::new(LocalDocManager::open_in_memory().await.unwrap());
    let env = Harness::new(EnvPlugin::new(docs.clone())).await;
    (docs, env)
}

#[tokio::test]
async fn sets_lists_and_deletes_variables() {
    let (_, env) = start().await;
    let run = |action, input| env.run("gmail", action, input);
    assert_eq!(
        run("get", json!({"name": "HOST"})).await.unwrap(),
        Value::Null
    );
    assert_eq!(run("list", json!({})).await.unwrap(), json!({}));
    assert_eq!(run("delete", json!({"name": "HOST"})).await.unwrap(), false);

    run("set", json!({"name": "HOST", "value": "a"}))
        .await
        .unwrap();
    run("set", json!({"name": "HOST", "value": "b"}))
        .await
        .unwrap();
    run("set", json!({"name": "-", "value": ""})).await.unwrap();
    assert_eq!(run("get", json!({"name": "HOST"})).await.unwrap(), "b");
    assert_eq!(
        run("list", json!({})).await.unwrap(),
        json!({"HOST": "b", "-": ""})
    );

    assert_eq!(run("delete", json!({"name": "HOST"})).await.unwrap(), true);
    assert_eq!(run("list", json!({})).await.unwrap(), json!({"-": ""}));
    let error = run("set", json!({"name": "a/b", "value": ""}))
        .await
        .unwrap_err();
    assert_eq!(error.kind(), "invalid_name");
}

#[tokio::test]
async fn plugins_do_not_see_each_others_variables() {
    let (docs, env) = start().await;
    env.plugins
        .load(Arc::new(DocPlugin::new(docs)), PluginSettings::default())
        .await
        .unwrap();
    env.run("gmail", "set", json!({"name": "HOST", "value": "a"}))
        .await
        .unwrap();
    assert_eq!(
        env.run("calendar", "list", json!({})).await.unwrap(),
        json!({})
    );
    assert_eq!(env.ui("list", json!({})).await.unwrap(), json!({}));
    // Nor through the documents that hold them.
    let found = env
        .run_other("calendar", "docs", "list", json!({}))
        .await
        .unwrap();
    assert_eq!(found["total"], 0, "{found}");
}

#[tokio::test]
async fn the_ui_can_edit_them_as_documents() {
    let (docs, env) = start().await;
    let set = |value: Value| docs.merge_upsert("env", Scope::Namespace, "gmail", None, value);
    set(json!({"HOST": "a"})).await.unwrap();
    assert_eq!(
        env.run("gmail", "get", json!({"name": "HOST"}))
            .await
            .unwrap(),
        "a"
    );

    set(json!({"PORT": 1})).await.unwrap();
    let error = env.run("gmail", "list", json!({})).await.unwrap_err();
    assert_eq!(error.kind(), "invalid_argument", "{error}");
}
