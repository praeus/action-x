//! Text generation with a local language model.

use std::pin::Pin;

use async_trait::async_trait;
use futures::{Stream, StreamExt};
use serde::{Deserialize, Serialize};

use crate::{Error, ModelStatus, Result};

/// Pieces of generated text, in order. Dropping the stream cancels generation.
pub type TokenStream = Pin<Box<dyn Stream<Item = Result<String>> + Send>>;

/// Options for one generation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(default)]
pub struct GenerateOptions {
    /// System message placed before the prompt in the chat template.
    pub system: Option<String>,
    /// Upper bound on generated tokens.
    pub max_tokens: u32,
    /// 0 means greedy (deterministic) decoding.
    pub temperature: f32,
    pub top_k: i32,
    pub top_p: f32,
    /// Fixed sampling seed, for reproducible output.
    pub seed: Option<u32>,
    /// Send the prompt to the model as is, without the chat template.
    pub raw: bool,
}

impl Default for GenerateOptions {
    fn default() -> Self {
        Self {
            system: None,
            max_tokens: 512,
            temperature: 0.7,
            top_k: 40,
            top_p: 0.95,
            seed: None,
            raw: false,
        }
    }
}

impl GenerateOptions {
    /// Greedy decoding: the same prompt always gives the same answer.
    pub fn deterministic() -> Self {
        Self {
            temperature: 0.0,
            ..Self::default()
        }
    }

    pub fn max_tokens(mut self, max_tokens: u32) -> Self {
        self.max_tokens = max_tokens;
        self
    }

    pub fn system(mut self, system: impl Into<String>) -> Self {
        self.system = Some(system.into());
        self
    }
}

#[async_trait]
pub trait LLMManager: Send + Sync {
    /// Where the model is in downloading and loading.
    async fn status(&self) -> ModelStatus;

    /// Resolve once the model is ready; fail if it could not be loaded.
    async fn wait_ready(&self) -> Result<()>;

    /// Generate a response as a stream of text pieces. Requests made before the
    /// model is ready wait for it. Requests run one at a time, in order.
    async fn prompt_stream(&self, prompt: &str, options: GenerateOptions) -> Result<TokenStream>;

    /// Generate a whole response.
    async fn prompt(&self, prompt: &str, options: GenerateOptions) -> Result<String> {
        let mut stream = self.prompt_stream(prompt, options).await?;
        let mut out = String::new();
        while let Some(piece) = stream.next().await {
            out.push_str(&piece?);
        }
        Ok(out)
    }
}

/// Stand-in used when the LLM is disabled (by config or cargo feature).
pub struct UnavailableLLM(pub String);

#[async_trait]
impl LLMManager for UnavailableLLM {
    async fn status(&self) -> ModelStatus {
        ModelStatus::Failed {
            error: self.0.clone(),
        }
    }

    async fn wait_ready(&self) -> Result<()> {
        Err(Error::ModelUnavailable(self.0.clone()))
    }

    async fn prompt_stream(&self, _: &str, _: GenerateOptions) -> Result<TokenStream> {
        Err(Error::ModelUnavailable(self.0.clone()))
    }
}
