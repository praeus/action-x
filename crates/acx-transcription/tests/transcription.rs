use std::sync::Arc;

use acx_core::{AudioClip, ModelStatus, Result, Transcript, TranscriptionManager};
use acx_testing::Harness;
use acx_transcription::TranscriptionPlugin;
use async_trait::async_trait;
use serde_json::json;

/// "Hears" how many samples there are.
struct Count;

#[async_trait]
impl TranscriptionManager for Count {
    async fn status(&self) -> ModelStatus {
        ModelStatus::Ready
    }

    async fn wait_ready(&self) -> Result<()> {
        Ok(())
    }

    async fn transcribe(&self, clip: AudioClip) -> Result<Transcript> {
        Ok(Transcript {
            text: format!("{} at {}", clip.samples.len(), clip.sample_rate),
            language: None,
            tokens: vec![],
            timestamps: Some(vec![0.5]),
        })
    }
}

#[tokio::test]
async fn transcribes_a_wav_file() {
    let plugin = Harness::new(TranscriptionPlugin::new(Arc::new(Count))).await;
    // 16-bit mono at 8000 Hz, holding two samples.
    let wav = "UklGRigAAABXQVZFZm10IBAAAAABAAEAQB8AAIA+AAACABAAZGF0YQQAAAAAAAAA";
    let transcript = plugin
        .run("gmail", "transcribe_wav", json!({ "wav": wav }))
        .await
        .unwrap();
    assert_eq!(transcript["text"], "2 at 8000");
    assert_eq!(
        plugin.ui("status", json!({})).await.unwrap(),
        json!({"state": "ready"})
    );

    let error = plugin
        .ui("transcribe_wav", json!({"wav": "%"}))
        .await
        .unwrap_err();
    assert_eq!(error.kind(), "invalid_argument");
    let error = plugin
        .ui("transcribe_wav", json!({"wav": "AAAA"}))
        .await
        .unwrap_err();
    assert_eq!(error.kind(), "audio");
}
