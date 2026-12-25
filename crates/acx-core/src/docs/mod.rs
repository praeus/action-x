//! JSON document store: the [`DocManager`] surface (from `acx-surface`) and its
//! local libSQL implementation.

mod local;
pub mod path;

pub use acx_surface::docs::*;
pub use local::LocalDocManager;
