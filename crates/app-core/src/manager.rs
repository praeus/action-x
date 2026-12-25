//! The [`Manager`] that ties the services together.

use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

pub use app_surface::Manager;

use crate::actions::{ActionManager, LocalActionManager};
use crate::docs::{DocManager, LocalDocManager};
use crate::llm::{LLMManager, UnavailableLLM};
use crate::plugins::{load_builtin, LocalPluginManager, PluginManager};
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
    /// `None` disables the LLM.
    #[cfg(feature = "llm")]
    pub llm: Option<LlmConfig>,
    /// `None` disables transcription.
    #[cfg(feature = "transcription")]
    pub transcription: Option<TranscriberConfig>,
}

impl ManagerConfig {
    /// Everything enabled with default models: the database at
    /// `<data_dir>/app.db` and models under `<data_dir>/models`.
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        let data_dir = data_dir.into();
        #[cfg(any(feature = "llm", feature = "transcription"))]
        let models = data_dir.join("models");
        Self {
            db_path: data_dir.join("app.db"),
            #[cfg(feature = "llm")]
            llm: Some(LlmConfig::new(&models)),
            #[cfg(feature = "transcription")]
            transcription: Some(TranscriberConfig::new(&models)),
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
}

impl LocalManager {
    /// Open the database and start the model services. Models download and
    /// load in the background, so this returns as soon as the database is
    /// open; use `wait_ready` or `status` on the sub-managers to follow them.
    /// The built-in plugins are loaded; load others through
    /// [`Manager::plugins`].
    /// Must be called inside a tokio runtime.
    pub async fn start(config: ManagerConfig) -> Result<Self> {
        let docs: Arc<dyn DocManager> = Arc::new(LocalDocManager::open(&config.db_path).await?);
        let actions: Arc<dyn ActionManager> = Arc::new(LocalActionManager::open(Vec::new()).await?);
        let plugins: Arc<dyn PluginManager> = Arc::new(LocalPluginManager::new(actions.clone()));
        load_builtin(&*plugins, docs.clone(), actions.clone()).await?;

        #[cfg(feature = "llm")]
        let llm: Arc<dyn LLMManager> = match config.llm {
            Some(c) => Arc::new(crate::llm::LocalLLMManager::start(c)),
            None => Arc::new(UnavailableLLM("the LLM is disabled".into())),
        };
        #[cfg(not(feature = "llm"))]
        let llm: Arc<dyn LLMManager> = Arc::new(UnavailableLLM(
            "built without the `llm` feature".into(),
        ));

        #[cfg(feature = "transcription")]
        let transcription: Arc<dyn TranscriptionManager> = match config.transcription {
            Some(c) => Arc::new(crate::transcription::LocalTranscriptionManager::start(c)),
            None => Arc::new(UnavailableTranscriber("transcription is disabled".into())),
        };
        #[cfg(not(feature = "transcription"))]
        let transcription: Arc<dyn TranscriptionManager> = Arc::new(UnavailableTranscriber(
            "built without the `transcription` feature".into(),
        ));

        Ok(Self::from_parts(docs, actions, plugins, llm, transcription))
    }

    /// Assemble a manager from any implementations (local, remote or fakes).
    /// Loads no plugins: see [`load_builtin`].
    pub fn from_parts(
        docs: Arc<dyn DocManager>,
        actions: Arc<dyn ActionManager>,
        plugins: Arc<dyn PluginManager>,
        llm: Arc<dyn LLMManager>,
        transcription: Arc<dyn TranscriptionManager>,
    ) -> Self {
        Self {
            docs,
            actions,
            plugins,
            llm,
            transcription,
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
}
