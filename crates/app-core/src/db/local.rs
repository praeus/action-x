//! [`DBManager`] on a local libSQL (SQLite) database.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use libsql::{params, Connection, Database, Row, TransactionBehavior, Value as SqlValue};
use serde_json::Value;
use tokio::sync::Mutex;

use super::{
    path, DBManager, Entity, FilterOp, ListQuery, Page, SearchHit, SortDirection, SortKey,
    MAX_PAGE_SIZE,
};
use crate::name::validate_namespace;
use crate::{EntityName, Error, Result};

const MIGRATION: &str = r#"
CREATE TABLE IF NOT EXISTS schema (
    name       TEXT PRIMARY KEY NOT NULL,
    schema     TEXT NOT NULL CHECK (json_valid(schema)),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

-- `name` is the full `outer::inner::name`; `namespace` is the part before
-- the last `::` ('' at the root), kept for namespace queries.
CREATE TABLE IF NOT EXISTS entity (
    name       TEXT PRIMARY KEY NOT NULL,
    namespace  TEXT NOT NULL,
    schema     TEXT REFERENCES schema(name) ON UPDATE CASCADE ON DELETE RESTRICT,
    contents   TEXT NOT NULL CHECK (json_valid(contents)),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS entity_schema_idx ON entity(schema);
CREATE INDEX IF NOT EXISTS entity_namespace_idx ON entity(namespace);

-- Full-text index over every string value in an entity's document, kept in
-- step with `entity` by the triggers below. Its rowid is the entity's rowid.
CREATE VIRTUAL TABLE IF NOT EXISTS entity_fts USING fts5(
    text,
    tokenize = 'unicode61 remove_diacritics 2'
);

CREATE TRIGGER IF NOT EXISTS entity_fts_insert AFTER INSERT ON entity BEGIN
    INSERT INTO entity_fts(rowid, text)
    SELECT new.rowid, coalesce(group_concat(value, ' '), '')
    FROM json_tree(new.contents) WHERE type = 'text';
END;

CREATE TRIGGER IF NOT EXISTS entity_fts_update AFTER UPDATE OF contents ON entity BEGIN
    DELETE FROM entity_fts WHERE rowid = old.rowid;
    INSERT INTO entity_fts(rowid, text)
    SELECT new.rowid, coalesce(group_concat(value, ' '), '')
    FROM json_tree(new.contents) WHERE type = 'text';
END;

CREATE TRIGGER IF NOT EXISTS entity_fts_delete AFTER DELETE ON entity BEGIN
    DELETE FROM entity_fts WHERE rowid = old.rowid;
END;
"#;

const ENTITY_COLUMNS: &str = "e.name, e.schema, e.contents, e.created_at, e.updated_at";

/// Local libSQL-backed [`DBManager`].
///
/// Statements run on one connection behind an async mutex, so every method is
/// atomic with respect to the others. Read-modify-write methods (`set_field`,
/// `merge_upsert`, ...) also run inside an immediate transaction, which keeps
/// them atomic against other processes using the same file.
pub struct LocalDBManager {
    conn: Mutex<Connection>,
    validators: RwLock<HashMap<String, Arc<jsonschema::Validator>>>,
    // Keeps the database open for the connection's lifetime.
    _db: Database,
}

impl LocalDBManager {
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
    async fn validator(
        &self,
        conn: &Connection,
        name: &str,
    ) -> Result<Arc<jsonschema::Validator>> {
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
        name: &EntityName,
        schema: Option<&str>,
        contents: Value,
    ) -> Result<Entity> {
        self.check(conn, schema, &contents).await?;
        let now = now_ms();
        let text = serde_json::to_string(&contents)?;
        let result = conn
            .execute(
                "INSERT INTO entity (name, namespace, schema, contents, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
                params![
                    name.as_str(),
                    name.namespace().unwrap_or(""),
                    schema,
                    text,
                    now
                ],
            )
            .await;
        match result {
            Ok(_) => Ok(Entity {
                name: name.clone(),
                schema: schema.map(str::to_owned),
                contents,
                created_at: now,
                updated_at: now,
            }),
            Err(e) if is_constraint(&e, "UNIQUE") || is_constraint(&e, "PRIMARY KEY") => {
                Err(Error::AlreadyExists(name.to_string()))
            }
            Err(e) if is_constraint(&e, "FOREIGN KEY") => {
                Err(Error::SchemaNotFound(schema.unwrap_or_default().to_owned()))
            }
            Err(e) => Err(e.into()),
        }
    }

    /// Validate and write a new document (and possibly schema) for an
    /// existing entity.
    async fn update(&self, conn: &Connection, mut entity: Entity) -> Result<Entity> {
        self.check(conn, entity.schema.as_deref(), &entity.contents)
            .await?;
        entity.updated_at = now_ms().max(entity.updated_at);
        let changed = conn
            .execute(
                "UPDATE entity SET schema = ?2, contents = ?3, updated_at = ?4 WHERE name = ?1",
                params![
                    entity.name.as_str(),
                    entity.schema.as_deref(),
                    serde_json::to_string(&entity.contents)?,
                    entity.updated_at
                ],
            )
            .await?;
        if changed == 0 {
            return Err(Error::NotFound(entity.name.to_string()));
        }
        Ok(entity)
    }

    /// Run a read-modify-write on one entity inside an immediate transaction.
    async fn modify<F>(&self, name: &str, f: F) -> Result<Entity>
    where
        F: FnOnce(&mut Entity) -> Result<bool> + Send,
    {
        EntityName::parse(name)?;
        let conn = self.conn.lock().await;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        let mut entity = fetch(&tx, name)
            .await?
            .ok_or_else(|| Error::NotFound(name.to_owned()))?;
        let entity = if f(&mut entity)? {
            self.update(&tx, entity).await?
        } else {
            entity
        };
        tx.commit().await?;
        Ok(entity)
    }
}

#[async_trait]
impl DBManager for LocalDBManager {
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
                    Error::InvalidArgument(format!("schema `{name}` is still used by entities"))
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

    async fn verify(&self, name: &str) -> Result<()> {
        EntityName::parse(name)?;
        let conn = self.conn.lock().await;
        let entity = fetch(&conn, name)
            .await?
            .ok_or_else(|| Error::NotFound(name.to_owned()))?;
        self.check(&conn, entity.schema.as_deref(), &entity.contents)
            .await
    }

    async fn create(&self, name: &str, schema: Option<&str>, contents: Value) -> Result<Entity> {
        let name = EntityName::parse(name)?;
        let conn = self.conn.lock().await;
        self.insert(&conn, &name, schema, contents).await
    }

    async fn create_in(
        &self,
        namespace: Option<&str>,
        schema: Option<&str>,
        contents: Value,
    ) -> Result<Entity> {
        let name = EntityName::new(namespace, &uuid::Uuid::new_v4().to_string())?;
        let conn = self.conn.lock().await;
        self.insert(&conn, &name, schema, contents).await
    }

    async fn get(&self, name: &str) -> Result<Option<Entity>> {
        EntityName::parse(name)?;
        let conn = self.conn.lock().await;
        fetch(&conn, name).await
    }

    async fn get_contents(&self, name: &str) -> Result<Option<Value>> {
        Ok(self.get(name).await?.map(|e| e.contents))
    }

    async fn set_contents(&self, name: &str, contents: Value) -> Result<Entity> {
        self.modify(name, |entity| {
            entity.contents = contents;
            Ok(true)
        })
        .await
    }

    async fn get_field(&self, name: &str, field: &str) -> Result<Option<Value>> {
        let segments = path::parse(field)?;
        let entity = self
            .get(name)
            .await?
            .ok_or_else(|| Error::NotFound(name.to_owned()))?;
        Ok(path::get(&entity.contents, &segments).cloned())
    }

    async fn set_field(&self, name: &str, field: &str, value: Value) -> Result<Entity> {
        let segments = path::parse(field)?;
        self.modify(name, |entity| {
            path::set(&mut entity.contents, &segments, value, field)?;
            Ok(true)
        })
        .await
    }

    async fn remove_field(&self, name: &str, field: &str) -> Result<Entity> {
        let segments = path::parse(field)?;
        self.modify(name, |entity| path::remove(&mut entity.contents, &segments, field))
            .await
    }

    async fn merge_upsert(&self, name: &str, schema: Option<&str>, patch: Value) -> Result<Entity> {
        let name = EntityName::parse(name)?;
        let conn = self.conn.lock().await;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        let entity = match fetch(&tx, name.as_str()).await? {
            Some(mut entity) => {
                json_patch::merge(&mut entity.contents, &patch);
                if let Some(schema) = schema {
                    entity.schema = Some(schema.to_owned());
                }
                self.update(&tx, entity).await?
            }
            None => {
                // Merging into an empty document drops the patch's nulls.
                let mut contents = Value::Null;
                json_patch::merge(&mut contents, &patch);
                self.insert(&tx, &name, schema, contents).await?
            }
        };
        tx.commit().await?;
        Ok(entity)
    }

    async fn exists(&self, name: &str) -> Result<bool> {
        EntityName::parse(name)?;
        let conn = self.conn.lock().await;
        let mut rows = conn
            .query("SELECT 1 FROM entity WHERE name = ?1", [name])
            .await?;
        Ok(rows.next().await?.is_some())
    }

    async fn delete(&self, name: &str) -> Result<bool> {
        EntityName::parse(name)?;
        let conn = self.conn.lock().await;
        Ok(conn.execute("DELETE FROM entity WHERE name = ?1", [name]).await? > 0)
    }

    async fn list(&self, query: &ListQuery) -> Result<Page<Entity>> {
        let mut sql = Sql::default();
        sql.where_clause(query)?;
        let where_params = sql.params.clone();
        let order = sql.order_by(query, false)?;
        let limit = page_size(query.limit)?;

        let conn = self.conn.lock().await;
        let total = count(
            &conn,
            &format!("SELECT count(*) FROM entity e {}", sql.where_),
            where_params,
        )
        .await?;

        let select = format!(
            "SELECT {ENTITY_COLUMNS} FROM entity e {} ORDER BY {order} LIMIT {limit} OFFSET {}",
            sql.where_, query.offset
        );
        let mut rows = conn.query(&select, sql.params).await?;
        let mut items = Vec::new();
        while let Some(row) = rows.next().await? {
            items.push(entity_from_row(&row)?);
        }
        Ok(Page {
            items,
            total,
            offset: query.offset,
            limit,
        })
    }

    async fn search(&self, text: &str, query: &ListQuery) -> Result<Page<SearchHit>> {
        let fts = fts_query(text)
            .ok_or_else(|| Error::InvalidArgument("search text has no words".into()))?;
        let mut sql = Sql::default();
        sql.params.push(SqlValue::Text(fts));
        sql.where_ = "WHERE entity_fts MATCH ?".into();
        sql.where_clause(query)?;
        let where_params = sql.params.clone();
        let order = sql.order_by(query, true)?;
        let limit = page_size(query.limit)?;
        let from = "FROM entity_fts JOIN entity e ON e.rowid = entity_fts.rowid";

        let conn = self.conn.lock().await;
        let total = count(
            &conn,
            &format!("SELECT count(*) {from} {}", sql.where_),
            where_params,
        )
        .await?;

        let select = format!(
            "SELECT {ENTITY_COLUMNS}, bm25(entity_fts) AS rank,
                    snippet(entity_fts, 0, '[', ']', '…', 16)
             {from} {} ORDER BY {order} LIMIT {limit} OFFSET {}",
            sql.where_, query.offset
        );
        let mut rows = conn.query(&select, sql.params).await?;
        let mut items = Vec::new();
        while let Some(row) = rows.next().await? {
            items.push(SearchHit {
                entity: entity_from_row(&row)?,
                rank: row.get::<f64>(5)?,
                snippet: row.get::<String>(6)?,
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

    fn where_clause(&mut self, query: &ListQuery) -> Result<()> {
        if let Some(namespace) = &query.namespace {
            validate_namespace(namespace)?;
            if query.nested && namespace.is_empty() {
                // Everything is within the root namespace.
            } else if query.nested {
                self.and("(e.namespace = ? OR e.namespace LIKE ? ESCAPE '\\')");
                self.params.push(SqlValue::Text(namespace.clone()));
                self.params
                    .push(SqlValue::Text(format!("{}::%", like_escape(namespace))));
            } else {
                self.and("e.namespace = ?");
                self.params.push(SqlValue::Text(namespace.clone()));
            }
        }
        if let Some(schema) = &query.schema {
            self.and("e.schema = ?");
            self.params.push(SqlValue::Text(schema.clone()));
        }
        for filter in &query.filters {
            let field = "json_extract(e.contents, ?)";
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
                SortKey::Name => "e.name".to_owned(),
                SortKey::CreatedAt => "e.created_at".to_owned(),
                SortKey::UpdatedAt => "e.updated_at".to_owned(),
                SortKey::Rank if search => "rank".to_owned(),
                SortKey::Rank => {
                    return Err(Error::InvalidArgument(
                        "sorting by rank needs a search".into(),
                    ))
                }
                SortKey::Field(field) => {
                    self.json_path(field)?;
                    "json_extract(e.contents, ?)".to_owned()
                }
            };
            terms.push(format!("{expr} {dir}"));
        }
        if search && query.sort.is_empty() {
            terms.push("rank ASC".to_owned());
        }
        terms.push("e.name ASC".to_owned());
        Ok(terms.join(", "))
    }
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

async fn fetch(conn: &Connection, name: &str) -> Result<Option<Entity>> {
    let mut rows = conn
        .query(
            &format!("SELECT {ENTITY_COLUMNS} FROM entity e WHERE e.name = ?1"),
            [name],
        )
        .await?;
    match rows.next().await? {
        Some(row) => Ok(Some(entity_from_row(&row)?)),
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

fn entity_from_row(row: &Row) -> Result<Entity> {
    Ok(Entity {
        name: EntityName::parse(&row.get::<String>(0)?)?,
        schema: row.get(1)?,
        contents: serde_json::from_str(&row.get::<String>(2)?)?,
        created_at: row.get(3)?,
        updated_at: row.get(4)?,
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
