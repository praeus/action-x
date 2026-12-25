//! Action registry: the [`ActionManager`] surface (from `app-surface`) and its
//! local in-memory implementation.

mod local;

pub use app_surface::actions::*;
pub use local::LocalActionManager;
