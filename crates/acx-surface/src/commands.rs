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
    /// For a reply: the parameters whose value, or a part of it, comes from the result of
    /// the earlier entry, or may do so. That can be text from a website, so have the user
    /// look at these before running the action, even if it is `read_only`.
    pub from_result: Vec<String>,
}

/// What came of a request.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Answer {
    /// The request in [`HistoryManager`](crate::HistoryManager).
    pub entry: i64,
    /// `None` if no action fits.
    pub proposal: Option<Proposal>,
    /// If the request takes no action, such as a question: the model's own answer. It comes
    /// from what the model knows, and can be wrong, so say so to the user. `None` if there
    /// is a `proposal`, or if it takes an action that there is not.
    pub text: Option<String>,
}

/// Finds the action for a request in natural language, with the language model as the
/// assistant, and runs it. Requests and what came of them go into the history.
#[async_trait]
pub trait CommandManager: Send + Sync {
    /// The action that fits a request such as "email Bob that I'm late", with its
    /// parameters, or `None` if none does. Only the actions that the
    /// [`AssistantSettings`](crate::AssistantSettings) allow are considered. A request that
    /// takes no action, such as "what is the capital of France", is answered by the model.
    ///
    /// A request stands on its own unless it is a reply. Then the model also sees the
    /// history entry `reply_to`, but not the ones which that one replies to.
    ///
    /// This runs nothing. Use [`run`](Self::run) for that, once the user has given what is
    /// missing and has confirmed it.
    ///
    /// Waits for the model if it is not ready. Fails with `Validation` if the model
    /// does not come up with input that suits the action.
    async fn propose(&self, request: &str, reply_to: Option<i64>) -> Result<Answer>;

    /// Run the action that was proposed for a history entry, with the input that the user
    /// approved, and the limits of
    /// [`exec_as_assistant`](crate::PluginManager::exec_as_assistant). One that failed
    /// can be run again, and one that is done cannot.
    async fn run(&self, entry: i64, input: Map<String, Value>, confirmed: bool) -> Result<Value>;
}
