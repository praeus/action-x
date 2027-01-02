//! Commands in natural language: the [`CommandManager`] surface (from `acx-surface`)
//! and its implementation.

mod ground;
mod local;
mod prompts;
mod reply;
mod words;

pub use acx_surface::commands::*;
pub use local::LocalCommandManager;
