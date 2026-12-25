use std::sync::Arc;

use acx_core::{GenerateOptions, LLMManager, ModelStatus, Result, TokenStream, UnavailableLLM};
use acx_llm::LlmPlugin;
use acx_testing::Harness;
use async_trait::async_trait;
use serde_json::json;

/// Repeats the prompt and an option, in pieces.
struct Echo;

#[async_trait]
impl LLMManager for Echo {
    async fn status(&self) -> ModelStatus {
        ModelStatus::Downloading {
            file: "model".into(),
            downloaded: 1,
            total: None,
        }
    }

    async fn wait_ready(&self) -> Result<()> {
        Ok(())
    }

    async fn prompt_stream(&self, prompt: &str, options: GenerateOptions) -> Result<TokenStream> {
        let pieces = [
            Ok(prompt.to_owned()),
            Ok(format!(" {}", options.max_tokens)),
        ];
        Ok(Box::pin(futures::stream::iter(pieces)))
    }
}

#[tokio::test]
async fn prompts_with_options() {
    let llm = Harness::new(LlmPlugin::new(Arc::new(Echo))).await;
    let input = json!({"prompt": "hi", "options": {"max_tokens": 5}});
    assert_eq!(llm.run("gmail", "prompt", input).await.unwrap(), "hi 5");
    let defaults = llm.ui("prompt", json!({"prompt": "hi"})).await.unwrap();
    assert_eq!(defaults, "hi 512");
    let status = llm.ui("status", json!({})).await.unwrap();
    assert_eq!(status["state"], "downloading");
}

#[tokio::test]
async fn says_when_there_is_no_model() {
    let llm = Harness::new(LlmPlugin::new(Arc::new(UnavailableLLM("off".into())))).await;
    let error = llm.ui("prompt", json!({"prompt": "hi"})).await.unwrap_err();
    assert_eq!(error.kind(), "model_unavailable");
    assert_eq!(
        llm.ui("status", json!({})).await.unwrap()["state"],
        "failed"
    );
}
