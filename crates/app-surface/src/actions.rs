//! Actions: functions with described parameters, segmented by namespace, with
//! listing and full-text search.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::docs::{default_limit, DEFAULT_PAGE_SIZE};
use crate::{ListScope, Page, Result, Scope, SortDirection};

/// What an action does and the parameters it takes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActionSpec {
    /// What the action does. May not be blank.
    pub description: String,
    /// Sample wordings that ask for the action, such as "send an email".
    #[serde(default)]
    pub phrases: Vec<String>,
    /// JSON Schema of the parameters. Its `type` must be `object`, so that
    /// every parameter has a name.
    pub input_schema: Value,
    /// JSON Schema of the result, or `None` if the action returns nothing.
    #[serde(default)]
    pub output_schema: Option<Value>,
}

impl ActionSpec {
    /// A spec with no phrases and no result.
    pub fn new(description: impl Into<String>, input_schema: Value) -> Self {
        Self {
            description: description.into(),
            phrases: Vec::new(),
            input_schema,
            output_schema: None,
        }
    }

    pub fn phrase(mut self, phrase: impl Into<String>) -> Self {
        self.phrases.push(phrase.into());
        self
    }

    pub fn output(mut self, schema: Value) -> Self {
        self.output_schema = Some(schema);
        self
    }
}

/// An action as callers see it. It has no config: see
/// [`ActionManager::get_config`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Action {
    /// The namespace holding the action; `global` for a global action.
    pub namespace: String,
    /// Unique within the namespace.
    pub name: String,
    #[serde(flatten)]
    pub spec: ActionSpec,
}

/// An action together with its config, to be registered with
/// [`ActionManager::add`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActionDef {
    #[serde(flatten)]
    pub action: Action,
    /// Internal to the action. Must be a JSON object.
    #[serde(default = "empty_config")]
    pub config: Value,
}

fn empty_config() -> Value {
    json!({})
}

impl ActionDef {
    /// An action with an empty config. For a global action the namespace is
    /// [`GLOBAL_NAMESPACE`](crate::GLOBAL_NAMESPACE).
    pub fn new(namespace: impl Into<String>, name: impl Into<String>, spec: ActionSpec) -> Self {
        Self {
            action: Action {
                namespace: namespace.into(),
                name: name.into(),
                spec,
            },
            config: empty_config(),
        }
    }

    pub fn config(mut self, config: Value) -> Self {
        self.config = config;
        self
    }
}

/// Which words of a search an action must contain.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchWords {
    /// All of them, the last one as a prefix, as in document search. Suits a
    /// search box.
    #[default]
    All,
    /// At least one, as a whole word. Better matches rank higher. Suits spoken
    /// sentences, which hold words that no action mentions.
    Any,
}

/// What to order actions by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionSortKey {
    Namespace,
    Name,
    /// Search relevance, best first when ascending. Only valid for search.
    Rank,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionSort {
    pub key: ActionSortKey,
    #[serde(default)]
    pub direction: SortDirection,
}

/// Scope, sorting and pagination shared by [`ActionManager::list`] and
/// [`ActionManager::search`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActionQuery {
    /// The caller's namespace, the global one, or both (the default).
    #[serde(default)]
    pub scope: ListScope,
    /// Which words must match. `match` in JSON. Ignored by listing.
    #[serde(default, rename = "match")]
    pub match_words: MatchWords,
    /// Applied in order. Ties are always broken by name and then namespace, so
    /// pages are stable. Defaults to name for listing and rank for search.
    #[serde(default)]
    pub sort: Vec<ActionSort>,
    /// Page size, at most [`MAX_PAGE_SIZE`](crate::docs::MAX_PAGE_SIZE).
    #[serde(default = "default_limit")]
    pub limit: u32,
    #[serde(default)]
    pub offset: u64,
}

impl Default for ActionQuery {
    fn default() -> Self {
        Self {
            scope: ListScope::default(),
            match_words: MatchWords::default(),
            sort: Vec::new(),
            limit: DEFAULT_PAGE_SIZE,
            offset: 0,
        }
    }
}

impl ActionQuery {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn scope(mut self, scope: ListScope) -> Self {
        self.scope = scope;
        self
    }

    pub fn match_words(mut self, match_words: MatchWords) -> Self {
        self.match_words = match_words;
        self
    }

    pub fn sort(mut self, key: ActionSortKey, direction: SortDirection) -> Self {
        self.sort.push(ActionSort { key, direction });
        self
    }

    pub fn page(mut self, offset: u64, limit: u32) -> Self {
        self.offset = offset;
        self.limit = limit;
        self
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActionHit {
    pub action: Action,
    /// FTS5 bm25 score: lower is more relevant.
    pub rank: f64,
}

/// The registry of actions: their schemas, metadata and config. It does not run
/// them.
///
/// Namespaces and names follow the rules of [`DocManager`](crate::DocManager).
/// Every operation except [`ActionManager::add`] takes the namespace of the
/// caller, which may not be `global`, and a scope that chooses between that
/// namespace and the global one.
///
/// Schemas belong to their action and are unrelated to the named schemas of
/// documents. They must be self-contained: a `$ref` can only point inside the
/// same schema. Adding or setting an action with a bad one fails with
/// `InvalidSchema`.
#[async_trait]
pub trait ActionManager: Send + Sync {
    /// Register a set of actions: all of them, or none if any is invalid or
    /// already exists. For trusted code, not for callers with a namespace: each
    /// action names its own, which may be `global`.
    async fn add(&self, actions: Vec<ActionDef>) -> Result<()>;
    /// Register one action. Fails with `AlreadyExists` if the name is taken in
    /// the namespace `scope` selects.
    async fn create(
        &self,
        namespace: &str,
        scope: Scope,
        name: &str,
        spec: ActionSpec,
        config: Value,
    ) -> Result<Action>;
    /// The schemas and metadata of an action, without its config.
    async fn get(&self, namespace: &str, scope: Scope, name: &str) -> Result<Option<Action>>;
    /// Replace the schemas and metadata of an action, keeping its config. Fails
    /// with `NotFound` if absent.
    async fn set(
        &self,
        namespace: &str,
        scope: Scope,
        name: &str,
        spec: ActionSpec,
    ) -> Result<Action>;
    /// The config of an action; `None` if there is no such action.
    async fn get_config(&self, namespace: &str, scope: Scope, name: &str) -> Result<Option<Value>>;
    /// Replace the config of an action, which must be a JSON object. Fails with
    /// `NotFound` if absent.
    async fn set_config(
        &self,
        namespace: &str,
        scope: Scope,
        name: &str,
        config: Value,
    ) -> Result<()>;
    /// The actions that `query.scope` covers for a caller in `namespace`.
    async fn list(&self, namespace: &str, query: &ActionQuery) -> Result<Page<Action>>;
    /// Full-text search over the names, descriptions and phrases of the actions
    /// that `query.scope` covers for a caller in `namespace`. Matches in phrases
    /// count most, then names.
    async fn search(
        &self,
        namespace: &str,
        text: &str,
        query: &ActionQuery,
    ) -> Result<Page<ActionHit>>;
}
