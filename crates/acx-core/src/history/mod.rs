//! The history of requests: the [`HistoryManager`] surface (from `acx-surface`) and its
//! libSQL implementation.

mod local;

pub use acx_surface::history::*;
pub use local::LocalHistoryManager;
