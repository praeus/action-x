//! Local implementations of the services defined in `app-surface`.
//!
//! * [`LocalDocManager`]: libSQL/SQLite with FTS5 search.
//! * `LocalLLMManager` (feature `llm`): llama.cpp.
//! * `LocalTranscriptionManager` (feature `transcription`): sherpa-onnx +
//!   SenseVoice.
//! * [`LocalManager`] wires them together behind the [`Manager`] trait.
//!
//! The surface (traits, types, [`Error`]) is re-exported here, so users of
//! this crate need not depend on `app-surface` directly; code that only
//! consumes the services should depend on `app-surface` alone.

pub mod docs;
pub mod llm;
pub mod manager;
pub mod models;
pub mod transcription;

pub use app_surface::*;
pub use app_surface::{error, status};
pub use docs::LocalDocManager;
pub use manager::{LocalManager, ManagerConfig};
pub use models::ModelFile;
