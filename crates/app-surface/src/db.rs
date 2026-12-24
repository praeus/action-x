//! JSON entity store with schema validation, listing and full-text search.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{EntityName, Result};

/// A stored document.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entity {
    /// The entity's key: `name`, `namespace::name`, `outer::inner::name`...
    pub name: EntityName,
    /// Name of the schema in the `schema` table that `contents` must satisfy,
    /// or `None` for a schemaless entity.
    pub schema: Option<String>,
    pub contents: Value,
    /// Unix time in milliseconds.
    pub created_at: i64,
    /// Unix time in milliseconds.
    pub updated_at: i64,
}

/// How to compare a field in a [`FieldFilter`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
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

/// Restrict a listing or search to entities whose field at `path` matches.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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
#[serde(rename_all = "snake_case")]
pub enum SortKey {
    /// The full name (`namespace::name`), as text.
    Name,
    CreatedAt,
    UpdatedAt,
    /// A field of the document, by path (see [`FieldFilter::path`]).
    Field(String),
    /// Search relevance, best first when ascending. Only valid for search.
    Rank,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortDirection {
    #[default]
    Asc,
    Desc,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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

fn default_limit() -> u32 {
    DEFAULT_PAGE_SIZE
}

/// Filtering, sorting and pagination shared by [`DBManager::list`] and
/// [`DBManager::search`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ListQuery {
    /// Only entities directly in this namespace (`outer::inner`; `""` is the
    /// root). With `nested`, also those in namespaces inside it.
    #[serde(default)]
    pub namespace: Option<String>,
    /// See `namespace`.
    #[serde(default)]
    pub nested: bool,
    /// Only entities of this schema.
    #[serde(default)]
    pub schema: Option<String>,
    /// All filters must match.
    #[serde(default)]
    pub filters: Vec<FieldFilter>,
    /// Applied in order. Ties are always broken by name, so pages are stable.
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
            namespace: None,
            nested: false,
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

    /// Only entities directly in `namespace`.
    pub fn namespace(mut self, namespace: impl Into<String>) -> Self {
        self.namespace = Some(namespace.into());
        self.nested = false;
        self
    }

    /// Only entities in `namespace` or any namespace nested inside it.
    pub fn within(mut self, namespace: impl Into<String>) -> Self {
        self.namespace = Some(namespace.into());
        self.nested = true;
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
pub struct SearchHit {
    pub entity: Entity,
    /// FTS5 bm25 score: lower is more relevant.
    pub rank: f64,
    /// Matching text with hits wrapped in `[` `]`.
    pub snippet: String,
}

/// Entities, their schemas, and search.
///
/// Field paths are JSON Pointers (`/a/b/0`) or the dotted shorthand (`a.b.0`);
/// the empty path means the whole document.
#[async_trait]
pub trait DBManager: Send + Sync {
    // ----- schemas -------------------------------------------------------

    /// Create or replace a named JSON Schema. Fails with `InvalidSchema` if it
    /// is not a valid schema. Entities stored earlier are not re-checked: use
    /// [`DBManager::verify`] for that.
    async fn put_schema(&self, name: &str, schema: Value) -> Result<()>;
    async fn get_schema(&self, name: &str) -> Result<Option<Value>>;
    /// Remove a schema. Fails while entities still use it.
    async fn delete_schema(&self, name: &str) -> Result<bool>;
    async fn list_schemas(&self) -> Result<Vec<String>>;
    /// Check a document against a named schema without storing anything.
    async fn validate(&self, schema: &str, contents: &Value) -> Result<()>;
    /// Re-check a stored entity against its schema (schemas can change).
    async fn verify(&self, name: &str) -> Result<()>;

    // ----- entities ------------------------------------------------------
    //
    // Entities are addressed by name: `name`, `namespace::name`,
    // `outer::inner::name`. A malformed name fails with `InvalidName`.

    /// Store a new entity. Fails with `AlreadyExists` if the name is taken.
    async fn create(&self, name: &str, schema: Option<&str>, contents: Value) -> Result<Entity>;
    /// Store a new entity under a generated (UUID) name in `namespace`
    /// (`None` or `""` for the root).
    async fn create_in(
        &self,
        namespace: Option<&str>,
        schema: Option<&str>,
        contents: Value,
    ) -> Result<Entity>;
    async fn get(&self, name: &str) -> Result<Option<Entity>>;
    /// The document alone; `None` if there is no such entity.
    async fn get_contents(&self, name: &str) -> Result<Option<Value>>;
    /// Replace the whole document. Fails with `NotFound` if absent.
    async fn set_contents(&self, name: &str, contents: Value) -> Result<Entity>;
    /// One field of the document. `NotFound` if the entity is absent, `None` if
    /// the field is.
    async fn get_field(&self, name: &str, path: &str) -> Result<Option<Value>>;
    /// Set one field, creating intermediate objects as needed. For arrays the
    /// last segment may be an existing index, the length, or `-` to append.
    async fn set_field(&self, name: &str, path: &str, value: Value) -> Result<Entity>;
    /// Remove one field. Returns the entity unchanged if the field is absent.
    async fn remove_field(&self, name: &str, path: &str) -> Result<Entity>;
    /// Create the entity from `patch` if absent, else apply `patch` to it as a
    /// JSON Merge Patch (RFC 7396: objects merge recursively, `null` deletes a
    /// key, anything else replaces). `schema` of `None` keeps the entity's
    /// current schema.
    async fn merge_upsert(&self, name: &str, schema: Option<&str>, patch: Value)
        -> Result<Entity>;
    async fn exists(&self, name: &str) -> Result<bool>;
    async fn delete(&self, name: &str) -> Result<bool>;

    // ----- queries -------------------------------------------------------

    async fn list(&self, query: &ListQuery) -> Result<Page<Entity>>;
    /// Full-text search over every string value in the documents (FTS5).
    /// Each whitespace separated word must appear; the last one matches as a
    /// prefix, so it works for search-as-you-type.
    async fn search(&self, text: &str, query: &ListQuery) -> Result<Page<SearchHit>>;
}
