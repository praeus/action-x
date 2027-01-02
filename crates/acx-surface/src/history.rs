//! What the user asked for, and what came of it.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::docs::{default_limit, DEFAULT_PAGE_SIZE};
use crate::{Page, Result};

/// How far a request has come.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum HistoryState {
    /// The action for it is being looked for.
    Finding,
    /// No action fits it.
    NoAction,
    /// It took no action, and the model answered it itself. The `result` is that text.
    Answered,
    /// An action was found, and has not been run.
    Proposed,
    Running,
    Done,
    Failed,
    /// The app closed while it was `Finding` or `Running`.
    Interrupted,
}

/// One request. Which fields are set follows from the `state`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HistoryEntry {
    /// Later entries have higher ones, and none is used twice.
    pub id: i64,
    pub request: String,
    /// The entry that the user replied to, unless it has been deleted.
    pub reply_to: Option<i64>,
    pub state: HistoryState,
    /// The plugin of the `action`.
    pub plugin: Option<String>,
    pub action: Option<String>,
    /// The parameters of the action: as proposed, or as run.
    pub input: Option<Map<String, Value>>,
    pub result: Option<Value>,
    /// The result was too long to keep. `result` is the start of its JSON, as text.
    pub result_cut: bool,
    /// Why it failed.
    pub error: Option<String>,
    /// Unix time in milliseconds.
    pub created_at: i64,
    pub updated_at: i64,
}

/// A step forward of an entry.
#[derive(Clone, Debug, PartialEq)]
pub enum HistoryUpdate {
    NoAction,
    Answered { text: String },
    Proposed {
        plugin: String,
        action: String,
        input: Map<String, Value>,
    },
    /// The user may have changed the input.
    Running { input: Map<String, Value> },
    Done { result: Value },
    Failed { error: String },
}

/// Which entries to return. They come newest first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HistoryQuery {
    /// Leave out entries that are `Finding` or `Running`.
    pub finished: bool,
    pub offset: u64,
    /// Page size.
    #[serde(default = "default_limit")]
    pub limit: u32,
}

impl Default for HistoryQuery {
    fn default() -> Self {
        Self {
            finished: false,
            offset: 0,
            limit: DEFAULT_PAGE_SIZE,
        }
    }
}

/// Keeps the requests to [`CommandManager`](crate::CommandManager), which records them
/// here, until the user deletes them.
#[async_trait]
pub trait HistoryManager: Send + Sync {
    /// Add an entry that is `Finding`. Fails with `NotFound` if there is no entry
    /// `reply_to`.
    async fn create(&self, request: &str, reply_to: Option<i64>) -> Result<HistoryEntry>;
    /// Fails with `NotFound` if there is no such entry, and with `InvalidArgument` if it
    /// is to be `Running` and has no action, or has one that is running or done.
    async fn update(&self, id: i64, update: HistoryUpdate) -> Result<HistoryEntry>;
    async fn get(&self, id: i64) -> Result<Option<HistoryEntry>>;
    async fn list(&self, query: &HistoryQuery) -> Result<Page<HistoryEntry>>;
    /// Entries with all of these words in their request, input, result or error. The last
    /// one matches as a prefix.
    async fn search(&self, text: &str, query: &HistoryQuery) -> Result<Page<HistoryEntry>>;
    /// Returns whether there was one.
    async fn delete(&self, id: i64) -> Result<bool>;
    /// Delete all entries. Returns how many there were.
    async fn clear(&self) -> Result<u64>;
}
