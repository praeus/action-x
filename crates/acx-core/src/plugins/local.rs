//! [`PluginManager`] for plugins running in this process.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Mutex;

#[cfg(feature = "wasm")]
use super::wasm::{PluginFolder, Runtime, Staging, WasmPlugin};
#[cfg(feature = "wasm")]
use super::{DEFAULT_MAX_MEMORY_MB, DEFAULT_TIMEOUT_SECONDS};
use super::{
    ActionRunner, ExecContext, Plugin, PluginInfo, PluginManager, PluginSettings,
};
use crate::name::validate_namespace;
use crate::schema::{compile, validate_with};
use crate::{Action, ActionDef, ActionManager, Error, Result};

/// How many actions deep a call may go, so that actions running each other in a
/// loop fail instead of overflowing the stack.
const MAX_DEPTH: usize = 16;

/// The folders that plugins are installed in and log to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginFolders {
    /// Holds the installed plugins and `plugins.json`.
    pub plugins: PathBuf,
    /// Holds a log file for each plugin.
    pub logs: PathBuf,
}

/// [`PluginManager`] that calls plugins directly.
pub struct LocalPluginManager(Arc<Inner>);

struct Inner {
    actions: Arc<dyn ActionManager>,
    /// `None` if plugins cannot be loaded from folders.
    folders: Option<PluginFolders>,
    plugins: RwLock<BTreeMap<String, Loaded>>,
    /// Names that plugins from folders may not have.
    #[cfg(feature = "wasm")]
    reserved: RwLock<Vec<String>>,
    /// Held while loading, so two plugins cannot claim one name.
    loading: Mutex<()>,
    #[cfg(feature = "wasm")]
    installing: Mutex<()>,
    /// Started when the first WASM plugin loads.
    #[cfg(feature = "wasm")]
    runtime: std::sync::Mutex<Option<Runtime>>,
}

#[derive(Clone)]
struct Loaded {
    plugin: Arc<dyn Plugin>,
    settings: Arc<PluginSettings>,
}

impl LocalPluginManager {
    /// A manager with no plugins, which will register their actions in `actions`.
    /// It loads only plugins written in Rust.
    pub fn new(actions: Arc<dyn ActionManager>) -> Self {
        Self::build(actions, None)
    }

    /// Like [`LocalPluginManager::new`], and can also load plugins from folders
    /// and install them.
    pub fn with_folders(actions: Arc<dyn ActionManager>, folders: PluginFolders) -> Self {
        Self::build(actions, Some(folders))
    }

    fn build(actions: Arc<dyn ActionManager>, folders: Option<PluginFolders>) -> Self {
        Self(Arc::new(Inner {
            actions,
            folders,
            plugins: RwLock::default(),
            #[cfg(feature = "wasm")]
            reserved: RwLock::default(),
            loading: Mutex::default(),
            #[cfg(feature = "wasm")]
            installing: Mutex::default(),
            #[cfg(feature = "wasm")]
            runtime: Default::default(),
        }))
    }

    /// Refuse to load or install plugins from folders under these names, in any
    /// case. Meant for the plugins compiled into the app, loaded or not: a plugin
    /// that calls itself `secrets` would be given what others mean to store there.
    #[cfg_attr(not(feature = "wasm"), allow(unused_variables))]
    pub fn reserve(&self, names: impl IntoIterator<Item = String>) {
        #[cfg(feature = "wasm")]
        self.0.reserved.write().unwrap().extend(names);
    }
}

#[cfg(feature = "wasm")]
impl LocalPluginManager {
    async fn load_wasm(
        &self,
        mut plugin: WasmPlugin,
        folder: &PluginFolder,
        mut settings: PluginSettings,
    ) -> Result<PluginInfo> {
        settings
            .timeout_seconds
            .get_or_insert(DEFAULT_TIMEOUT_SECONDS);
        plugin.limit_memory(*settings.max_memory_mb.get_or_insert(DEFAULT_MAX_MEMORY_MB));
        let not_granted = folder.not_granted(&settings.allowed_actions);
        self.load(Arc::new(plugin), settings).await?;
        Ok(PluginInfo {
            name: folder.name.clone(),
            metadata: folder.metadata.clone(),
            not_granted,
        })
    }
}

#[cfg(feature = "wasm")]
impl Inner {
    fn folders(&self) -> Result<&PluginFolders> {
        self.folders.as_ref().ok_or_else(|| {
            Error::InvalidArgument("this plugin manager was given no plugins folder".into())
        })
    }

    /// Read a plugin's folder and compile its code.
    async fn compile(self: &Arc<Self>, path: PathBuf) -> Result<(WasmPlugin, PluginFolder)> {
        let inner = self.clone();
        blocking(move || {
            let folder = PluginFolder::read(&path)?;
            let reserved = inner.reserved.read().unwrap();
            if reserved.iter().any(|r| r.eq_ignore_ascii_case(&folder.name)) {
                return Err(Error::AlreadyExists(format!(
                    "plugin `{}`, which is part of the app",
                    folder.name
                )));
            }
            drop(reserved);
            let logs = &inner.folders()?.logs;
            let mut runtime = inner.runtime.lock().unwrap();
            let runtime = match &mut *runtime {
                Some(runtime) => runtime,
                none => none.insert(Runtime::new()?),
            };
            Ok((WasmPlugin::compile(runtime, &folder, logs)?, folder))
        })
        .await
    }
}

/// Run something that blocks the thread it is on.
#[cfg(feature = "wasm")]
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| Error::Plugin(e.to_string()))?
}

#[async_trait]
impl PluginManager for LocalPluginManager {
    async fn load(&self, plugin: Arc<dyn Plugin>, settings: PluginSettings) -> Result<()> {
        let config = plugin.get_config();
        let name = config.name;
        validate_namespace(&name)?;
        let _loading = self.0.loading.lock().await;
        if self.0.is_loaded(&name) {
            return Err(Error::AlreadyExists(format!("plugin `{name}`")));
        }
        let settings_config = Value::Object(settings.config.clone());
        let actions = config
            .actions
            .into_iter()
            .map(|mut action| {
                // Not for a config that is no object: `add` refuses those.
                if action.config.is_object() {
                    json_patch::merge(&mut action.config, &settings_config);
                }
                ActionDef {
                    action: Action {
                        namespace: name.clone(),
                        name: action.name,
                        spec: action.spec,
                    },
                    config: action.config,
                }
            })
            .collect();
        self.0.actions.add(actions).await?;
        let loaded = Loaded {
            plugin,
            settings: Arc::new(settings),
        };
        self.0.plugins.write().unwrap().insert(name, loaded);
        Ok(())
    }

    #[cfg(feature = "wasm")]
    async fn load_folder(&self, folder: &Path, settings: PluginSettings) -> Result<PluginInfo> {
        let folders = self.0.folders()?;
        let path = folders.plugins.join(folder);
        let (plugin, folder) = self.0.compile(path).await?;
        self.load_wasm(plugin, &folder, settings).await
    }

    #[cfg(feature = "wasm")]
    async fn install(&self, source: &Path, settings: PluginSettings) -> Result<PluginInfo> {
        let folders = self.0.folders()?;
        // One at a time, since each one rewrites `plugins.json`.
        let _installing = self.0.installing.lock().await;
        let (source, plugins_dir) = (source.to_owned(), folders.plugins.clone());
        let staging = blocking(move || Staging::copy(&source, &plugins_dir)).await?;
        let (plugin, folder) = self.0.compile(staging.folder().to_owned()).await?;
        if self.0.is_loaded(&folder.name) {
            return Err(Error::AlreadyExists(format!("plugin `{}`", folder.name)));
        }
        let installed = staging.install(&folder.name, &settings)?;
        let info = self.load_wasm(plugin, &folder, settings).await?;
        installed.keep();
        Ok(info)
    }

    #[cfg(not(feature = "wasm"))]
    async fn load_folder(&self, _folder: &Path, _settings: PluginSettings) -> Result<PluginInfo> {
        Err(no_wasm())
    }

    #[cfg(not(feature = "wasm"))]
    async fn install(&self, _source: &Path, _settings: PluginSettings) -> Result<PluginInfo> {
        Err(no_wasm())
    }

    async fn list(&self) -> Result<Vec<String>> {
        Ok(self.0.plugins.read().unwrap().keys().cloned().collect())
    }

    async fn exec(&self, plugin: &str, action: &str, input: Value) -> Result<Value> {
        self.0.run(plugin, None, plugin, action, input, 1).await
    }
}

impl Inner {
    /// Whether a plugin has this name, in any case: a plugin's name is also that
    /// of its folder and log file, which on Windows ignore case.
    fn is_loaded(&self, name: &str) -> bool {
        let plugins = self.plugins.read().unwrap();
        plugins
            .keys()
            .any(|loaded| loaded.eq_ignore_ascii_case(name))
    }

    /// Run an action for a caller that has been found to be allowed to.
    /// `caller_settings` are `None` for the UI, and `depth` counts this action.
    async fn run(
        self: &Arc<Self>,
        caller: &str,
        caller_settings: Option<Arc<PluginSettings>>,
        plugin: &str,
        action: &str,
        input: Value,
        depth: usize,
    ) -> Result<Value> {
        // Bound first, so the lock is released before anything is awaited.
        let loaded = self.plugins.read().unwrap().get(plugin).cloned();
        let loaded = loaded.ok_or_else(|| Error::NotFound(format!("plugin `{plugin}`")))?;
        let not_found = || Error::NotFound(format!("action `{plugin}/{action}`"));
        let spec = self
            .actions
            .get(plugin, action)
            .await?
            .ok_or_else(not_found)?
            .spec;
        let config = self
            .actions
            .get_config(plugin, action)
            .await?
            .ok_or_else(not_found)?;
        validate_with(&compile(&spec.input_schema)?, &input)?;

        let runner = Runner {
            inner: self.clone(),
            plugin: plugin.to_owned(),
            settings: loaded.settings.clone(),
            depth,
        };
        let ctx = ExecContext::new(caller, caller_settings, config, Arc::new(runner));
        let running = loaded.plugin.exec(&ctx, action, input);
        let output = match loaded.settings.timeout_seconds {
            Some(seconds) => tokio::time::timeout(Duration::from_secs(seconds.get()), running)
                .await
                .map_err(|_| {
                    Error::Plugin(format!(
                        "`{plugin}/{action}` took longer than {seconds} seconds"
                    ))
                })?,
            None => running.await,
        }?;
        check_output(spec.output_schema.as_ref(), &output)
            .map_err(|e| Error::Plugin(format!("bad result from `{plugin}/{action}`: {e}")))?;
        Ok(output)
    }
}

#[cfg(not(feature = "wasm"))]
fn no_wasm() -> Error {
    Error::Plugin("built without the `wasm` feature".into())
}

fn check_output(schema: Option<&Value>, output: &Value) -> Result<()> {
    match schema {
        Some(schema) => validate_with(&compile(schema)?, output),
        None if output.is_null() => Ok(()),
        None => Err(Error::InvalidArgument(
            "it has no output schema, so it must return null".into(),
        )),
    }
}

/// Runs actions for the plugin whose action, at `depth`, is running.
struct Runner {
    inner: Arc<Inner>,
    plugin: String,
    settings: Arc<PluginSettings>,
    depth: usize,
}

#[async_trait]
impl ActionRunner for Runner {
    async fn run(&self, plugin: &str, action: &str, input: Value) -> Result<Value> {
        let allowed = &self.settings.allowed_actions;
        if !allowed.allows(plugin, action) {
            return Err(Error::NotAllowed(format!(
                "plugin `{}` may not run `{plugin}/{action}`",
                self.plugin
            )));
        }
        if self.depth >= MAX_DEPTH {
            return Err(Error::Plugin(format!(
                "`{plugin}/{action}` would run more than {MAX_DEPTH} actions deep"
            )));
        }
        self.inner
            .run(
                &self.plugin,
                Some(self.settings.clone()),
                plugin,
                action,
                input,
                self.depth + 1,
            )
            .await
    }
}
