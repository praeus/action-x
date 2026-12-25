//! Plugins written in WASM: reading their folder, running them, and installing
//! them.

mod folder;
mod install;
mod log;
mod runtime;

pub(super) use folder::PluginFolder;
pub(super) use install::Staging;
pub(super) use runtime::{Runtime, WasmPlugin};
