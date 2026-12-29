//! [`ActionManager`] on a private in-memory libSQL (SQLite) database.

use async_trait::async_trait;
use libsql::{params, Connection, Database, Row, TransactionBehavior, Value as SqlValue};
use serde_json::Value;
use tokio::sync::Mutex;

use super::{
    Action, ActionDef, ActionHit, ActionManager, ActionQuery, ActionSortKey, ActionSpec, MatchWords,
};
use crate::db::{count, fts_query, fts_query_any, is_constraint, page_size};
use crate::name::{validate_name, validate_namespace};
use crate::schema::compile;
use crate::{AllowedAction, Error, Page, Result, SortDirection};

const TABLES: &str = r#"
CREATE TABLE action (
    id            INTEGER PRIMARY KEY,
    namespace     TEXT NOT NULL,
    name          TEXT NOT NULL,
    description   TEXT NOT NULL,
    phrases       TEXT NOT NULL,
    input_schema  TEXT NOT NULL,
    output_schema TEXT,
    config        TEXT NOT NULL,
    created_at    INTEGER,
    read_only     INTEGER NOT NULL,
    UNIQUE (namespace, name)
);

-- Full-text indexes, filled by the trigger below. Their rowid is the action's id.
-- `action_stems` holds the stems of English words, so `emails` finds `email`. That
-- would break prefixes (`creati` is no prefix of the stem of `creating`), so searches
-- that match one use `action_fts`.
-- Actions are never changed or deleted, so inserting is all it has to follow.
CREATE VIRTUAL TABLE action_fts USING fts5(
    name, description, phrases,
    tokenize = 'unicode61 remove_diacritics 2'
);
CREATE VIRTUAL TABLE action_stems USING fts5(
    name, description, phrases,
    tokenize = 'porter unicode61 remove_diacritics 2'
);

CREATE TRIGGER action_fts_insert AFTER INSERT ON action BEGIN
    INSERT INTO action_fts(rowid, name, description, phrases)
    SELECT new.id, new.name, new.description, coalesce(group_concat(value, ' '), '')
    FROM json_each(new.phrases);
    INSERT INTO action_stems(rowid, name, description, phrases)
    SELECT rowid, name, description, phrases FROM action_fts WHERE rowid = new.id;
END;
"#;

const ACTION_COLUMNS: &str =
    "a.namespace, a.name, a.description, a.phrases, a.input_schema, a.output_schema,
     a.created_at, a.read_only";

/// Relevance in an index, weighting matches in the name, description and phrases.
fn rank(index: &str) -> String {
    format!("bm25({index}, 2.0, 1.0, 4.0)")
}

/// [`ActionManager`] that keeps everything in memory. Its contents are gone when
/// it is dropped, so it must be given its actions on every start.
pub struct LocalActionManager {
    // All statements run on this one connection: each connection to an
    // in-memory database would have a database of its own.
    conn: Mutex<Connection>,
    // Keeps the database open for the connection's lifetime.
    _db: Database,
}

impl LocalActionManager {
    /// A registry holding `actions`. Fails if any is invalid or listed twice.
    pub async fn open(actions: Vec<ActionDef>) -> Result<Self> {
        let db = libsql::Builder::new_local(":memory:").build().await?;
        let conn = db.connect()?;
        conn.execute_batch(TABLES).await?;
        let manager = Self {
            conn: Mutex::new(conn),
            _db: db,
        };
        manager.add(actions).await?;
        Ok(manager)
    }
}

#[async_trait]
impl ActionManager for LocalActionManager {
    async fn add(&self, actions: Vec<ActionDef>) -> Result<()> {
        for def in &actions {
            check(def)?;
        }
        let conn = self.conn.lock().await;
        // Rolled back if dropped before the commit.
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        for def in &actions {
            insert(&tx, def).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn get(&self, namespace: &str, name: &str) -> Result<Option<Action>> {
        validate_namespace(namespace)?;
        validate_name(name)?;
        let conn = self.conn.lock().await;
        let mut rows = conn
            .query(
                &format!(
                    "SELECT {ACTION_COLUMNS} FROM action a WHERE a.namespace = ?1 AND a.name = ?2"
                ),
                [namespace, name],
            )
            .await?;
        match rows.next().await? {
            Some(row) => Ok(Some(action_from_row(&row)?)),
            None => Ok(None),
        }
    }

    async fn get_config(&self, namespace: &str, name: &str) -> Result<Option<Value>> {
        validate_namespace(namespace)?;
        validate_name(name)?;
        let conn = self.conn.lock().await;
        let mut rows = conn
            .query(
                "SELECT config FROM action WHERE namespace = ?1 AND name = ?2",
                [namespace, name],
            )
            .await?;
        match rows.next().await? {
            Some(row) => Ok(Some(serde_json::from_str(&row.get::<String>(0)?)?)),
            None => Ok(None),
        }
    }

    async fn list(&self, query: &ActionQuery) -> Result<Page<Action>> {
        let (condition, params) = filter(query)?;
        let order = order_by(query, false)?;
        let limit = page_size(query.limit)?;
        let from = format!("FROM action a WHERE {condition}");

        let conn = self.conn.lock().await;
        let total = count(&conn, &format!("SELECT count(*) {from}"), params.clone()).await?;
        let select = format!(
            "SELECT {ACTION_COLUMNS} {from} ORDER BY {order} LIMIT {limit} OFFSET {}",
            query.offset
        );
        let mut rows = conn.query(&select, params).await?;
        let mut items = Vec::new();
        while let Some(row) = rows.next().await? {
            items.push(action_from_row(&row)?);
        }
        Ok(Page {
            items,
            total,
            offset: query.offset,
            limit,
        })
    }

    async fn search(&self, text: &str, query: &ActionQuery) -> Result<Page<ActionHit>> {
        let (index, fts) = match query.match_words {
            MatchWords::All => ("action_fts", fts_query(text)),
            MatchWords::Any => ("action_stems", fts_query_any(text)),
        };
        let fts = fts.ok_or_else(|| Error::InvalidArgument("search text has no words".into()))?;
        let (condition, mut params) = filter(query)?;
        params.push(SqlValue::Text(fts));
        let order = order_by(query, true)?;
        let limit = page_size(query.limit)?;
        let from = format!(
            "FROM {index} JOIN action a ON a.id = {index}.rowid
             WHERE {condition} AND {index} MATCH ?"
        );

        let conn = self.conn.lock().await;
        let total = count(&conn, &format!("SELECT count(*) {from}"), params.clone()).await?;
        let select = format!(
            "SELECT {ACTION_COLUMNS}, {} AS relevance {from}
             ORDER BY {order} LIMIT {limit} OFFSET {}",
            rank(index),
            query.offset
        );
        let mut rows = conn.query(&select, params).await?;
        let mut items = Vec::new();
        while let Some(row) = rows.next().await? {
            items.push(ActionHit {
                action: action_from_row(&row)?,
                rank: row.get::<f64>(8)?,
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

/// How an action is named in error messages.
fn key(namespace: &str, name: &str) -> String {
    format!("action `{name}` in namespace `{namespace}`")
}

fn check(def: &ActionDef) -> Result<()> {
    let Action {
        namespace,
        name,
        spec,
    } = &def.action;
    validate_namespace(namespace)?;
    validate_name(name)?;
    let key = key(namespace, name);
    if spec.description.trim().is_empty() {
        return Err(Error::InvalidArgument(format!("{key} has no description")));
    }
    if spec.phrases.iter().any(|p| p.trim().is_empty()) {
        return Err(Error::InvalidArgument(format!("{key} has a blank phrase")));
    }
    check_schema(&key, "input", &spec.input_schema)?;
    if spec.input_schema.get("type").and_then(Value::as_str) != Some("object") {
        return Err(Error::InvalidSchema(format!(
            "the input schema of {key} must have `type` set to `object`"
        )));
    }
    if let Some(schema) = &spec.output_schema {
        check_schema(&key, "output", schema)?;
    }
    if !def.config.is_object() {
        return Err(Error::InvalidArgument(format!(
            "the config of {key} is not a JSON object"
        )));
    }
    Ok(())
}

fn check_schema(key: &str, which: &str, schema: &Value) -> Result<()> {
    match compile(schema) {
        Ok(_) => Ok(()),
        Err(Error::InvalidSchema(e)) => Err(Error::InvalidSchema(format!(
            "the {which} schema of {key}: {e}"
        ))),
        Err(e) => Err(e),
    }
}

async fn insert(conn: &Connection, def: &ActionDef) -> Result<()> {
    let action = &def.action;
    let spec = &action.spec;
    let result = conn
        .execute(
            "INSERT INTO action
                 (namespace, name, description, phrases, input_schema, output_schema, config,
                  created_at, read_only)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                action.namespace.as_str(),
                action.name.as_str(),
                spec.description.as_str(),
                serde_json::to_string(&spec.phrases)?,
                spec.input_schema.to_string(),
                spec.output_schema.as_ref().map(Value::to_string),
                def.config.to_string(),
                spec.created_at,
                spec.read_only
            ],
        )
        .await;
    match result {
        Ok(_) => Ok(()),
        Err(e) if is_constraint(&e, "UNIQUE") => {
            Err(Error::AlreadyExists(key(&action.namespace, &action.name)))
        }
        Err(e) => Err(e.into()),
    }
}

/// The WHERE condition for a query, and its parameters.
fn filter(query: &ActionQuery) -> Result<(String, Vec<SqlValue>)> {
    let mut conditions = vec!["true"];
    let mut params = Vec::new();
    if let Some(namespace) = &query.namespace {
        validate_namespace(namespace)?;
        conditions.push("a.namespace = ?");
        params.push(SqlValue::Text(namespace.clone()));
    }
    if let Some(allowed) = &query.allowed {
        // One parameter however long the list is: [[namespace, name or null], ...].
        let entries: Vec<(&str, Option<&str>)> = allowed
            .entries()
            .iter()
            .map(|entry| match entry {
                AllowedAction::One { plugin, action } => (plugin.as_str(), Some(action.as_str())),
                AllowedAction::AllOf { plugin } => (plugin.as_str(), None),
            })
            .collect();
        conditions.push(
            "EXISTS (SELECT 1 FROM json_each(?) AS e
                     WHERE json_extract(e.value, '$[0]') = a.namespace
                       AND coalesce(json_extract(e.value, '$[1]'), a.name) = a.name)",
        );
        params.push(SqlValue::Text(serde_json::to_string(&entries)?));
    }
    Ok((conditions.join(" AND "), params))
}

fn order_by(query: &ActionQuery, search: bool) -> Result<String> {
    let mut terms = Vec::new();
    for sort in &query.sort {
        let column = match sort.key {
            ActionSortKey::Namespace => "a.namespace",
            ActionSortKey::Name => "a.name",
            ActionSortKey::CreatedAt => {
                terms.push("a.created_at IS NULL".to_owned());
                "a.created_at"
            }
            ActionSortKey::Rank if search => "relevance",
            ActionSortKey::Rank => {
                return Err(Error::InvalidArgument(
                    "sorting by rank needs a search".into(),
                ))
            }
        };
        let direction = match sort.direction {
            SortDirection::Asc => "ASC",
            SortDirection::Desc => "DESC",
        };
        terms.push(format!("{column} {direction}"));
    }
    if search && query.sort.is_empty() {
        terms.push("relevance ASC".to_owned());
    }
    terms.push("a.name ASC, a.namespace ASC".to_owned());
    Ok(terms.join(", "))
}

fn action_from_row(row: &Row) -> Result<Action> {
    Ok(Action {
        namespace: row.get(0)?,
        name: row.get(1)?,
        spec: ActionSpec {
            description: row.get(2)?,
            phrases: serde_json::from_str(&row.get::<String>(3)?)?,
            input_schema: serde_json::from_str(&row.get::<String>(4)?)?,
            output_schema: row
                .get::<Option<String>>(5)?
                .map(|s| serde_json::from_str(&s))
                .transpose()?,
            created_at: row.get(6)?,
            read_only: row.get(7)?,
        },
    })
}
