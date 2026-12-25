//! [`DocManager`] on a local libSQL (SQLite) database.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use libsql::{params, Connection, Database, Row, TransactionBehavior, Value as SqlValue};
use serde_json::Value;
use tokio::sync::Mutex;

use super::{
    path, DocManager, Document, FilterOp, ListQuery, ListScope, Page, Scope, SearchHit,
    SortDirection, SortKey, MAX_PAGE_SIZE,
};
use crate::name::{validate_name, validate_namespace, GLOBAL_NAMESPACE};
use crate::{Error, Result};

const MIGRATION: &str = r#"
CREATE TABLE IF NOT EXISTS schema (
    name       TEXT PRIMARY KEY NOT NULL,
    schema     TEXT NOT NULL CHECK (json_valid(schema)),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

-- `id` is the key of the full-text index. It must be an explicit INTEGER
-- PRIMARY KEY: SQLite may renumber implicit rowids on VACUUM.
CREATE TABLE IF NOT EXISTS document (
    id         INTEGER PRIMARY KEY,
    namespace  TEXT NOT NULL CHECK (namespace <> '' AND namespace NOT GLOB '*[^A-Za-z0-9_-]*'),
    name       TEXT NOT NULL CHECK (name <> '' AND name NOT GLOB '*[^A-Za-z0-9_-]*'),
    schema     TEXT REFERENCES schema(name) ON UPDATE CASCADE ON DELETE RESTRICT,
    contents   TEXT NOT NULL CHECK (json_valid(contents)),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    UNIQUE (namespace, name)
);
CREATE INDEX IF NOT EXISTS document_schema_idx ON document(schema);

-- Full-text index over every string value in a document's contents, kept in
-- step with `document` by the triggers below. Its rowid is the document's id.
CREATE VIRTUAL TABLE IF NOT EXISTS document_fts USING fts5(
    text,
    tokenize = 'unicode61 remove_diacritics 2'
);

CREATE TRIGGER IF NOT EXISTS document_fts_insert AFTER INSERT ON document BEGIN
    INSERT INTO document_fts(rowid, text)
    SELECT new.id, coalesce(group_concat(value, ' '), '')
    FROM json_tree(new.contents) WHERE type = 'text';
END;

CREATE TRIGGER IF NOT EXISTS document_fts_update AFTER UPDATE OF contents ON document BEGIN
    DELETE FROM document_fts WHERE rowid = old.id;
    INSERT INTO document_fts(rowid, text)
    SELECT new.id, coalesce(group_concat(value, ' '), '')
    FROM json_tree(new.contents) WHERE type = 'text';
END;

CREATE TRIGGER IF NOT EXISTS document_fts_delete AFTER DELETE ON document BEGIN
    DELETE FROM document_fts WHERE rowid = old.id;
END;
"#;

const DOCUMENT_COLUMNS: &str =
    "d.namespace, d.name, d.schema, d.contents, d.created_at, d.updated_at";

/// Local libSQL-backed [`DocManager`].
///
/// Statements run on one connection behind an async mutex, so every method is
/// atomic with respect to the others. Read-modify-write methods (`set_field`,
/// `merge_upsert`, ...) also run inside an immediate transaction, which keeps
/// them atomic against other processes using the same file.
pub struct LocalDocManager {
    conn: Mutex<Connection>,
    validators: RwLock<HashMap<String, Arc<jsonschema::Validator>>>,
    // Keeps the database open for the connection's lifetime.
    _db: Database,
}

impl LocalDocManager {
    /// Open (or create) a database file and bring its tables up to date.
    pub async fn open(path: impl AsRef<Path>) -> Result<Self> {
        if let Some(parent) = path.as_ref().parent() {
            if !parent.as_os_str().is_empty() {
                tokio::fs::create_dir_all(parent).await?;
            }
        }
        let db = libsql::Builder::new_local(path.as_ref()).build().await?;
        Self::init(db, true).await
    }

    /// A private, throwaway in-memory database. Handy for tests.
    pub async fn open_in_memory() -> Result<Self> {
        let db = libsql::Builder::new_local(":memory:").build().await?;
        Self::init(db, false).await
    }

    async fn init(db: Database, wal: bool) -> Result<Self> {
        let conn = db.connect()?;
        // PRAGMAs that report a value return a row, so go through query().
        if wal {
            conn.query("PRAGMA journal_mode = WAL", ()).await?;
        }
        conn.query("PRAGMA busy_timeout = 5000", ()).await?;
        conn.execute("PRAGMA foreign_keys = ON", ()).await?;
        conn.execute_batch(MIGRATION).await?;
        Ok(Self {
            conn: Mutex::new(conn),
            validators: RwLock::new(HashMap::new()),
            _db: db,
        })
    }

    /// The compiled validator for `name`, from cache or the `schema` table.
    async fn validator(&self, conn: &Connection, name: &str) -> Result<Arc<jsonschema::Validator>> {
        if let Some(v) = self.validators.read().unwrap().get(name) {
            return Ok(v.clone());
        }
        let schema = load_schema(conn, name)
            .await?
            .ok_or_else(|| Error::SchemaNotFound(name.to_owned()))?;
        let validator = Arc::new(compile(&schema)?);
        self.validators
            .write()
            .unwrap()
            .insert(name.to_owned(), validator.clone());
        Ok(validator)
    }

    async fn check(&self, conn: &Connection, schema: Option<&str>, contents: &Value) -> Result<()> {
        match schema {
            Some(name) => validate_with(&*self.validator(conn, name).await?, contents),
            None => Ok(()),
        }
    }

    async fn insert(
        &self,
        conn: &Connection,
        namespace: &str,
        name: &str,
        schema: Option<&str>,
        contents: Value,
    ) -> Result<Document> {
        self.check(conn, schema, &contents).await?;
        let now = now_ms();
        let text = serde_json::to_string(&contents)?;
        let result = conn
            .execute(
                "INSERT INTO document (namespace, name, schema, contents, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
                params![namespace, name, schema, text, now],
            )
            .await;
        match result {
            Ok(_) => Ok(Document {
                namespace: namespace.to_owned(),
                name: name.to_owned(),
                schema: schema.map(str::to_owned),
                contents,
                created_at: now,
                updated_at: now,
            }),
            Err(e) if is_constraint(&e, "UNIQUE") || is_constraint(&e, "PRIMARY KEY") => {
                Err(Error::AlreadyExists(key(namespace, name)))
            }
            Err(e) if is_constraint(&e, "FOREIGN KEY") => {
                Err(Error::SchemaNotFound(schema.unwrap_or_default().to_owned()))
            }
            Err(e) => Err(e.into()),
        }
    }

    /// Validate and write new contents (and possibly schema) for an
    /// existing document.
    async fn update(&self, conn: &Connection, mut document: Document) -> Result<Document> {
        self.check(conn, document.schema.as_deref(), &document.contents)
            .await?;
        document.updated_at = now_ms().max(document.updated_at);
        let changed = conn
            .execute(
                "UPDATE document SET schema = ?3, contents = ?4, updated_at = ?5
                 WHERE namespace = ?1 AND name = ?2",
                params![
                    document.namespace.as_str(),
                    document.name.as_str(),
                    document.schema.as_deref(),
                    serde_json::to_string(&document.contents)?,
                    document.updated_at
                ],
            )
            .await?;
        if changed == 0 {
            return Err(Error::NotFound(key(&document.namespace, &document.name)));
        }
        Ok(document)
    }

    /// Run a read-modify-write on one document inside an immediate transaction.
    async fn modify<F>(&self, namespace: &str, scope: Scope, name: &str, f: F) -> Result<Document>
    where
        F: FnOnce(&mut Document) -> Result<bool> + Send,
    {
        let namespace = resolve(namespace, scope)?;
        validate_name(name)?;
        let conn = self.conn.lock().await;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        let mut document = fetch(&tx, namespace, name)
            .await?
            .ok_or_else(|| Error::NotFound(key(namespace, name)))?;
        let document = if f(&mut document)? {
            self.update(&tx, document).await?
        } else {
            document
        };
        tx.commit().await?;
        Ok(document)
    }
}

#[async_trait]
impl DocManager for LocalDocManager {
    async fn put_schema(&self, name: &str, schema: Value) -> Result<()> {
        if name.is_empty() {
            return Err(Error::InvalidArgument("schema name is empty".into()));
        }
        let validator = Arc::new(compile(&schema)?);
        let now = now_ms();
        let conn = self.conn.lock().await;
        conn.execute(
            "INSERT INTO schema (name, schema, created_at, updated_at) VALUES (?1, ?2, ?3, ?3)
             ON CONFLICT(name) DO UPDATE SET schema = excluded.schema, updated_at = excluded.updated_at",
            params![name, serde_json::to_string(&schema)?, now],
        )
        .await?;
        self.validators
            .write()
            .unwrap()
            .insert(name.to_owned(), validator);
        Ok(())
    }

    async fn get_schema(&self, name: &str) -> Result<Option<Value>> {
        let conn = self.conn.lock().await;
        load_schema(&conn, name).await
    }

    async fn delete_schema(&self, name: &str) -> Result<bool> {
        let conn = self.conn.lock().await;
        let deleted = conn
            .execute("DELETE FROM schema WHERE name = ?1", [name])
            .await
            .map_err(|e| {
                if is_constraint(&e, "FOREIGN KEY") {
                    Error::InvalidArgument(format!("schema `{name}` is still used by documents"))
                } else {
                    e.into()
                }
            })?;
        self.validators.write().unwrap().remove(name);
        Ok(deleted > 0)
    }

    async fn list_schemas(&self) -> Result<Vec<String>> {
        let conn = self.conn.lock().await;
        let mut rows = conn
            .query("SELECT name FROM schema ORDER BY name", ())
            .await?;
        let mut names = Vec::new();
        while let Some(row) = rows.next().await? {
            names.push(row.get::<String>(0)?);
        }
        Ok(names)
    }

    async fn validate(&self, schema: &str, contents: &Value) -> Result<()> {
        let conn = self.conn.lock().await;
        self.check(&conn, Some(schema), contents).await
    }

    async fn verify(&self, namespace: &str, scope: Scope, name: &str) -> Result<()> {
        let namespace = resolve(namespace, scope)?;
        validate_name(name)?;
        let conn = self.conn.lock().await;
        let document = fetch(&conn, namespace, name)
            .await?
            .ok_or_else(|| Error::NotFound(key(namespace, name)))?;
        self.check(&conn, document.schema.as_deref(), &document.contents)
            .await
    }

    async fn create(
        &self,
        namespace: &str,
        scope: Scope,
        name: &str,
        schema: Option<&str>,
        contents: Value,
    ) -> Result<Document> {
        let namespace = resolve(namespace, scope)?;
        validate_name(name)?;
        let conn = self.conn.lock().await;
        self.insert(&conn, namespace, name, schema, contents).await
    }

    async fn create_in(
        &self,
        namespace: &str,
        scope: Scope,
        schema: Option<&str>,
        contents: Value,
    ) -> Result<Document> {
        let namespace = resolve(namespace, scope)?;
        let name = &uuid::Uuid::new_v4().to_string();
        let conn = self.conn.lock().await;
        self.insert(&conn, namespace, name, schema, contents).await
    }

    async fn get(&self, namespace: &str, scope: Scope, name: &str) -> Result<Option<Document>> {
        let namespace = resolve(namespace, scope)?;
        validate_name(name)?;
        let conn = self.conn.lock().await;
        fetch(&conn, namespace, name).await
    }

    async fn get_contents(
        &self,
        namespace: &str,
        scope: Scope,
        name: &str,
    ) -> Result<Option<Value>> {
        Ok(self.get(namespace, scope, name).await?.map(|d| d.contents))
    }

    async fn set_contents(
        &self,
        namespace: &str,
        scope: Scope,
        name: &str,
        contents: Value,
    ) -> Result<Document> {
        self.modify(namespace, scope, name, |document| {
            document.contents = contents;
            Ok(true)
        })
        .await
    }

    async fn get_field(
        &self,
        namespace: &str,
        scope: Scope,
        name: &str,
        field: &str,
    ) -> Result<Option<Value>> {
        let segments = path::parse(field)?;
        let Some(document) = self.get(namespace, scope, name).await? else {
            return Err(Error::NotFound(key(resolve(namespace, scope)?, name)));
        };
        Ok(path::get(&document.contents, &segments).cloned())
    }

    async fn set_field(
        &self,
        namespace: &str,
        scope: Scope,
        name: &str,
        field: &str,
        value: Value,
    ) -> Result<Document> {
        let segments = path::parse(field)?;
        self.modify(namespace, scope, name, |document| {
            path::set(&mut document.contents, &segments, value, field)?;
            Ok(true)
        })
        .await
    }

    async fn remove_field(
        &self,
        namespace: &str,
        scope: Scope,
        name: &str,
        field: &str,
    ) -> Result<Document> {
        let segments = path::parse(field)?;
        self.modify(namespace, scope, name, |document| {
            path::remove(&mut document.contents, &segments, field)
        })
        .await
    }

    async fn merge_upsert(
        &self,
        namespace: &str,
        scope: Scope,
        name: &str,
        schema: Option<&str>,
        patch: Value,
    ) -> Result<Document> {
        let namespace = resolve(namespace, scope)?;
        validate_name(name)?;
        let conn = self.conn.lock().await;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        let document = match fetch(&tx, namespace, name).await? {
            Some(mut document) => {
                json_patch::merge(&mut document.contents, &patch);
                if let Some(schema) = schema {
                    document.schema = Some(schema.to_owned());
                }
                self.update(&tx, document).await?
            }
            None => {
                // Merging into an empty document drops the patch's nulls.
                let mut contents = Value::Null;
                json_patch::merge(&mut contents, &patch);
                self.insert(&tx, namespace, name, schema, contents).await?
            }
        };
        tx.commit().await?;
        Ok(document)
    }

    async fn exists(&self, namespace: &str, scope: Scope, name: &str) -> Result<bool> {
        let namespace = resolve(namespace, scope)?;
        validate_name(name)?;
        let conn = self.conn.lock().await;
        let mut rows = conn
            .query(
                "SELECT 1 FROM document WHERE namespace = ?1 AND name = ?2",
                [namespace, name],
            )
            .await?;
        Ok(rows.next().await?.is_some())
    }

    async fn delete(&self, namespace: &str, scope: Scope, name: &str) -> Result<bool> {
        let namespace = resolve(namespace, scope)?;
        validate_name(name)?;
        let conn = self.conn.lock().await;
        Ok(conn
            .execute(
                "DELETE FROM document WHERE namespace = ?1 AND name = ?2",
                [namespace, name],
            )
            .await?
            > 0)
    }

    async fn list(&self, namespace: &str, query: &ListQuery) -> Result<Page<Document>> {
        let mut sql = Sql::default();
        sql.scope(namespace, query.scope)?;
        sql.where_clause(query)?;
        let where_params = sql.params.clone();
        let order = sql.order_by(query, false)?;
        let limit = page_size(query.limit)?;

        let conn = self.conn.lock().await;
        let total = count(
            &conn,
            &format!("SELECT count(*) FROM document d {}", sql.where_),
            where_params,
        )
        .await?;

        let select = format!(
            "SELECT {DOCUMENT_COLUMNS} FROM document d {} ORDER BY {order} LIMIT {limit} OFFSET {}",
            sql.where_, query.offset
        );
        let mut rows = conn.query(&select, sql.params).await?;
        let mut items = Vec::new();
        while let Some(row) = rows.next().await? {
            items.push(document_from_row(&row)?);
        }
        Ok(Page {
            items,
            total,
            offset: query.offset,
            limit,
        })
    }

    async fn search(
        &self,
        namespace: &str,
        text: &str,
        query: &ListQuery,
    ) -> Result<Page<SearchHit>> {
        let fts = fts_query(text)
            .ok_or_else(|| Error::InvalidArgument("search text has no words".into()))?;
        let mut sql = Sql::default();
        sql.params.push(SqlValue::Text(fts));
        sql.where_ = "WHERE document_fts MATCH ?".into();
        sql.scope(namespace, query.scope)?;
        sql.where_clause(query)?;
        let where_params = sql.params.clone();
        let order = sql.order_by(query, true)?;
        let limit = page_size(query.limit)?;
        let from = "FROM document_fts JOIN document d ON d.id = document_fts.rowid";

        let conn = self.conn.lock().await;
        let total = count(
            &conn,
            &format!("SELECT count(*) {from} {}", sql.where_),
            where_params,
        )
        .await?;

        let select = format!(
            "SELECT {DOCUMENT_COLUMNS}, bm25(document_fts) AS rank,
                    snippet(document_fts, 0, '[', ']', '…', 16)
             {from} {} ORDER BY {order} LIMIT {limit} OFFSET {}",
            sql.where_, query.offset
        );
        let mut rows = conn.query(&select, sql.params).await?;
        let mut items = Vec::new();
        while let Some(row) = rows.next().await? {
            items.push(SearchHit {
                document: document_from_row(&row)?,
                rank: row.get::<f64>(6)?,
                snippet: row.get::<String>(7)?,
            });
        }
        Ok(Page {
            items,
            total,
            offset: query.offset,
            limit,
        })
    }
}

/// A WHERE clause and its bound parameters, built up from a [`ListQuery`].
#[derive(Default)]
struct Sql {
    where_: String,
    params: Vec<SqlValue>,
}

impl Sql {
    fn and(&mut self, condition: &str) {
        self.where_.push_str(if self.where_.is_empty() {
            "WHERE "
        } else {
            " AND "
        });
        self.where_.push_str(condition);
    }

    fn json_path(&mut self, field: &str) -> Result<()> {
        let segments = path::parse(field)?;
        self.params
            .push(SqlValue::Text(path::to_sqlite(&segments, field)?));
        Ok(())
    }

    /// Only the documents `scope` covers for a caller in `namespace`.
    fn scope(&mut self, namespace: &str, scope: ListScope) -> Result<()> {
        validate_namespace(namespace)?;
        let (condition, namespaces) = match scope {
            ListScope::Namespace => ("d.namespace = ?", vec![namespace]),
            ListScope::Global => ("d.namespace = ?", vec![GLOBAL_NAMESPACE]),
            ListScope::Both => ("d.namespace IN (?, ?)", vec![namespace, GLOBAL_NAMESPACE]),
        };
        self.and(condition);
        self.params.extend(
            namespaces
                .into_iter()
                .map(|ns| SqlValue::Text(ns.to_owned())),
        );
        Ok(())
    }

    fn where_clause(&mut self, query: &ListQuery) -> Result<()> {
        if let Some(schema) = &query.schema {
            self.and("d.schema = ?");
            self.params.push(SqlValue::Text(schema.clone()));
        }
        for filter in &query.filters {
            let field = "json_extract(d.contents, ?)";
            match filter.op {
                FilterOp::Exists => {
                    self.and(&format!("{field} IS NOT NULL"));
                    self.json_path(&filter.path)?;
                }
                FilterOp::Contains | FilterOp::StartsWith => {
                    let needle = match &filter.value {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    };
                    let escaped = like_escape(&needle);
                    let pattern = if filter.op == FilterOp::Contains {
                        format!("%{escaped}%")
                    } else {
                        format!("{escaped}%")
                    };
                    self.and(&format!("{field} LIKE ? ESCAPE '\\'"));
                    self.json_path(&filter.path)?;
                    self.params.push(SqlValue::Text(pattern));
                }
                op => {
                    if filter.value.is_null() {
                        let condition = match op {
                            FilterOp::Eq => "IS NULL",
                            FilterOp::Ne => "IS NOT NULL",
                            _ => {
                                return Err(Error::InvalidArgument(format!(
                                    "cannot compare `{}` with null using {op:?}",
                                    filter.path
                                )))
                            }
                        };
                        self.and(&format!("{field} {condition}"));
                        self.json_path(&filter.path)?;
                        continue;
                    }
                    let sym = match op {
                        FilterOp::Eq => "=",
                        FilterOp::Ne => "IS NOT",
                        FilterOp::Lt => "<",
                        FilterOp::Lte => "<=",
                        FilterOp::Gt => ">",
                        FilterOp::Gte => ">=",
                        _ => unreachable!(),
                    };
                    self.and(&format!("{field} {sym} ?"));
                    self.json_path(&filter.path)?;
                    self.params.push(json_to_sql(&filter.value));
                }
            }
        }
        Ok(())
    }

    /// ORDER BY terms. Field sorts bind parameters, so call this after
    /// `where_clause` (ORDER BY comes later in the statement).
    fn order_by(&mut self, query: &ListQuery, search: bool) -> Result<String> {
        let mut terms = Vec::new();
        for sort in &query.sort {
            let dir = match sort.direction {
                SortDirection::Asc => "ASC",
                SortDirection::Desc => "DESC",
            };
            let expr = match &sort.key {
                SortKey::Namespace => "d.namespace".to_owned(),
                SortKey::Name => "d.name".to_owned(),
                SortKey::CreatedAt => "d.created_at".to_owned(),
                SortKey::UpdatedAt => "d.updated_at".to_owned(),
                SortKey::Rank if search => "rank".to_owned(),
                SortKey::Rank => {
                    return Err(Error::InvalidArgument(
                        "sorting by rank needs a search".into(),
                    ))
                }
                SortKey::Field(field) => {
                    self.json_path(field)?;
                    "json_extract(d.contents, ?)".to_owned()
                }
            };
            terms.push(format!("{expr} {dir}"));
        }
        if search && query.sort.is_empty() {
            terms.push("rank ASC".to_owned());
        }
        terms.push("d.name ASC, d.namespace ASC".to_owned());
        Ok(terms.join(", "))
    }
}

/// The stored namespace that `scope` selects for a caller in `namespace`.
fn resolve(namespace: &str, scope: Scope) -> Result<&str> {
    validate_namespace(namespace)?;
    Ok(match scope {
        Scope::Namespace => namespace,
        Scope::Global => GLOBAL_NAMESPACE,
    })
}

/// How a document is named in error messages.
fn key(namespace: &str, name: &str) -> String {
    format!("`{name}` in namespace `{namespace}`")
}

fn page_size(limit: u32) -> Result<u32> {
    match limit {
        0 => Err(Error::InvalidArgument("limit must be at least 1".into())),
        l if l > MAX_PAGE_SIZE => Err(Error::InvalidArgument(format!(
            "limit must be at most {MAX_PAGE_SIZE}"
        ))),
        l => Ok(l),
    }
}

/// Turn user text into an FTS5 query: every word quoted (so punctuation and
/// FTS operators are taken literally), all required, the last one as a prefix.
fn fts_query(text: &str) -> Option<String> {
    let words: Vec<String> = text
        .split_whitespace()
        .map(|w| format!("\"{}\"", w.replace('"', "\"\"")))
        .collect();
    if words.is_empty() {
        return None;
    }
    Some(format!("{}*", words.join(" ")))
}

fn like_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn json_to_sql(value: &Value) -> SqlValue {
    match value {
        Value::Null => SqlValue::Null,
        // json_extract returns JSON booleans as 1 / 0.
        Value::Bool(b) => SqlValue::Integer(*b as i64),
        Value::Number(n) => match n.as_i64() {
            Some(i) => SqlValue::Integer(i),
            None => SqlValue::Real(n.as_f64().unwrap_or(f64::NAN)),
        },
        Value::String(s) => SqlValue::Text(s.clone()),
        // json_extract returns objects and arrays as minified JSON text.
        other => SqlValue::Text(other.to_string()),
    }
}

async fn count(conn: &Connection, sql: &str, params: Vec<SqlValue>) -> Result<u64> {
    let mut rows = conn.query(sql, params).await?;
    let row = rows.next().await?.expect("count(*) returns a row");
    Ok(row.get::<i64>(0)? as u64)
}

async fn fetch(conn: &Connection, namespace: &str, name: &str) -> Result<Option<Document>> {
    let mut rows = conn
        .query(
            &format!(
                "SELECT {DOCUMENT_COLUMNS} FROM document d WHERE d.namespace = ?1 AND d.name = ?2"
            ),
            [namespace, name],
        )
        .await?;
    match rows.next().await? {
        Some(row) => Ok(Some(document_from_row(&row)?)),
        None => Ok(None),
    }
}

async fn load_schema(conn: &Connection, name: &str) -> Result<Option<Value>> {
    let mut rows = conn
        .query("SELECT schema FROM schema WHERE name = ?1", [name])
        .await?;
    match rows.next().await? {
        Some(row) => Ok(Some(serde_json::from_str(&row.get::<String>(0)?)?)),
        None => Ok(None),
    }
}

fn document_from_row(row: &Row) -> Result<Document> {
    Ok(Document {
        namespace: row.get(0)?,
        name: row.get(1)?,
        schema: row.get(2)?,
        contents: serde_json::from_str(&row.get::<String>(3)?)?,
        created_at: row.get(4)?,
        updated_at: row.get(5)?,
    })
}

fn compile(schema: &Value) -> Result<jsonschema::Validator> {
    jsonschema::validator_for(schema).map_err(|e| Error::InvalidSchema(e.to_string()))
}

fn validate_with(validator: &jsonschema::Validator, contents: &Value) -> Result<()> {
    let errors: Vec<String> = validator
        .iter_errors(contents)
        .map(|e| {
            let at = e.instance_path().to_string();
            if at.is_empty() {
                e.to_string()
            } else {
                format!("{at}: {e}")
            }
        })
        .collect();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(Error::Validation(errors))
    }
}

fn is_constraint(e: &libsql::Error, kind: &str) -> bool {
    let msg = e.to_string();
    msg.contains("constraint failed") && msg.contains(kind)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}
