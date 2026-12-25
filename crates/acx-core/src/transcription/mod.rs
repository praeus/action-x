//! Speech to text: the [`TranscriptionManager`] surface (from `acx-surface`)
//! and its local sherpa-onnx implementation.

#[cfg(feature = "transcription")]
mod local;

pub use acx_surface::transcription::*;
#[cfg(feature = "transcription")]
pub use local::{LocalTranscriptionManager, TranscriberConfig};
