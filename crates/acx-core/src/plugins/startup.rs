//! `plugins.json`: which plugins to load at startup, and their settings.

use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{
    AllowedActions, AllowedHosts, AssistantSettings, Plugin, PluginManager, PluginSettings,
};
use crate::config::{read_json_if_exists, replace_file};
use crate::{Error, Result};

/// The name of the file in the plugins folder that lists the plugins to load.
pub const PLUGINS_FILE: &str = "plugins.json";

/// The contents of `plugins.json`. Entries are read one by one, so that a bad
/// one does not take the others down.
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PluginsFile {
    #[serde(default)]
    pub plugins: Vec<Value>,
    /// [`AssistantSettings`], or `None` for the defaults.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assistant: Option<Value>,
}

impl PluginsFile {
    /// Empty if there is no such file.
    pub fn read(plugins_dir: &Path) -> Result<Self> {
        Ok(read_json_if_exists(&plugins_dir.join(PLUGINS_FILE))?.unwrap_or_default())
    }

    pub fn write(&self, plugins_dir: &Path) -> Result<()> {
        let file = plugins_dir.join(PLUGINS_FILE);
        Ok(replace_file(&file, &serde_json::to_vec_pretty(self)?)?)
    }
}

/// An entry of `plugins.json`: either `path` or `internal`, and settings.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    /// A plugin folder, relative to the plugins folder or absolute.
    #[serde(default)]
    path: Option<PathBuf>,
    /// The name of a plugin compiled into the app.
    #[serde(default)]
    internal: Option<String>,
    // The fields of `PluginSettings`. Flattening it would allow unknown ones.
    #[serde(default)]
    allowed_actions: AllowedActions,
    #[serde(default)]
    allowed_hosts: AllowedHosts,
    #[serde(default)]
    config: Map<String, Value>,
    #[serde(default)]
    timeout_seconds: Option<NonZeroU64>,
    #[serde(default)]
    max_memory_mb: Option<NonZeroU64>,
    #[serde(default)]
    trust_read_only: bool,
}

enum Source {
    Folder(PathBuf),
    Internal(String),
}

fn parse(entry: &Value) -> Result<(Source, PluginSettings)> {
    let entry = Entry::deserialize(entry).map_err(|e| Error::InvalidArgument(e.to_string()))?;
    let source = match (entry.path, entry.internal) {
        (Some(path), None) => Source::Folder(path),
        (None, Some(name)) => Source::Internal(name),
        _ => {
            return Err(Error::InvalidArgument(
                "an entry needs either `path` or `internal`".into(),
            ))
        }
    };
    if entry.max_memory_mb.is_some() && matches!(source, Source::Internal(_)) {
        return Err(Error::InvalidArgument(
            "`max_memory_mb` is only for plugins with a `path`".into(),
        ));
    }
    if entry.trust_read_only && matches!(source, Source::Internal(_)) {
        return Err(Error::InvalidArgument(
            "`trust_read_only` is only for plugins with a `path`; others are trusted".into(),
        ));
    }
    let settings = PluginSettings {
        allowed_actions: entry.allowed_actions,
        allowed_hosts: entry.allowed_hosts,
        config: entry.config,
        timeout_seconds: entry.timeout_seconds,
        max_memory_mb: entry.max_memory_mb,
        trust_read_only: entry.trust_read_only,
    };
    Ok((source, settings))
}

/// What `plugins.json` lets the assistant use: the defaults if it does not say. If it
/// cannot be read, that is logged and nothing is allowed.
pub fn assistant_settings(plugins_dir: &Path) -> AssistantSettings {
    let read = || match PluginsFile::read(plugins_dir)?.assistant {
        Some(settings) => serde_json::from_value(settings)
            .map_err(|e| Error::InvalidArgument(format!("`assistant` in {PLUGINS_FILE}: {e}"))),
        None => Ok(AssistantSettings::default()),
    };
    read().unwrap_or_else(|e| {
        tracing::error!("the assistant may not run anything: {e}");
        AssistantSettings::nothing()
    })
}

/// Load the `builtin` plugins, and then those that `plugins.json` lists, in its
/// order. An entry names a folder, or one of the `builtin` or `internal` plugins,
/// which are compiled into the app. Built-in ones load even when not listed.
///
/// A listed plugin that cannot be loaded is logged and skipped. Fails only if a
/// built-in one cannot be.
pub async fn load_listed(
    plugins: &dyn PluginManager,
    plugins_dir: &Path,
    builtin: Vec<Arc<dyn Plugin>>,
    internal: Vec<Arc<dyn Plugin>>,
) -> Result<()> {
    let file = PluginsFile::read(plugins_dir).unwrap_or_else(|e| {
        tracing::error!("no listed plugins are loaded: {e}");
        PluginsFile::default()
    });
    let mut listed = Vec::new();
    for entry in &file.plugins {
        match parse(entry) {
            Ok(parsed) => listed.push(parsed),
            Err(e) => tracing::error!("skipped {entry} in {PLUGINS_FILE}: {e}"),
        }
    }

    for plugin in builtin {
        let name = plugin.get_config().name;
        let own = |(source, _): &(Source, _)| matches!(source, Source::Internal(n) if *n == name);
        let settings = match listed.iter().position(own) {
            Some(at) => listed.remove(at).1,
            None => PluginSettings::default(),
        };
        plugins.load(plugin, settings).await?;
    }
    for plugin in &internal {
        let name = plugin.get_config().name;
        let lists = |(source, _): &(Source, _)| matches!(source, Source::Internal(n) if *n == name);
        if !listed.iter().any(lists) {
            tracing::info!("plugin {name} is available but {PLUGINS_FILE} does not list it");
        }
    }
    for (source, settings) in listed {
        let (name, result) = match source {
            Source::Folder(path) => {
                let result = plugins.load_folder(&path, settings).await;
                if let Ok(info) = &result {
                    for action in &info.not_granted {
                        tracing::warn!(
                            "plugin `{}` asks for `{action}`, which {PLUGINS_FILE} does not allow",
                            info.name
                        );
                    }
                }
                (path.display().to_string(), result.map(drop))
            }
            Source::Internal(name) => {
                let plugin = internal.iter().find(|p| p.get_config().name == name);
                let result = match plugin {
                    Some(plugin) => plugins.load(plugin.clone(), settings).await,
                    None => Err(Error::NotFound(format!("internal plugin `{name}`"))),
                };
                (name, result)
            }
        };
        match result {
            Ok(()) => tracing::info!("loaded plugin {name}"),
            Err(e) => tracing::error!("skipped plugin {name}: {e}"),
        }
    }
    Ok(())
}
