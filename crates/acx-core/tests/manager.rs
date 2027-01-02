//! The Manager wiring: sub-managers reachable through trait objects.

mod common;

use std::sync::Arc;

use acx_core::{
    actions::LocalActionManager, docs::LocalDocManager, history::LocalHistoryManager, llm::UnavailableLLM, transcription::UnavailableTranscriber, ActionSpec, AudioClip,
    Error, ExecContext, GenerateOptions, ListQuery, LocalManager, LocalPluginManager, LocalSettingsManager, Manager, ManagerConfig, ModelStatus,
    Plugin, PluginAction, PluginConfig, PluginManager, Result, Scope,
};
use async_trait::async_trait;
use serde_json::{json, Value};

#[cfg_attr(not(any(feature = "llm", feature = "transcription")), allow(unused_mut))]
fn without_models(data_dir: &std::path::Path) -> ManagerConfig {
    let mut config = ManagerConfig::new(data_dir);
    #[cfg(feature = "llm")]
    {
        config.llm = None;
    }
    #[cfg(feature = "transcription")]
    {
        config.transcription = None;
    }
    config
}

#[tokio::test]
async fn documents_work_through_the_manager() {
    let dir = tempfile::tempdir().unwrap();
    let manager: Arc<dyn Manager> =
        Arc::new(LocalManager::start(without_models(dir.path())).await.unwrap());
    assert!(dir.path().join("app.db").exists());

    let docs = manager.docs();
    docs.put_schema("todo", json!({"type": "object", "required": ["title"]}))
        .await
        .unwrap();
    let todo = docs
        .create_in("todos", Scope::Namespace, Some("todo"), json!({"title": "write tests", "done": false}))
        .await
        .unwrap();
    docs.merge_upsert("todos", Scope::Namespace, &todo.name, None, json!({"done": true})).await.unwrap();
    assert!(docs.exists("todos", Scope::Namespace, &todo.name).await.unwrap());
    let hits = docs.search("todos", "tests", &ListQuery::new()).await.unwrap();
    assert_eq!(hits.items[0].document.contents["done"], json!(true));
}

#[tokio::test]
async fn built_in_plugins_run_through_the_manager() {
    let dir = tempfile::tempdir().unwrap();
    let manager = LocalManager::start(without_models(dir.path()))
        .await
        .unwrap();
    let plugins = manager.plugins();
    assert_eq!(plugins.list().await.unwrap(), ["actions", "docs", "history"]);
    assert!(manager.actions().get("docs", "get").await.unwrap().is_some());

    let input = json!({"name": "n1", "contents": {"title": "Hi"}});
    plugins.exec("docs", "create", input).await.unwrap();
    let stored = manager.docs().get("docs", Scope::Namespace, "n1").await.unwrap();
    assert_eq!(stored.unwrap().contents["title"], "Hi");
}

/// A plugin written in Rust that returns its config.
struct Echo;

#[async_trait]
impl Plugin for Echo {
    fn get_config(&self) -> PluginConfig {
        let spec = ActionSpec::new("Show config", json!({"type": "object"})).output(json!({}));
        let action = PluginAction::new("config", spec).config(json!({"a": 1, "b": 1, "c": 1}));
        PluginConfig {
            name: "echo".into(),
            actions: vec![action],
        }
    }

    async fn exec(&self, ctx: &ExecContext, _action: &str, _input: Value) -> Result<Value> {
        if ctx.config()["sleep"] == true {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        }
        Ok(ctx.config().clone())
    }
}

/// Start with this `plugins.json`, and [`Echo`] available.
async fn start_listing(plugins: &str) -> LocalManager {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("plugins")).unwrap();
    std::fs::write(dir.path().join("plugins/plugins.json"), plugins).unwrap();
    LocalManager::start_with(without_models(dir.path()), |_| vec![Arc::new(Echo)])
        .await
        .unwrap()
}

#[tokio::test]
async fn internal_plugins_load_when_listed_and_get_their_settings() {
    let manager = start_listing(r#"{"plugins": []}"#).await;
    assert_eq!(manager.plugins().list().await.unwrap(), ["actions", "docs", "history"]);

    let listed = r#"{"plugins": [{"internal": "echo", "allowed_hosts": ["a.com"], "config": {"b": 2, "c": null, "d": 2}}]}"#;
    let manager = start_listing(listed).await;
    let config = manager.plugins().exec("echo", "config", json!({})).await;
    assert_eq!(config.unwrap(), json!({"a": 1, "b": 2, "d": 2}));
}

#[tokio::test]
async fn bad_entries_are_skipped() {
    let manager = start_listing(
        r#"{"plugins": [
            {"internal": "unknown"},
            {"path": "missing"},
            {},
            {"path": "x", "internal": "echo"},
            {"internal": "echo", "typo": 1},
            {"internal": "echo", "allowed_actions": ["nonsense"]},
            {"internal": "echo", "max_memory_mb": 64},
            {"internal": "docs", "config": {"x": 1}},
            {"internal": "echo"},
            {"internal": "echo"}
        ]}"#,
    )
    .await;
    let names = manager.plugins().list().await.unwrap();
    assert_eq!(names, ["actions", "docs", "echo", "history"]);
    let config = manager.actions().get_config("docs", "get").await.unwrap();
    assert_eq!(config, Some(json!({"x": 1})));

    let manager = start_listing("not json").await;
    assert_eq!(manager.plugins().list().await.unwrap(), ["actions", "docs", "history"]);
}

#[tokio::test(start_paused = true)]
async fn a_plugin_that_exceeds_its_time_limit_fails() {
    let plugins = LocalPluginManager::new(Arc::new(
        LocalActionManager::open(Vec::new()).await.unwrap(),
    ));
    let settings = json!({"timeout_seconds": 5, "config": {"sleep": true}});
    let settings = serde_json::from_value(settings).unwrap();
    plugins.load(Arc::new(Echo), settings).await.unwrap();
    let error = plugins.exec("echo", "config", json!({})).await.unwrap_err();
    assert!(matches!(&error, Error::Plugin(m) if m.contains("5 seconds")), "{error}");
}

#[tokio::test]
async fn config_json_moves_the_folders() {
    let dir = tempfile::tempdir().unwrap();
    let config = r#"{"data_dir": "data", "models_dir": "big", "plugins_dir": "addons"}"#;
    std::fs::write(dir.path().join("config.json"), config).unwrap();
    let config = ManagerConfig::load(dir.path()).unwrap();
    assert_eq!(config.db_path, dir.path().join("data/app.db"));
    assert_eq!(config.plugins.plugins, dir.path().join("addons"));
    assert_eq!(config.plugins.logs, dir.path().join("data/logs/plugins"));
    #[cfg(feature = "llm")]
    assert_eq!(config.llm.unwrap().model_dir, dir.path().join("big"));
    #[cfg(feature = "transcription")]
    assert_eq!(config.transcription.unwrap().model_dir, dir.path().join("big"));
}

#[tokio::test]
async fn disabled_models_fail_fast() {
    let dir = tempfile::tempdir().unwrap();
    let manager = LocalManager::start(without_models(dir.path()))
        .await
        .unwrap();
    assert!(matches!(
        manager.llm().status().await,
        ModelStatus::Failed { .. }
    ));
    assert!(matches!(
        manager.llm().prompt("hi", GenerateOptions::default()).await,
        Err(Error::ModelUnavailable(_))
    ));
    assert!(matches!(
        manager.transcription().wait_ready().await,
        Err(Error::ModelUnavailable(_))
    ));
    assert!(matches!(
        manager
            .transcription()
            .transcribe(AudioClip::new(vec![0.0; 10], 16_000))
            .await,
        Err(Error::ModelUnavailable(_))
    ));
}

#[tokio::test]
async fn parts_can_be_swapped() {
    // Any implementation of the traits plugs in, e.g. a future remote client.
    let actions = Arc::new(LocalActionManager::open(Vec::new()).await.unwrap());
    let manager = LocalManager::from_parts(
        Arc::new(LocalDocManager::open_in_memory().await.unwrap()),
        Arc::new(LocalHistoryManager::open_in_memory().await.unwrap()),
        Arc::new(LocalSettingsManager::open_in_memory().await.unwrap()),
        actions.clone(),
        Arc::new(LocalPluginManager::new(actions)),
        Arc::new(UnavailableLLM("remote LLM offline".into())),
        Arc::new(UnavailableTranscriber("remote ASR offline".into())),
    );
    assert!(!manager.docs().exists("ns", Scope::Namespace, "x").await.unwrap());
    match manager.llm().wait_ready().await {
        Err(Error::ModelUnavailable(msg)) => assert_eq!(msg, "remote LLM offline"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn errors_serialize_for_the_frontend() {
    let err = Error::Validation(vec!["/age: -1 is less than the minimum of 0".into()]);
    let value = serde_json::to_value(&err).unwrap();
    assert_eq!(value["kind"], "validation");
    assert_eq!(value["details"][0], "/age: -1 is less than the minimum of 0");
    assert!(value["message"].as_str().unwrap().contains("schema validation failed"));
}

/// Everything at once, with real models: the happy path.
#[cfg(all(feature = "llm", feature = "transcription"))]
#[test]
#[ignore = "downloads ~730 MB of models"]
fn all_services_start_and_answer() {
    common::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let mut config = ManagerConfig::new(dir.path());
        // Reuse the models the other tests downloaded.
        let llm = config.llm.as_mut().unwrap();
        llm.model_dir = common::model_dir();
        llm.model = Some(acx_core::llm::LlmConfig::small_model());
        config.transcription.as_mut().unwrap().model_dir = common::model_dir();
        let manager = LocalManager::start(config).await.unwrap();

        let (llm, asr) = (manager.llm(), manager.transcription());
        let (llm_ready, asr_ready) = tokio::join!(llm.wait_ready(), asr.wait_ready());
        llm_ready.unwrap();
        asr_ready.unwrap();

        let answer = manager
            .llm()
            .prompt(
                "Reply with the word yes.",
                GenerateOptions::deterministic().max_tokens(4),
            )
            .await
            .unwrap();
        assert!(answer.to_lowercase().contains("yes"), "{answer:?}");

        let transcript = manager
            .transcription()
            .transcribe(AudioClip::new(vec![0.0; 8000], 16_000))
            .await
            .unwrap();
        assert!(transcript.text.len() < 10);

        // Store the LLM's answer and find it again.
        let docs = manager.docs();
        docs.create("notes", Scope::Namespace, "answer", None, json!({"text": answer}))
            .await
            .unwrap();
        assert_eq!(docs.search("notes", "yes", &ListQuery::new()).await.unwrap().total, 1);
    })
}
