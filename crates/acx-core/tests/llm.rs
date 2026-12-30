//! LLMManager on llama.cpp.
//!
//! Tests marked `#[ignore]` download the default model (~490 MB) into
//! `target/test-models` on first run. Run them with
//! `cargo test -p acx-core --test llm -- --include-ignored`.
#![cfg(feature = "llm")]

mod common;

use std::sync::Arc;
use std::time::Duration;

use acx_core::llm::{LlmConfig, LocalLLMManager};
use acx_core::{Error, GenerateOptions, LLMManager, ModelFile, ModelStatus};
use futures::StreamExt;
use tokio::sync::OnceCell;

/// The smaller of the default models, on every platform.
fn small_model() -> LlmConfig {
    let mut config = LlmConfig::new(common::model_dir());
    config.model = Some(LlmConfig::small_model());
    config
}

/// One model instance shared by every test in this file.
async fn llm() -> Arc<LocalLLMManager> {
    static LLM: OnceCell<Arc<LocalLLMManager>> = OnceCell::const_new();
    LLM.get_or_init(|| async {
        Arc::new(LocalLLMManager::start(small_model()))
    })
    .await
    .clone()
}

/// The model runs one request at a time, so tests that run in parallel would
/// queue behind each other and make timings meaningless; take turns instead.
async fn exclusive() -> tokio::sync::MutexGuard<'static, ()> {
    static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    TURN.lock().await
}

async fn ready_llm() -> Arc<LocalLLMManager> {
    let llm = llm().await;
    tokio::time::timeout(Duration::from_secs(1800), llm.wait_ready())
        .await
        .expect("model ready within 30 minutes")
        .expect("model loads");
    assert_eq!(llm.status().await, ModelStatus::Ready);
    llm
}

#[tokio::test]
async fn failed_download_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = LlmConfig::new(dir.path());
    config.model = Some(ModelFile::new(common::DEAD_URL, "missing.gguf"));
    let llm = LocalLLMManager::start(config);

    assert!(matches!(
        llm.wait_ready().await,
        Err(Error::ModelUnavailable(_))
    ));
    assert!(matches!(llm.status().await, ModelStatus::Failed { .. }));
    // Requests fail instead of hanging.
    assert!(matches!(
        llm.prompt("hi", GenerateOptions::default()).await,
        Err(Error::ModelUnavailable(_))
    ));
    assert!(!dir.path().join("missing.gguf").exists());
}

#[tokio::test]
async fn corrupt_model_file_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("bad.gguf"), b"definitely not gguf").unwrap();
    let mut config = LlmConfig::new(dir.path());
    config.model = Some(ModelFile::new(common::DEAD_URL, "bad.gguf"));
    let llm = LocalLLMManager::start(config);
    match llm.wait_ready().await {
        Err(Error::ModelUnavailable(msg)) => assert!(msg.contains("bad.gguf"), "{msg}"),
        other => panic!("expected a load failure, got {other:?}"),
    }
}

#[test]
#[ignore = "downloads a ~490 MB model"]
fn prompt_answers() {
    common::block_on(async {
        let _turn = exclusive().await;
        let llm = ready_llm().await;
        let answer = llm
            .prompt(
                "What is the capital of France? Answer with just the city name.",
                GenerateOptions::deterministic().max_tokens(16),
            )
            .await
            .unwrap();
        assert!(answer.contains("Paris"), "{answer:?}");
    })
}

#[test]
#[ignore = "downloads a ~490 MB model"]
fn system_prompt_is_used() {
    common::block_on(async {
        let _turn = exclusive().await;
        let llm = ready_llm().await;
        let answer = llm
            .prompt(
                "Say hello.",
                GenerateOptions::deterministic()
                    .system("You only ever reply with the single word BANANA, in capitals.")
                    .max_tokens(8),
            )
            .await
            .unwrap();
        assert!(answer.contains("BANANA"), "{answer:?}");
    })
}

#[test]
#[ignore = "downloads a ~490 MB model"]
fn stream_matches_whole_response() {
    common::block_on(async {
        let _turn = exclusive().await;
        let llm = ready_llm().await;
        let prompt = "Count from one to ten in words, separated by commas.";
        let options = GenerateOptions::deterministic().max_tokens(48);

        let mut stream = llm.prompt_stream(prompt, options.clone()).await.unwrap();
        let mut pieces = Vec::new();
        while let Some(piece) = stream.next().await {
            pieces.push(piece.unwrap());
        }
        assert!(pieces.len() > 5, "streamed in pieces: {pieces:?}");
        let streamed = pieces.concat();
        assert!(streamed.to_lowercase().contains("five"), "{streamed:?}");

        let whole = llm.prompt(prompt, options).await.unwrap();
        assert_eq!(streamed, whole);
    })
}

#[test]
#[ignore = "downloads a ~490 MB model"]
fn max_tokens_bounds_the_response() {
    common::block_on(async {
        let _turn = exclusive().await;
        let llm = ready_llm().await;
        let mut stream = llm
            .prompt_stream(
                "Write a long story about a dragon.",
                GenerateOptions::default().max_tokens(5),
            )
            .await
            .unwrap();
        let mut count = 0;
        while let Some(piece) = stream.next().await {
            piece.unwrap();
            count += 1;
        }
        assert!((1..=5).contains(&count), "{count} pieces");
    })
}

#[test]
#[ignore = "downloads a ~490 MB model"]
fn dropping_a_stream_cancels_it_and_the_queue_moves_on() {
    common::block_on(async {
        let _turn = exclusive().await;
        let llm = ready_llm().await;
        let mut stream = llm
            .prompt_stream(
                "Write a very long essay about the history of Europe.",
                GenerateOptions::default().max_tokens(2000),
            )
            .await
            .unwrap();
        stream.next().await.unwrap().unwrap();
        drop(stream);

        // If the essay were still generating this would wait for all 2000 tokens.
        let answer = tokio::time::timeout(
            Duration::from_secs(60),
            llm.prompt(
                "What is 2 + 2? Reply with just the number.",
                GenerateOptions::deterministic().max_tokens(8),
            ),
        )
        .await
        .expect("cancelled generation freed the model")
        .unwrap();
        assert!(answer.contains('4'), "{answer:?}");
    })
}

#[test]
#[ignore = "downloads a ~490 MB model"]
fn concurrent_prompts_are_serialized_and_all_answered() {
    common::block_on(async {
        let _turn = exclusive().await;
        let llm = ready_llm().await;
        let tasks: Vec<_> = (1..=4)
            .map(|n| {
                let llm = llm.clone();
                tokio::spawn(async move {
                    llm.prompt(
                        &format!("What is {n} + {n}? Reply with just the number."),
                        GenerateOptions::deterministic().max_tokens(8),
                    )
                    .await
                    .map(|a| (n, a))
                })
            })
            .collect();
        for task in tasks {
            let (n, answer) = task.await.unwrap().unwrap();
            assert!(answer.contains(&(2 * n).to_string()), "{n}: {answer:?}");
        }
    })
}

#[test]
#[ignore = "downloads a ~490 MB model"]
fn oversized_prompt_is_rejected() {
    common::block_on(async {
        let _turn = exclusive().await;
        let llm = ready_llm().await;
        let huge = "word ".repeat(10_000);
        assert!(matches!(
            llm.prompt(&huge, GenerateOptions::default()).await,
            Err(Error::InvalidArgument(_))
        ));
    })
}

#[test]
#[ignore = "downloads a ~490 MB model"]
fn answers_follow_a_json_schema() {
    common::block_on(async {
        let _turn = exclusive().await;
        let llm = ready_llm().await;
        let schema = serde_json::json!({
            "type": "object", "additionalProperties": false,
            "properties": {
                "city": { "type": "string", "maxLength": 20 },
                "continent": { "enum": ["Africa", "Europe"] },
                "anything": true
            },
            "required": ["city", "continent"]
        });
        for temperature in [0.0, 1.5] {
            let mut options = GenerateOptions::default()
                .json_schema(schema.clone())
                .max_tokens(200);
            options.temperature = temperature;
            options.seed = Some(1);
            let answer = llm.prompt("Where is Paris?", options).await.unwrap();
            let answer: serde_json::Value = serde_json::from_str(&answer).unwrap();
            assert!(answer["city"].is_string(), "{answer}");
            assert!(answer["continent"].is_string(), "{answer}");
        }

        let choices = ["Paris", "Rome", "none"].map(str::to_owned);
        let options = GenerateOptions::deterministic().choices(choices);
        let question = "Which of these is in France: Paris or Rome?";
        assert_eq!(llm.prompt(question, options).await.unwrap(), "Paris");

        let options = GenerateOptions::deterministic().json_schema(schema).max_tokens(3);
        let error = llm.prompt("Where is Paris?", options).await.unwrap_err();
        assert!(error.to_string().contains("3 tokens"), "{error}");
        let bad = GenerateOptions::deterministic().json_schema(serde_json::json!({"$ref": "#/x"}));
        let error = llm.prompt("Hi", bad).await.unwrap_err();
        assert!(matches!(error, Error::InvalidSchema(_)), "{error}");
        // This has a grammar, but llama.cpp refuses it.
        let endless = serde_json::json!({
            "$ref": "#/$defs/a", "$defs": { "a": { "$ref": "#/$defs/a" } }
        });
        let bad = GenerateOptions::deterministic().json_schema(endless);
        let error = llm.prompt("Hi", bad).await.unwrap_err();
        assert!(matches!(error, Error::InvalidSchema(_)), "{error}");
    })
}
