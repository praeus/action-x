use std::sync::Arc;

use crate::{DBManager, LLMManager, TranscriptionManager};

/// Entry point to every service.
///
/// Today's implementation is [`LocalManager`]; a client that forwards to a
/// remote service can implement the same traits later.
pub trait Manager: Send + Sync {
    fn db(&self) -> Arc<dyn DBManager>;
    fn llm(&self) -> Arc<dyn LLMManager>;
    fn transcription(&self) -> Arc<dyn TranscriptionManager>;
}
