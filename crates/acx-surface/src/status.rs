use serde::{Deserialize, Serialize};

/// Lifecycle of a background-loaded model.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ModelStatus {
    /// The background task has not started work yet.
    Pending,
    /// Files are missing, and the user has to agree to their download: see `download` of
    /// the model's manager.
    NotDownloaded {
        /// About how many bytes, or 0 if unknown.
        size: u64,
        /// Why the last try failed, if there was one.
        error: Option<String>,
    },
    /// Fetching model files. `total` is `None` when the server sends no length.
    Downloading {
        file: String,
        downloaded: u64,
        total: Option<u64>,
    },
    /// Files are present; the model is being loaded into memory.
    Loading,
    Ready,
    Failed { error: String },
}

impl ModelStatus {
    pub fn is_ready(&self) -> bool {
        matches!(self, ModelStatus::Ready)
    }
}
