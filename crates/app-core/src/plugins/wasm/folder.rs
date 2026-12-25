//! The files in a plugin's folder.

use std::path::{Component, Path, PathBuf};

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::config::read_json;
use crate::name::validate_namespace;
use crate::plugins::{AllowedAction, AllowedActions, PluginAction, PluginMetadata};
use crate::{Error, Result};

pub const PLUGIN_FILE: &str = "plugin.json";
const METADATA_FILE: &str = "metadata.json";
const ACTIONS_FILE: &str = "actions.json";

/// The contents of `plugin.json`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PluginFile {
    name: String,
    /// What the plugin would like its `allowed_actions` to be. It is up to
    /// whoever loads it to allow them.
    #[serde(default)]
    requested_actions: AllowedActions,
    /// Defaults for the config of each action.
    #[serde(default)]
    config: Map<String, Value>,
}

/// An entry of `actions.json`.
#[derive(Deserialize)]
struct FileAction {
    /// The binary with the action's code, relative to the plugin's folder.
    wasm: PathBuf,
    /// What to call the action when running it.
    target: String,
    /// Whether it uses the memory that the plugin's ephemeral actions share, which
    /// is kept from one call to the next.
    #[serde(default)]
    ephemeral: bool,
    #[serde(flatten)]
    action: PluginAction,
}

/// A plugin's folder, read and checked, except for the code in its binaries.
pub struct PluginFolder {
    pub name: String,
    pub metadata: PluginMetadata,
    pub requested_actions: AllowedActions,
    pub actions: Vec<FolderAction>,
}

pub struct FolderAction {
    /// Its config includes the plugin's.
    pub action: PluginAction,
    /// Full path of the binary, the same for all actions that share it.
    pub wasm: PathBuf,
    pub target: String,
    pub ephemeral: bool,
}

impl PluginFolder {
    pub fn read(folder: &Path) -> Result<Self> {
        if !folder.is_dir() {
            return Err(Error::NotFound(format!(
                "plugin folder {}",
                folder.display()
            )));
        }
        let plugin: PluginFile = read_json(&folder.join(PLUGIN_FILE))?;
        validate_namespace(&plugin.name)?;
        let metadata = read_json(&folder.join(METADATA_FILE))?;
        let actions: Vec<FileAction> = read_json(&folder.join(ACTIONS_FILE))?;
        let actions = actions
            .into_iter()
            .map(|file| {
                let wasm = find_wasm(folder, &file.wasm).map_err(|problem| {
                    Error::InvalidArgument(format!(
                        "{}: action `{}`: wasm file {} {problem}",
                        folder.join(ACTIONS_FILE).display(),
                        file.action.name,
                        file.wasm.display(),
                    ))
                })?;
                let mut action = file.action;
                // One that is no object is refused when the action is registered.
                if action.config.is_object() {
                    let own =
                        std::mem::replace(&mut action.config, Value::Object(plugin.config.clone()));
                    json_patch::merge(&mut action.config, &own);
                }
                Ok(FolderAction {
                    action,
                    wasm,
                    target: file.target,
                    ephemeral: file.ephemeral,
                })
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            name: plugin.name,
            metadata,
            requested_actions: plugin.requested_actions,
            actions,
        })
    }

    /// The requested actions that `allowed` does not include.
    pub fn not_granted(&self, allowed: &AllowedActions) -> Vec<AllowedAction> {
        let requested = self.requested_actions.entries().iter();
        requested
            .filter(|entry| !allowed.covers(entry))
            .cloned()
            .collect()
    }
}

/// The full path of a binary, or what is wrong with it.
fn find_wasm(folder: &Path, wasm: &Path) -> Result<PathBuf, String> {
    let inside = wasm
        .components()
        .all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
    if !inside {
        return Err("is not inside the plugin's folder".into());
    }
    let resolve = |path: &Path| {
        path.canonicalize()
            .map_err(|e| format!("cannot be opened: {e}"))
    };
    // Also follows links, which could lead out of the folder.
    let path = resolve(&folder.join(wasm))?;
    if !path.starts_with(resolve(folder)?) {
        return Err("is not inside the plugin's folder".into());
    }
    if !path.is_file() {
        return Err("is not a file".into());
    }
    Ok(path)
}
