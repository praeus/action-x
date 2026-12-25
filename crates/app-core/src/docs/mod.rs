//! JSON document store: the [`DocManager`] surface (from `app-surface`) and its
//! local libSQL implementation.

mod local;
pub mod path;

pub use app_surface::docs::*;
pub use local::LocalDocManager;
