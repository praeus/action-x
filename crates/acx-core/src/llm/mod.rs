//! Text generation: the [`LLMManager`] surface (from `acx-surface`) and its
//! local llama.cpp implementation.

#[cfg(feature = "llm")]
mod device;
#[cfg(feature = "llm")]
mod grammar;
#[cfg(feature = "llm")]
mod hugging_face;
#[cfg(feature = "llm")]
mod local;

pub use acx_surface::llm::*;
#[cfg(feature = "llm")]
pub use local::{LlmConfig, LocalLLMManager};
