//! Action registry: the [`ActionManager`] surface (from `acx-surface`) and its
//! local in-memory implementation.

mod local;

pub use acx_surface::actions::*;
pub use local::LocalActionManager;
