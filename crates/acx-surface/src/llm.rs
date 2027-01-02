//! Text generation with a local language model.

use std::pin::Pin;

use async_trait::async_trait;
use futures::{Stream, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::Value;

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
    /// Only generate JSON that satisfies this JSON Schema. A `$ref` can only point
    /// into the `$defs` at its root. Limits on numbers and some other keywords are
    /// not enforced, so validate the answer too. Generation fails if the JSON does
    /// not fit in `max_tokens`.
    pub json_schema: Option<Value>,
    /// Only generate one of these texts, as it is. Not together with `json_schema`.
    pub choices: Vec<String>,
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
            json_schema: None,
            choices: Vec::new(),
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

    pub fn json_schema(mut self, schema: Value) -> Self {
        self.json_schema = Some(schema);
        self
    }

    pub fn choices(mut self, choices: impl IntoIterator<Item = String>) -> Self {
        self.choices = choices.into_iter().collect();
        self
    }
}

/// A model that can be chosen in the [settings](crate::LlmSettings::model).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    /// In bytes, if known.
    pub size: Option<u64>,
    /// Its file is there.
    pub downloaded: bool,
    /// Added by the user.
    pub custom: bool,
}

/// The models to choose from, and which one is used.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LlmModels {
    pub items: Vec<ModelInfo>,
    /// The `id` of the one that is loaded, or is being downloaded or loaded.
    pub active: Option<String>,
    /// Why that is not the chosen one.
    pub problem: Option<String>,
    /// Whether models can run on a graphics card in this build of the app.
    pub graphics_card: bool,
    /// The context window of the model that is loaded, in tokens: prompt and answer together.
    pub context_size: Option<u32>,
}

/// A GGUF file that can be added to the settings as a
/// [`CustomModel`](crate::CustomModel).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FoundModel {
    pub name: String,
    pub url: String,
    /// In bytes.
    pub size: u64,
}

#[async_trait]
pub trait LLMManager: Send + Sync {
    /// Where the model is in downloading and loading.
    async fn status(&self) -> ModelStatus;

    /// Download the model, if its status is `NotDownloaded`. The user has to have agreed.
    /// Tries again if it is `Failed`, or if another model than the chosen one is used.
    async fn download(&self) -> Result<()> {
        Ok(())
    }

    /// Resolve once the model is ready; fail if it could not be loaded, or waits for the
    /// user to agree to its download.
    async fn wait_ready(&self) -> Result<()>;

    /// Generate a response as a stream of text pieces. Requests made before the
    /// model is ready wait for it. Requests run one at a time, in order.
    async fn prompt_stream(&self, prompt: &str, options: GenerateOptions) -> Result<TokenStream>;

    /// As much of the start of `text` as has so many tokens, and all of it if it has fewer.
    /// A text that is cut ends with " …". Waits for the model if it is not ready.
    async fn start_of(&self, text: &str, tokens: u32) -> Result<String> {
        // Few texts have so many tokens that this is too much.
        Ok(cut(text, tokens as usize * 2))
    }

    /// The models that can be chosen in the settings.
    async fn models(&self) -> Result<LlmModels> {
        Ok(LlmModels::default())
    }

    /// The GGUF files that a link to Hugging Face leads to: one, or those of a repository.
    /// Files that are only a part of a model are left out.
    async fn find_models(&self, _link: &str) -> Result<Vec<FoundModel>> {
        Err(Error::Unavailable("there is no local language model".into()))
    }

    /// Delete the downloaded file of a model that is neither chosen nor in use. Files
    /// outside the models folder are left alone. Returns whether there was one.
    async fn delete_model(&self, _id: &str) -> Result<bool> {
        Err(Error::Unavailable("there is no local language model".into()))
    }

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

/// The text, and if it has more bytes than this, its start and " …".
pub fn cut(text: &str, bytes: usize) -> String {
    match text.len() > bytes {
        true => format!("{} …", &text[..text.floor_char_boundary(bytes)]),
        false => text.to_owned(),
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
