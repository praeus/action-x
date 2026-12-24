//! The service surface of apps built from this template.
//!
//! Everything is reached through the [`Manager`] trait, which hands out three
//! sub-managers:
//!
//! * [`DBManager`]: JSON entities, keyed by namespaced [`EntityName`]s and
//!   validated against JSON Schemas, with paginated listing and full-text
//!   search.
//! * [`LLMManager`]: prompt a language model, whole or streamed.
//! * [`TranscriptionManager`]: speech to text.
//!
//! This crate holds only the traits and the types they use, and has no
//! native dependencies. Implementations live elsewhere: `app-core` provides
//! local ones (libSQL, llama.cpp, sherpa-onnx), and a client for a remote
//! service can implement the same traits.

pub mod db;
pub mod error;
pub mod llm;
pub mod manager;
pub mod name;
pub mod status;
pub mod transcription;

pub use db::{
    DBManager, Entity, FieldFilter, FilterOp, ListQuery, Page, SearchHit, Sort, SortDirection,
    SortKey,
};
pub use error::{Error, Result};
pub use llm::{GenerateOptions, LLMManager, TokenStream, UnavailableLLM};
pub use manager::Manager;
pub use name::EntityName;
pub use status::ModelStatus;
pub use transcription::{AudioClip, Transcript, TranscriptionManager, UnavailableTranscriber};
