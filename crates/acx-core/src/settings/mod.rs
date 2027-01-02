//! Settings: the [`SettingsManager`] surface (from `acx-surface`) and its libSQL
//! implementation.

mod local;

pub use acx_surface::settings::*;
pub use local::LocalSettingsManager;
