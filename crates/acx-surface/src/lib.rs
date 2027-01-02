//! The service surface of action-x.
//!
//! Everything is reached through the [`Manager`] trait, which hands out eight
//! sub-managers:
//!
//! * [`DocManager`]: JSON documents, segmented by namespace and validated against
//!   JSON Schemas, with paginated listing and full-text search.
//! * [`ActionManager`]: the registry of actions, with their parameter schemas,
//!   metadata and config, segmented by namespace.
//! * [`PluginManager`]: loads the plugins that implement actions, and runs them.
//! * [`LLMManager`]: prompt a language model, whole or streamed.
//! * [`TranscriptionManager`]: speech to text.
//! * [`CommandManager`]: finds the action for a request in natural language, and runs it.
//! * [`HistoryManager`]: the requests so far, and what came of them.
//! * [`SettingsManager`]: what the user can set.
//!
//! This crate holds only the traits and the types they use, and has no
//! native dependencies. Implementations live elsewhere: `acx-core` provides
//! local ones (libSQL, llama.cpp, sherpa-onnx), and a client for a remote
//! service can implement the same traits.

pub mod actions;
pub mod commands;
pub mod docs;
pub mod error;
pub mod history;
pub mod llm;
pub mod manager;
pub mod name;
pub mod plugins;
pub mod settings;
pub mod status;
pub mod transcription;

pub use actions::{
    Action, ActionDef, ActionHit, ActionManager, ActionQuery, ActionSort, ActionSortKey,
    ActionSpec, MatchWords,
};
pub use commands::{Answer, CommandManager, Proposal};
pub use docs::{
    DocManager, Document, FieldFilter, FilterOp, ListQuery, ListScope, Page, Scope,
    SearchHit, Sort, SortDirection, SortKey,
};
pub use error::{Error, Result};
pub use history::{HistoryEntry, HistoryManager, HistoryQuery, HistoryState, HistoryUpdate};
pub use llm::{
    FoundModel, GenerateOptions, LLMManager, LlmModels, ModelInfo, TokenStream, UnavailableLLM,
};
pub use manager::Manager;
pub use name::GLOBAL_NAMESPACE;
pub use plugins::{
    ActionRunner, AllowedAction, AllowedActions, AllowedHost, AllowedHosts,
    AssistantSettings, ExecContext, Plugin, PluginAction, PluginConfig,
    PluginInfo, PluginManager, PluginMetadata, PluginSettings, ASSISTANT,
};
pub use settings::{
    CustomModel, LlmSettings, ModelSource, Settings, SettingsManager, TranscriptionSettings,
};
pub use status::ModelStatus;
pub use transcription::{AudioClip, Transcript, TranscriptionManager, UnavailableTranscriber};
