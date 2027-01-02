use std::sync::Arc;

use crate::{
    ActionManager, CommandManager, DocManager, HistoryManager, LLMManager, PluginManager,
    SettingsManager, TranscriptionManager,
};

/// Entry point to every service.
///
/// Today's implementation is [`LocalManager`]; a client that forwards to a
/// remote service can implement the same traits later.
pub trait Manager: Send + Sync {
    fn docs(&self) -> Arc<dyn DocManager>;
    fn actions(&self) -> Arc<dyn ActionManager>;
    fn plugins(&self) -> Arc<dyn PluginManager>;
    fn llm(&self) -> Arc<dyn LLMManager>;
    fn transcription(&self) -> Arc<dyn TranscriptionManager>;
    fn commands(&self) -> Arc<dyn CommandManager>;
    fn history(&self) -> Arc<dyn HistoryManager>;
    fn settings(&self) -> Arc<dyn SettingsManager>;
}
