//! JSON entity store: the [`DBManager`] surface (from `app-surface`) and its
//! local libSQL implementation.

mod local;
pub mod path;

pub use app_surface::db::*;
pub use local::LocalDBManager;
