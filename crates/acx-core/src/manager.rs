//! The [`Manager`] that ties the services together.

use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

pub use acx_surface::Manager;

use crate::actions::{ActionManager, LocalActionManager};
use crate::commands::{CommandManager, LocalCommandManager};
use crate::config::Folders;
use crate::docs::{DocManager, LocalDocManager};
use crate::history::{HistoryManager, LocalHistoryManager};
use crate::llm::{LLMManager, UnavailableLLM};
use crate::plugins::{
    assistant_settings, builtin, load_listed, LocalPluginManager, Plugin, PluginFolders, PluginManager,
};
use crate::settings::{LocalSettingsManager, SettingsManager};
use crate::transcription::{TranscriptionManager, UnavailableTranscriber};
use crate::Result;

#[cfg(feature = "llm")]
pub use crate::llm::LlmConfig;
#[cfg(feature = "transcription")]
pub use crate::transcription::TranscriberConfig;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ManagerConfig {
    /// SQLite database file.
    pub db_path: PathBuf,
    pub plugins: PluginFolders,
    /// `None` disables the LLM.
    #[cfg(feature = "llm")]
    pub llm: Option<LlmConfig>,
    /// `None` disables transcription.
    #[cfg(feature = "transcription")]
    pub transcription: Option<TranscriberConfig>,
}

impl ManagerConfig {
    /// Everything enabled with default models, and everything stored in
    /// `app_dir`: see [`ManagerConfig::in_folders`].
    pub fn new(app_dir: impl Into<PathBuf>) -> Self {
        Self::in_folders(&Folders::new(app_dir))
    }

    /// Like [`ManagerConfig::new`], with the folders that `config.json` in
    /// `app_dir` sets, if there is one.
    pub fn load(app_dir: impl Into<PathBuf>) -> Result<Self> {
        Ok(Self::in_folders(&Folders::load(app_dir)?))
    }

    /// Everything enabled with default models, kept in the models folder. The data
    /// folder has the database at `app.db` and plugin logs under `logs/plugins`.
    pub fn in_folders(folders: &Folders) -> Self {
        let data_dir = &folders.data;
        #[cfg(any(feature = "llm", feature = "transcription"))]
        let models = &folders.models;
        Self {
            db_path: data_dir.join("app.db"),
            plugins: PluginFolders {
                plugins: folders.plugins.clone(),
                logs: data_dir.join("logs").join("plugins"),
            },
            #[cfg(feature = "llm")]
            llm: Some(LlmConfig::new(models)),
            #[cfg(feature = "transcription")]
            transcription: Some(TranscriberConfig::new(models)),
        }
    }
}

/// [`Manager`] with every service running in this process.
pub struct LocalManager {
    docs: Arc<dyn DocManager>,
    actions: Arc<dyn ActionManager>,
    plugins: Arc<dyn PluginManager>,
    llm: Arc<dyn LLMManager>,
    transcription: Arc<dyn TranscriptionManager>,
    commands: Arc<dyn CommandManager>,
    history: Arc<dyn HistoryManager>,
    settings: Arc<dyn SettingsManager>,
}

impl LocalManager {
    /// Open the database and start the model services. Models download and
    /// load in the background, so this returns as soon as the database is
    /// open; use `wait_ready` or `status` on the sub-managers to follow them.
    /// The built-in plugins are loaded, and those that `plugins.json` lists; load
    /// others through [`Manager::plugins`].
    /// Must be called inside a tokio runtime.
    pub async fn start(config: ManagerConfig) -> Result<Self> {
        Self::start_with(config, |_| Vec::new()).await
    }

    /// Like [`LocalManager::start`], with more plugins written in Rust. They load
    /// only if `plugins.json` lists them, as `{"internal": "<name>"}`. Either way,
    /// no plugin from a folder can take their names.
    ///
    /// `internal` is given the manager, whose services are started but which has
    /// no plugins yet, for plugins that use those services.
    pub async fn start_with(
        config: ManagerConfig,
        internal: impl FnOnce(&dyn Manager) -> Vec<Arc<dyn Plugin>>,
    ) -> Result<Self> {
        let docs: Arc<dyn DocManager> = Arc::new(LocalDocManager::open(&config.db_path).await?);
        let history: Arc<dyn HistoryManager> =
            Arc::new(LocalHistoryManager::open(&config.db_path).await?);
        let settings = Arc::new(LocalSettingsManager::open(&config.db_path).await?);
        let actions: Arc<dyn ActionManager> = Arc::new(LocalActionManager::open(Vec::new()).await?);
        let plugins = Arc::new(LocalPluginManager::with_folders(
            actions.clone(),
            config.plugins.clone(),
        ));

        #[cfg(feature = "llm")]
        let llm: Arc<dyn LLMManager> = match config.llm {
            Some(c) => Arc::new(crate::llm::LocalLLMManager::start_with(c, settings.subscribe())),
            None => Arc::new(UnavailableLLM("the LLM is disabled".into())),
        };
        #[cfg(not(feature = "llm"))]
        let llm: Arc<dyn LLMManager> =
            Arc::new(UnavailableLLM("built without the `llm` feature".into()));

        #[cfg(feature = "transcription")]
        let transcription: Arc<dyn TranscriptionManager> = match config.transcription {
            Some(c) => Arc::new(
                crate::transcription::LocalTranscriptionManager::start_with(c, settings.subscribe()),
            ),
            None => Arc::new(UnavailableTranscriber("transcription is disabled".into())),
        };
        #[cfg(not(feature = "transcription"))]
        let transcription: Arc<dyn TranscriptionManager> = Arc::new(UnavailableTranscriber(
            "built without the `transcription` feature".into(),
        ));

        let manager = Self::from_parts(
            docs,
            history,
            settings,
            actions,
            plugins.clone(),
            llm,
            transcription,
        );
        let internal = internal(&manager);
        plugins.reserve(internal.iter().map(|plugin| plugin.get_config().name));
        plugins.use_assistant(assistant_settings(&config.plugins.plugins));
        load_listed(
            &*manager.plugins,
            &config.plugins.plugins,
            builtin(manager.docs(), manager.actions(), manager.history()),
            internal,
        )
        .await?;
        Ok(manager)
    }

    /// Assemble a manager from any implementations (local, remote or fakes).
    /// Loads no plugins: see [`load_builtin`].
    pub fn from_parts(
        docs: Arc<dyn DocManager>,
        history: Arc<dyn HistoryManager>,
        settings: Arc<dyn SettingsManager>,
        actions: Arc<dyn ActionManager>,
        plugins: Arc<dyn PluginManager>,
        llm: Arc<dyn LLMManager>,
        transcription: Arc<dyn TranscriptionManager>,
    ) -> Self {
        let commands = LocalCommandManager::new(
            actions.clone(),
            plugins.clone(),
            llm.clone(),
            history.clone(),
        );
        Self {
            docs,
            actions,
            plugins,
            llm,
            transcription,
            commands: Arc::new(commands),
            history,
            settings,
        }
    }
}

impl Manager for LocalManager {
    fn docs(&self) -> Arc<dyn DocManager> {
        self.docs.clone()
    }

    fn actions(&self) -> Arc<dyn ActionManager> {
        self.actions.clone()
    }

    fn plugins(&self) -> Arc<dyn PluginManager> {
        self.plugins.clone()
    }

    fn llm(&self) -> Arc<dyn LLMManager> {
        self.llm.clone()
    }

    fn transcription(&self) -> Arc<dyn TranscriptionManager> {
        self.transcription.clone()
    }

    fn commands(&self) -> Arc<dyn CommandManager> {
        self.commands.clone()
    }

    fn history(&self) -> Arc<dyn HistoryManager> {
        self.history.clone()
    }

    fn settings(&self) -> Arc<dyn SettingsManager> {
        self.settings.clone()
    }
}
