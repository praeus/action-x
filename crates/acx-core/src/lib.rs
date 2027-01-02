//! Local implementations of the services defined in `acx-surface`.
//!
//! * [`LocalDocManager`]: libSQL/SQLite with FTS5 search.
//! * [`LocalHistoryManager`]: libSQL/SQLite with FTS5 search.
//! * [`LocalSettingsManager`]: libSQL/SQLite.
//! * [`LocalActionManager`]: in-memory libSQL with FTS5 search.
//! * [`LocalPluginManager`]: plugins in this process, with [`DocPlugin`],
//!   [`ActionPlugin`] and [`HistoryPlugin`] built in.
//! * `LocalLLMManager` (feature `llm`): llama.cpp.
//! * `LocalTranscriptionManager` (feature `transcription`): sherpa-onnx +
//!   SenseVoice.
//! * [`LocalCommandManager`]: finds actions for requests, with the LLM, and runs them.
//! * [`LocalManager`] wires them together behind the [`Manager`] trait.
//!
//! The surface (traits, types, [`Error`]) is re-exported here, so users of
//! this crate need not depend on `acx-surface` directly; code that only
//! consumes the services should depend on `acx-surface` alone.

pub mod actions;
pub mod commands;
pub mod config;
mod db;
pub mod docs;
pub mod history;
pub mod llm;
pub mod manager;
pub mod models;
pub mod plugins;
mod schema;
pub mod settings;
pub mod transcription;

pub use acx_surface::*;
pub use acx_surface::{error, status};
pub use actions::LocalActionManager;
pub use commands::LocalCommandManager;
pub use config::Folders;
pub use docs::LocalDocManager;
pub use history::LocalHistoryManager;
pub use manager::{LocalManager, ManagerConfig};
pub use models::ModelFile;
pub use settings::LocalSettingsManager;
pub use plugins::{ActionPlugin, DocPlugin, HistoryPlugin, LocalPluginManager};
