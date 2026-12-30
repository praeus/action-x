use std::sync::Arc;

use acx_core::Error;
use acx_secrets::{KeyringStore, MemoryStore, SecretStore, SecretsPlugin};
use acx_testing::Harness;
use serde_json::{json, Value};

#[tokio::test]
async fn sets_replaces_and_deletes_secrets() {
    let secrets = Harness::new(SecretsPlugin::new(Arc::<MemoryStore>::default())).await;
    let run = |action, input| secrets.run("gmail", action, input);
    let token = json!({"name": "token"});
    assert_eq!(run("get", token.clone()).await.unwrap(), Value::Null);
    assert_eq!(run("exists", token.clone()).await.unwrap(), false);
    assert_eq!(run("delete", token.clone()).await.unwrap(), false);

    for value in ["one", "two"] {
        run("set", json!({"name": "token", "value": value}))
            .await
            .unwrap();
        assert_eq!(run("get", token.clone()).await.unwrap(), value);
    }
    assert_eq!(run("exists", token.clone()).await.unwrap(), true);
    assert_eq!(run("delete", token.clone()).await.unwrap(), true);
    assert_eq!(run("get", token).await.unwrap(), Value::Null);
}

#[tokio::test]
async fn a_plugin_reaches_only_its_own_secrets() {
    let store = Arc::<MemoryStore>::default();
    let secrets = Harness::new(SecretsPlugin::new(store.clone())).await;
    store.set("gmail", "token", "gmail's").await.unwrap();
    let token = json!({"name": "token"});
    assert_eq!(
        secrets.run("gmail", "get", token.clone()).await.unwrap(),
        "gmail's"
    );

    // The same name is another secret for everyone else, the UI included.
    assert_eq!(
        secrets.run("calendar", "get", token.clone()).await.unwrap(),
        Value::Null
    );
    assert_eq!(
        secrets
            .run("calendar", "exists", token.clone())
            .await
            .unwrap(),
        false
    );
    assert_eq!(
        secrets
            .run("calendar", "delete", token.clone())
            .await
            .unwrap(),
        false
    );
    assert_eq!(secrets.ui("get", token.clone()).await.unwrap(), Value::Null);
    secrets
        .run(
            "calendar",
            "set",
            json!({"name": "token", "value": "calendar's"}),
        )
        .await
        .unwrap();
    assert_eq!(secrets.run("gmail", "get", token).await.unwrap(), "gmail's");

    // There is no way to name another plugin.
    for input in [
        json!({"name": "token", "namespace": "gmail"}),
        json!({"name": "token", "plugin": "gmail"}),
        json!({"name": "token", "scope": "global"}),
    ] {
        let error = secrets.run("calendar", "get", input).await.unwrap_err();
        assert!(matches!(error, Error::Validation(_)), "{error}");
    }
    for name in ["gmail/token", "../gmail/token", "gmail.token"] {
        let error = secrets
            .run("calendar", "get", json!({ "name": name }))
            .await
            .unwrap_err();
        assert_eq!(error.kind(), "invalid_name", "{name}");
    }
}

/// Needs a credential store that is unlocked. On Linux without a desktop:
/// `dbus-run-session -- sh -c 'echo | gnome-keyring-daemon --unlock && cargo test
/// -p acx-secrets -- --ignored'`.
#[tokio::test]
#[ignore = "writes to the credential store of the OS"]
async fn the_credential_store_keeps_plugins_apart() {
    let app = format!("action-x-test-{}", std::process::id());
    let store = KeyringStore::new(&app);
    let owners = ["gmail", "Gmail", "calendar"];
    for owner in owners {
        assert_eq!(store.get(owner, "token").await.unwrap(), None);
        assert!(!store.delete(owner, "token").await.unwrap());
    }
    for owner in owners {
        store.set(owner, "token", "old").await.unwrap();
        // Google's access tokens can be 2048 bytes.
        store
            .set(owner, "token", &format!("{owner} é {}", "x".repeat(2048)))
            .await
            .unwrap();
    }
    // Another instance, as after a restart.
    let store = KeyringStore::new(&app);
    for owner in owners {
        let value = store.get(owner, "token").await.unwrap().unwrap();
        assert!(value.starts_with(&format!("{owner} é x")), "{owner}");
    }
    assert!(store.delete("gmail", "token").await.unwrap());
    assert_eq!(store.get("gmail", "token").await.unwrap(), None);
    for owner in ["Gmail", "calendar"] {
        assert!(store.delete(owner, "token").await.unwrap(), "{owner}");
    }
}

#[tokio::test]
async fn the_assistant_has_no_secrets_even_when_allowed_the_actions() {
    let store = Arc::new(MemoryStore::default());
    for namespace in ["gmail", "secrets", "assistant"] {
        store.set(namespace, "token", "hidden").await.unwrap();
    }
    let secrets = Harness::new(SecretsPlugin::new(store)).await;
    let token = json!({"name": "token"});
    let set = json!({"name": "token", "value": "x"});
    for (action, input) in [("get", &token), ("exists", &token), ("delete", &token), ("set", &set)] {
        let error = secrets.assistant(action, input.clone()).await.unwrap_err();
        assert_eq!(error.kind(), "not_allowed", "{action}");
    }
}
