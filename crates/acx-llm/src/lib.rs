//! The plugin `llm`: prompts for the language model.

use std::sync::Arc;

use acx_surface::plugins::parse_input;
use acx_surface::{
    Error, ExecContext, GenerateOptions, LLMManager, ModelStatus, Plugin, PluginAction,
    PluginConfig, Result,
};
use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};

/// When these actions were created: 2026-12-25 UTC, in Unix milliseconds.
const CREATED_AT: i64 = 1_798_156_800_000;

/// Surfaces [`LLMManager`]. Results are returned whole, not streamed.
pub struct LlmPlugin {
    llm: Arc<dyn LLMManager>,
}

impl LlmPlugin {
    pub const NAME: &'static str = "llm";

    pub fn new(llm: Arc<dyn LLMManager>) -> Self {
        Self { llm }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Prompt {
    prompt: String,
    #[serde(default)]
    options: GenerateOptions,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Status {}

#[async_trait]
impl Plugin for LlmPlugin {
    fn get_config(&self) -> PluginConfig {
        PluginConfig {
            name: Self::NAME.into(),
            actions: vec![
                PluginAction::taking::<Prompt>(
                    "prompt",
                    "Generate text with the language model, waiting for it to load if needed",
                )
                .read_only()
                .returning::<String>()
                .phrases(&["ask the language model"])
                .created_at(CREATED_AT),
                PluginAction::taking::<Status>(
                    "status",
                    "Tell whether the language model is ready",
                )
                .read_only()
                .returning::<ModelStatus>()
                .created_at(CREATED_AT),
            ],
        }
    }

    async fn exec(&self, _: &ExecContext, action: &str, input: Value) -> Result<Value> {
        match action {
            "prompt" => {
                let Prompt { prompt, options } = parse_input(input)?;
                Ok(json!(self.llm.prompt(&prompt, options).await?))
            }
            "status" => {
                let Status {} = parse_input(input)?;
                Ok(serde_json::to_value(self.llm.status().await)?)
            }
            _ => Err(Error::NotFound(format!("action `{}/{action}`", Self::NAME))),
        }
    }
}
