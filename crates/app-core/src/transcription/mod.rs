//! Speech to text: the [`TranscriptionManager`] surface (from `app-surface`)
//! and its local sherpa-onnx implementation.

#[cfg(feature = "transcription")]
mod local;

pub use app_surface::transcription::*;
#[cfg(feature = "transcription")]
pub use local::{LocalTranscriptionManager, TranscriberConfig};
