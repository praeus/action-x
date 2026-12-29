//! JSON document store with namespaces, schema validation, listing and full-text search.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Result;

/// A stored document.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct Document {
    /// The namespace holding the document; `global` for a global document.
    pub namespace: String,
    /// Unique within the namespace.
    pub name: String,
    /// Name of the schema in the `schema` table that `contents` must satisfy,
    /// or `None` for a schemaless document.
    pub schema: Option<String>,
    pub contents: Value,
    /// Unix time in milliseconds.
    pub created_at: i64,
    /// Unix time in milliseconds.
    pub updated_at: i64,
}

/// Where an operation on a single document looks for it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// The caller's own namespace.
    #[default]
    Namespace,
    /// The global namespace, shared by all callers.
    Global,
}

/// Which documents a listing or search covers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ListScope {
    /// Only the caller's own namespace.
    Namespace,
    /// Only the global namespace.
    Global,
    /// The caller's namespace and the global one. A name used in both gives
    /// two results.
    #[default]
    Both,
    /// Every namespace. Not for plugins, which see only their own documents and the
    /// global ones.
    All,
}

/// How to compare a field in a [`FieldFilter`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum FilterOp {
    Eq,
    Ne,
    Lt,
    Lte,
    Gt,
    Gte,
    /// Case-insensitive substring match on the field's text.
    Contains,
    /// Case-insensitive prefix match on the field's text.
    StartsWith,
    /// The field is present (and not JSON `null`). `value` is ignored.
    Exists,
}

/// Restrict a listing or search to documents whose field at `path` matches.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct FieldFilter {
    /// Field path: a JSON Pointer (`/address/city`, `/tags/0`) or the dotted
    /// shorthand (`address.city`, `tags.0`). Numeric segments index arrays.
    pub path: String,
    pub op: FilterOp,
    #[serde(default)]
    pub value: Value,
}

impl FieldFilter {
    pub fn new(path: impl Into<String>, op: FilterOp, value: impl Into<Value>) -> Self {
        Self {
            path: path.into(),
            op,
            value: value.into(),
        }
    }
}

/// What to order results by.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum SortKey {
    Namespace,
    Name,
    CreatedAt,
    UpdatedAt,
    /// A field of the document, by path (see [`FieldFilter::path`]).
    Field(String),
    /// Search relevance, best first when ascending. Only valid for search.
    Rank,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum SortDirection {
    #[default]
    Asc,
    Desc,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct Sort {
    pub key: SortKey,
    #[serde(default)]
    pub direction: SortDirection,
}

impl Sort {
    pub fn asc(key: SortKey) -> Self {
        Self {
            key,
            direction: SortDirection::Asc,
        }
    }

    pub fn desc(key: SortKey) -> Self {
        Self {
            key,
            direction: SortDirection::Desc,
        }
    }
}

pub const DEFAULT_PAGE_SIZE: u32 = 50;
pub const MAX_PAGE_SIZE: u32 = 1000;

pub(crate) fn default_limit() -> u32 {
    DEFAULT_PAGE_SIZE
}

/// Filtering, sorting and pagination shared by [`DocManager::list`] and
/// [`DocManager::search`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct ListQuery {
    /// The caller's namespace, the global one, both (the default), or every one.
    #[serde(default)]
    pub scope: ListScope,
    /// Only documents of this schema.
    #[serde(default)]
    pub schema: Option<String>,
    /// All filters must match.
    #[serde(default)]
    pub filters: Vec<FieldFilter>,
    /// Applied in order. Ties are always broken by name and then namespace, so
    /// pages are stable.
    /// Defaults to name for listing and rank for search.
    #[serde(default)]
    pub sort: Vec<Sort>,
    /// Page size, at most [`MAX_PAGE_SIZE`].
    #[serde(default = "default_limit")]
    pub limit: u32,
    #[serde(default)]
    pub offset: u64,
}

impl Default for ListQuery {
    fn default() -> Self {
        Self {
            scope: ListScope::default(),
            schema: None,
            filters: Vec::new(),
            sort: Vec::new(),
            limit: DEFAULT_PAGE_SIZE,
            offset: 0,
        }
    }
}

impl ListQuery {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn scope(mut self, scope: ListScope) -> Self {
        self.scope = scope;
        self
    }

    pub fn schema(mut self, schema: impl Into<String>) -> Self {
        self.schema = Some(schema.into());
        self
    }

    pub fn filter(mut self, filter: FieldFilter) -> Self {
        self.filters.push(filter);
        self
    }

    pub fn sort(mut self, sort: Sort) -> Self {
        self.sort.push(sort);
        self
    }

    pub fn page(mut self, offset: u64, limit: u32) -> Self {
        self.offset = offset;
        self.limit = limit;
        self
    }
}

/// One page of results.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct Page<T> {
    pub items: Vec<T>,
    /// Number of matches across all pages.
    pub total: u64,
    pub offset: u64,
    pub limit: u32,
}

impl<T> Page<T> {
    pub fn has_more(&self) -> bool {
        self.offset + (self.items.len() as u64) < self.total
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct SearchHit {
    pub document: Document,
    /// FTS5 bm25 score: lower is more relevant.
    pub rank: f64,
    /// Matching text with hits wrapped in `[` `]`.
    pub snippet: String,
}

/// Documents, their schemas, and search.
///
/// Every operation on documents takes the namespace of the caller. A [`Scope`]
/// says whether a single document is in that namespace or in the global one,
/// which all callers share; there is no fallback from one to the other.
/// [`DocManager::list`] and [`DocManager::search`] cover either or both, as
/// [`ListQuery::scope`] says, or every namespace with [`ListScope::All`]. It is up to
/// whoever calls this for a plugin to refuse that one.
///
/// Namespaces and names may hold only ASCII letters, digits, `-` and `_`. The
/// namespace [`GLOBAL_NAMESPACE`](crate::GLOBAL_NAMESPACE) (`"global"`) is
/// reserved and cannot be passed as the caller's. Anything else fails with
/// `InvalidName`. The same name can be used in several namespaces.
///
/// Schemas are not namespaced.
///
/// Field paths are JSON Pointers (`/a/b/0`) or the dotted shorthand (`a.b.0`);
/// the empty path means the whole document.
#[async_trait]
pub trait DocManager: Send + Sync {
    // ----- schemas -------------------------------------------------------

    /// Create or replace a named JSON Schema. Fails with `InvalidSchema` if it
    /// is not a valid schema. Documents stored earlier are not re-checked: use
    /// [`DocManager::verify`] for that.
    async fn put_schema(&self, name: &str, schema: Value) -> Result<()>;
    async fn get_schema(&self, name: &str) -> Result<Option<Value>>;
    /// Remove a schema. Fails while documents still use it.
    async fn delete_schema(&self, name: &str) -> Result<bool>;
    async fn list_schemas(&self) -> Result<Vec<String>>;
    /// Check contents against a named schema without storing anything.
    async fn validate(&self, schema: &str, contents: &Value) -> Result<()>;
    /// Re-check a stored document against its schema (schemas can change).
    async fn verify(&self, namespace: &str, scope: Scope, name: &str) -> Result<()>;

    // ----- documents -----------------------------------------------------

    /// Store a new document. Fails with `AlreadyExists` if the name is taken
    /// in the namespace `scope` selects.
    async fn create(
        &self,
        namespace: &str,
        scope: Scope,
        name: &str,
        schema: Option<&str>,
        contents: Value,
    ) -> Result<Document>;
    /// Store a new document under a generated (UUID) name.
    async fn create_in(
        &self,
        namespace: &str,
        scope: Scope,
        schema: Option<&str>,
        contents: Value,
    ) -> Result<Document>;
    async fn get(&self, namespace: &str, scope: Scope, name: &str) -> Result<Option<Document>>;
    /// The contents alone; `None` if there is no such document.
    async fn get_contents(
        &self,
        namespace: &str,
        scope: Scope,
        name: &str,
    ) -> Result<Option<Value>>;
    /// Replace the whole contents. Fails with `NotFound` if absent.
    async fn set_contents(
        &self,
        namespace: &str,
        scope: Scope,
        name: &str,
        contents: Value,
    ) -> Result<Document>;
    /// One field of the contents. `NotFound` if the document is absent, `None`
    /// if the field is.
    async fn get_field(
        &self,
        namespace: &str,
        scope: Scope,
        name: &str,
        path: &str,
    ) -> Result<Option<Value>>;
    /// Set one field, creating intermediate objects as needed. For arrays the
    /// last segment may be an existing index, the length, or `-` to append.
    async fn set_field(
        &self,
        namespace: &str,
        scope: Scope,
        name: &str,
        path: &str,
        value: Value,
    ) -> Result<Document>;
    /// Remove one field. Returns the document unchanged if the field is absent.
    async fn remove_field(
        &self,
        namespace: &str,
        scope: Scope,
        name: &str,
        path: &str,
    ) -> Result<Document>;
    /// Create the document from `patch` if absent, else apply `patch` to it as
    /// a JSON Merge Patch (RFC 7396: objects merge recursively, `null` deletes
    /// a key, anything else replaces). `schema` of `None` keeps the document's
    /// current schema.
    async fn merge_upsert(
        &self,
        namespace: &str,
        scope: Scope,
        name: &str,
        schema: Option<&str>,
        patch: Value,
    ) -> Result<Document>;
    async fn exists(&self, namespace: &str, scope: Scope, name: &str) -> Result<bool>;
    async fn delete(&self, namespace: &str, scope: Scope, name: &str) -> Result<bool>;

    // ----- queries -------------------------------------------------------

    /// The documents that `query.scope` covers for a caller in `namespace`.
    async fn list(&self, namespace: &str, query: &ListQuery) -> Result<Page<Document>>;
    /// Full-text search (FTS5) over every string value in the documents that
    /// `query.scope` covers for a caller in `namespace`. Each whitespace
    /// separated word must appear; the last one matches as a prefix, so it
    /// works for search-as-you-type.
    async fn search(
        &self,
        namespace: &str,
        text: &str,
        query: &ListQuery,
    ) -> Result<Page<SearchHit>>;
}
