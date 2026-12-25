//! Text generation: the [`LLMManager`] surface (from `app-surface`) and its
//! local llama.cpp implementation.

#[cfg(feature = "llm")]
mod local;

pub use app_surface::llm::*;
#[cfg(feature = "llm")]
pub use local::{LlmConfig, LocalLLMManager};
