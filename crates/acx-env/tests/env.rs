use std::path::Path;
use std::sync::Arc;

use acx_env::{EnvPlugin, EnvStore, ENV_FILE};
use acx_testing::Harness;
use serde_json::{json, Value};

/// As after a start of the app with this data folder.
async fn start(dir: &Path) -> Harness {
    let store = EnvStore::new(dir.join("data").join(ENV_FILE));
    Harness::new(EnvPlugin::new(Arc::new(store))).await
}

async fn list(env: &Harness, plugin: &str) -> Value {
    env.run(plugin, "list", json!({})).await.unwrap()
}

#[tokio::test]
async fn sets_lists_and_deletes_variables() {
    let dir = tempfile::tempdir().unwrap();
    let env = start(dir.path()).await;
    let run = |action, input| env.run("gmail", action, input);
    let host = json!({"name": "HOST"});
    assert_eq!(run("get", host.clone()).await.unwrap(), Value::Null);
    assert_eq!(run("list", json!({})).await.unwrap(), json!({}));
    assert_eq!(run("delete", host.clone()).await.unwrap(), false);

    for value in ["a", "b"] {
        let input = json!({"name": "HOST", "value": value});
        run("set", input).await.unwrap();
        assert_eq!(run("get", host.clone()).await.unwrap(), value);
    }
    let input = json!({"name": "-", "value": ""});
    run("set", input).await.unwrap();
    assert_eq!(list(&env, "gmail").await, json!({"HOST": "b", "-": ""}));

    assert_eq!(run("delete", host).await.unwrap(), true);
    assert_eq!(list(&env, "gmail").await, json!({"-": ""}));
    let bad = json!({"name": "a/b", "value": ""});
    assert_eq!(run("set", bad).await.unwrap_err().kind(), "invalid_name");
}

#[tokio::test]
async fn only_persistent_variables_survive_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let env = start(dir.path()).await;
    let set = |name, value, persist| {
        let input = json!({"name": name, "value": value, "persist": persist});
        env.run("gmail", "set", input)
    };
    set("SESSION", "1", false).await.unwrap();
    assert!(!dir.path().join("data").exists());
    set("HOST", "saved", true).await.unwrap();
    set("PORT", "80", true).await.unwrap();
    // Overrides the saved value for now.
    set("HOST", "temporary", false).await.unwrap();
    let now = json!({"SESSION": "1", "HOST": "temporary", "PORT": "80"});
    assert_eq!(list(&env, "gmail").await, now);

    let env = start(dir.path()).await;
    let saved = json!({"HOST": "saved", "PORT": "80"});
    assert_eq!(list(&env, "gmail").await, saved);

    // Saving replaces an override, and deleting removes both.
    for persist in [false, true] {
        let input = json!({"name": "HOST", "value": "new", "persist": persist});
        env.run("gmail", "set", input).await.unwrap();
    }
    let env = start(dir.path()).await;
    let host = json!({"name": "HOST"});
    assert_eq!(env.run("gmail", "get", host.clone()).await.unwrap(), "new");
    let input = json!({"name": "HOST", "value": "temporary"});
    env.run("gmail", "set", input).await.unwrap();
    assert_eq!(env.run("gmail", "delete", host).await.unwrap(), true);
    assert_eq!(list(&env, "gmail").await, json!({"PORT": "80"}));
    assert_eq!(
        list(&start(dir.path()).await, "gmail").await,
        json!({"PORT": "80"})
    );
}

#[tokio::test]
async fn plugins_do_not_see_each_others_variables() {
    let dir = tempfile::tempdir().unwrap();
    let env = start(dir.path()).await;
    for (name, persist) in [("A", false), ("B", true)] {
        let input = json!({"name": name, "value": "x", "persist": persist});
        env.run("gmail", "set", input).await.unwrap();
        let target = json!({ "name": name });
        assert_eq!(
            env.run("calendar", "get", target.clone()).await.unwrap(),
            Value::Null
        );
        assert_eq!(env.run("calendar", "delete", target).await.unwrap(), false);
    }
    assert_eq!(list(&env, "calendar").await, json!({}));
    assert_eq!(env.ui("list", json!({})).await.unwrap(), json!({}));
    assert_eq!(list(&env, "gmail").await, json!({"A": "x", "B": "x"}));
}

#[tokio::test]
async fn the_file_can_be_edited_and_a_broken_one_is_not_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let env = start(dir.path()).await;
    let file = dir.path().join("data").join(ENV_FILE);
    std::fs::create_dir(dir.path().join("data")).unwrap();
    std::fs::write(&file, "\u{feff}{\"gmail\": {\"HOST\": \"edited\"}}").unwrap();
    assert_eq!(list(&env, "gmail").await, json!({"HOST": "edited"}));

    let broken = r#"{"gmail": {"PORT": 1}}"#;
    std::fs::write(&file, broken).unwrap();
    let input = json!({"name": "HOST", "value": "a", "persist": true});
    let error = env.run("gmail", "set", input).await.unwrap_err();
    assert!(error.to_string().contains(ENV_FILE), "{error}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), broken);
}

#[tokio::test]
async fn global_variables_can_be_read_by_all_and_set_only_by_the_app() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(EnvStore::new(dir.path().join(ENV_FILE)));
    let env = Harness::new(EnvPlugin::new(store.clone())).await;
    store.set("global", "CITY", "Denver", true).await.unwrap();
    store.set("gmail", "CITY", "Boston", false).await.unwrap();

    let city = json!({"name": "CITY"});
    let global_city = json!({"name": "CITY", "scope": "global"});
    let all = json!({"CITY": "Denver"});
    for caller in ["gmail", "calendar"] {
        let run = |action, input| env.run(caller, action, input);
        assert_eq!(run("get", global_city.clone()).await.unwrap(), "Denver");
        assert_eq!(run("list", json!({"scope": "global"})).await.unwrap(), all);
        let error = run("delete", global_city.clone()).await.unwrap_err();
        assert_eq!(error.kind(), "validation");
    }
    assert_eq!(env.run("gmail", "get", city.clone()).await.unwrap(), "Boston");

    // The assistant has no variables of its own.
    assert_eq!(env.assistant("get", city.clone()).await.unwrap(), "Denver");
    assert_eq!(env.assistant("list", json!({})).await.unwrap(), all);
    let set = json!({"name": "CITY", "value": "x"});
    for (action, input) in [("set", set), ("delete", city)] {
        let error = env.assistant(action, input).await.unwrap_err();
        assert_eq!(error.kind(), "not_allowed", "{action}");
    }
}
