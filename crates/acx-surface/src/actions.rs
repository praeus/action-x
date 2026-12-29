//! Actions: functions with described parameters, segmented by namespace, with
//! listing and full-text search.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::docs::{default_limit, DEFAULT_PAGE_SIZE};
use crate::{AllowedActions, Page, Result, SortDirection};

/// What an action does and the parameters it takes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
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
    /// Whether the action only looks things up: it changes, sends and deletes
    /// nothing. The assistant may run such an action without asking the user first.
    #[serde(default)]
    pub read_only: bool,
    /// When the action was created, in Unix time in milliseconds, as given by
    /// whoever supplies it. This is not when it was registered, which happens on
    /// every start.
    #[serde(default)]
    pub created_at: Option<i64>,
}

impl ActionSpec {
    /// A spec with no phrases, result or creation time.
    pub fn new(description: impl Into<String>, input_schema: Value) -> Self {
        Self {
            description: description.into(),
            phrases: Vec::new(),
            input_schema,
            output_schema: None,
            read_only: false,
            created_at: None,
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

    /// Say that the action only looks things up: see [`ActionSpec::read_only`].
    pub fn read_only(mut self) -> Self {
        self.read_only = true;
        self
    }

    /// Set the creation time, in Unix time in milliseconds.
    pub fn created_at(mut self, created_at: i64) -> Self {
        self.created_at = Some(created_at);
        self
    }
}

/// An action as callers see it. It has no config: see
/// [`ActionManager::get_config`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct Action {
    /// The namespace the action belongs to. It is also the one whose documents
    /// the action will be able to use, besides the global ones.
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
    /// An action with an empty config.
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
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum MatchWords {
    /// All of them, the last one as a prefix, as in document search. Suits a
    /// search box.
    #[default]
    All,
    /// At least one, as a whole word or another form of it (`emails` finds `email`;
    /// English only). Better matches rank higher. Suits spoken sentences, which hold
    /// words that no action mentions.
    Any,
}

/// What to order actions by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ActionSortKey {
    Namespace,
    Name,
    /// Creation time. Actions without one come last in either direction.
    CreatedAt,
    /// Search relevance, best first when ascending. Only valid for search.
    Rank,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct ActionSort {
    pub key: ActionSortKey,
    #[serde(default)]
    pub direction: SortDirection,
}

/// Filtering, sorting and pagination shared by [`ActionManager::list`] and
/// [`ActionManager::search`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActionQuery {
    /// Only actions of this namespace. `None`, the default, covers all.
    #[serde(default)]
    pub namespace: Option<String>,
    /// Only actions this list allows. `None`, the default, covers all.
    #[serde(default)]
    pub allowed: Option<AllowedActions>,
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
            namespace: None,
            allowed: None,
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

    pub fn namespace(mut self, namespace: impl Into<String>) -> Self {
        self.namespace = Some(namespace.into());
        self
    }

    pub fn allowed(mut self, allowed: AllowedActions) -> Self {
        self.allowed = Some(allowed);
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
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct ActionHit {
    pub action: Action,
    /// FTS5 bm25 score: lower is more relevant.
    pub rank: f64,
}

/// The registry of actions: their schemas, metadata and config. It does not run
/// them.
///
/// An action is identified by its namespace and name, which follow the rules of
/// [`DocManager`](crate::DocManager). The namespace may not be `global`. Unlike
/// documents, actions are not hidden by namespace: any action can be found from
/// anywhere, and this registry does not check who is asking. What a plugin may
/// see is up to [`PluginManager`](crate::PluginManager).
///
/// Schemas belong to their action and are unrelated to the named schemas of
/// documents. They must be self-contained: a `$ref` can only point inside the
/// same schema. Registering an action with a bad one fails with
/// `InvalidSchema`.
///
/// Once registered, an action does not change.
#[async_trait]
pub trait ActionManager: Send + Sync {
    /// Register a set of actions: all of them, or none if any is invalid or
    /// its namespace already has the name.
    async fn add(&self, actions: Vec<ActionDef>) -> Result<()>;
    /// The schemas and metadata of an action, without its config.
    async fn get(&self, namespace: &str, name: &str) -> Result<Option<Action>>;
    /// The config of an action; `None` if there is no such action.
    async fn get_config(&self, namespace: &str, name: &str) -> Result<Option<Value>>;
    /// The actions of every namespace, narrowed by [`ActionQuery::namespace`] and
    /// [`ActionQuery::allowed`].
    async fn list(&self, query: &ActionQuery) -> Result<Page<Action>>;
    /// Full-text search over the names, descriptions and phrases of the actions
    /// that [`ActionManager::list`] would cover. Matches in phrases count most,
    /// then names.
    async fn search(&self, text: &str, query: &ActionQuery) -> Result<Page<ActionHit>>;
}
