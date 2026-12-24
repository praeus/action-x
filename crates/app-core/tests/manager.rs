//! The Manager wiring: sub-managers reachable through trait objects.

mod common;

use std::sync::Arc;

use app_core::{
    db::LocalDBManager, llm::UnavailableLLM, transcription::UnavailableTranscriber, AudioClip,
    Error, GenerateOptions, ListQuery, LocalManager, Manager, ManagerConfig, ModelStatus,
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
async fn database_works_through_the_manager() {
    let dir = tempfile::tempdir().unwrap();
    let manager: Arc<dyn Manager> =
        Arc::new(LocalManager::start(without_models(dir.path())).await.unwrap());
    assert!(dir.path().join("app.db").exists());

    let db = manager.db();
    db.put_schema("todo", json!({"type": "object", "required": ["title"]}))
        .await
        .unwrap();
    let todo = db
        .create_in(None, Some("todo"), json!({"title": "write tests", "done": false}))
        .await
        .unwrap();
    db.set_field(todo.name.as_str(), "/done", json!(true)).await.unwrap();
    assert!(db.exists(todo.name.as_str()).await.unwrap());
    let hits = db.search("tests", &ListQuery::new()).await.unwrap();
    assert_eq!(hits.items[0].entity.contents["done"], json!(true));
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
    let manager = LocalManager::from_parts(
        Arc::new(LocalDBManager::open_in_memory().await.unwrap()),
        Arc::new(UnavailableLLM("remote LLM offline".into())),
        Arc::new(UnavailableTranscriber("remote ASR offline".into())),
    );
    assert!(!manager.db().exists("x").await.unwrap());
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

/// Everything at once, with real models: the template's happy path.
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
        let db = manager.db();
        db.create("answer", None, json!({"text": answer}))
            .await
            .unwrap();
        assert_eq!(db.search("yes", &ListQuery::new()).await.unwrap().total, 1);
    })
}
