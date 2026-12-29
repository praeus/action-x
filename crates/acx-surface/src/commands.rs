//! Turning what the user says into an action to run.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{Action, Result};

/// An action that would do what the user asked.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Proposal {
    /// Its `read_only` tells whether to ask the user to confirm.
    pub action: Action,
    /// Its parameters, as far as the request gives them. If nothing is `missing`, they
    /// satisfy the action's input schema.
    pub input: Map<String, Value>,
    /// The required parameters that the request does not give.
    pub missing: Vec<String>,
}

/// Finds the action for a request in natural language, with the language model as the
/// assistant.
#[async_trait]
pub trait CommandManager: Send + Sync {
    /// The action that fits a request such as "email Bob that I'm late", with its
    /// parameters, or `None` if none does. Only the actions that the
    /// [`AssistantSettings`](crate::AssistantSettings) allow are considered.
    ///
    /// This runs nothing. To run what it proposes, once the user has given what is
    /// missing and has confirmed it, use
    /// [`PluginManager::exec_as_assistant`](crate::PluginManager::exec_as_assistant).
    ///
    /// Waits for the model if it is not ready. Fails with `Validation` if the model
    /// does not come up with input that suits the action.
    async fn propose(&self, request: &str) -> Result<Option<Proposal>>;
}
