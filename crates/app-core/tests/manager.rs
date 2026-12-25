//! The Manager wiring: sub-managers reachable through trait objects.

mod common;

use std::sync::Arc;

use app_core::{
    actions::LocalActionManager, docs::LocalDocManager, llm::UnavailableLLM, transcription::UnavailableTranscriber, AudioClip,
    Error, GenerateOptions, ListQuery, LocalManager, LocalPluginManager, Manager, ManagerConfig, ModelStatus, Scope,
};
use serde_json::json;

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
    docs.set_field("todos", Scope::Namespace, &todo.name, "/done", json!(true)).await.unwrap();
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
    assert_eq!(plugins.list().await.unwrap(), ["actions", "docs"]);
    assert!(manager.actions().get("docs", "get").await.unwrap().is_some());

    let input = json!({"name": "n1", "contents": {"title": "Hi"}});
    plugins.exec("notes", "docs", "create", input).await.unwrap();
    let stored = manager.docs().get("notes", Scope::Namespace, "n1").await.unwrap();
    assert_eq!(stored.unwrap().contents["title"], "Hi");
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
        config.llm.as_mut().unwrap().model_dir = common::model_dir();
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
