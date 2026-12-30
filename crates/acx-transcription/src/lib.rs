//! The plugin `transcription`: speech to text.

use std::sync::Arc;

use acx_surface::plugins::parse_input;
use acx_surface::{
    Error, ExecContext, ModelStatus, Plugin, PluginAction, PluginConfig, Result, Transcript,
    TranscriptionManager,
};
use async_trait::async_trait;
use base64::prelude::{Engine as _, BASE64_STANDARD};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

/// When these actions were created: 2026-12-25 UTC, in Unix milliseconds.
const CREATED_AT: i64 = 1_798_156_800_000;

/// Surfaces [`TranscriptionManager`].
pub struct TranscriptionPlugin {
    transcription: Arc<dyn TranscriptionManager>,
}

impl TranscriptionPlugin {
    pub const NAME: &'static str = "transcription";

    pub fn new(transcription: Arc<dyn TranscriptionManager>) -> Self {
        Self { transcription }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TranscribeWav {
    /// The bytes of a WAV file, as standard Base64.
    wav: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Status {}

#[async_trait]
impl Plugin for TranscriptionPlugin {
    fn get_config(&self) -> PluginConfig {
        PluginConfig {
            name: Self::NAME.into(),
            actions: vec![
                PluginAction::taking::<TranscribeWav>(
                    "transcribe_wav",
                    "Write down the speech in a WAV file, waiting for the model to load if needed",
                )
                .read_only()
                .returning::<Transcript>()
                .phrases(&["transcribe a recording"])
                .created_at(CREATED_AT),
                PluginAction::taking::<Status>(
                    "status",
                    "Tell whether the transcription model is ready",
                )
                .read_only()
                .returning::<ModelStatus>()
                .created_at(CREATED_AT),
            ],
        }
    }

    async fn exec(&self, _: &ExecContext, action: &str, input: Value) -> Result<Value> {
        let output = match action {
            "transcribe_wav" => {
                let TranscribeWav { wav } = parse_input(input)?;
                let wav = BASE64_STANDARD
                    .decode(wav)
                    .map_err(|e| Error::InvalidArgument(format!("bad Base64 audio: {e}")))?;
                serde_json::to_value(self.transcription.transcribe_wav(wav).await?)
            }
            "status" => {
                let Status {} = parse_input(input)?;
                serde_json::to_value(self.transcription.status().await)
            }
            _ => return Err(Error::NotFound(format!("action `{}/{action}`", Self::NAME))),
        };
        Ok(output?)
    }
}
