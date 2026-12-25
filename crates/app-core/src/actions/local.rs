//! [`ActionManager`] on a private in-memory libSQL (SQLite) database.

use async_trait::async_trait;
use libsql::{params, Connection, Database, Row, TransactionBehavior, Value as SqlValue};
use serde_json::Value;
use tokio::sync::Mutex;

use super::{
    Action, ActionDef, ActionHit, ActionManager, ActionQuery, ActionSortKey, ActionSpec, MatchWords,
};
use crate::db::{count, fts_query, fts_query_any, is_constraint, page_size, resolve, resolve_list};
use crate::name::{validate_name, validate_namespace, GLOBAL_NAMESPACE};
use crate::schema::compile;
use crate::{Error, Page, Result, Scope, SortDirection};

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
    UNIQUE (namespace, name)
);

-- Full-text index, kept in step with `action` by the triggers below. Its rowid
-- is the action's id. There is no delete trigger because actions are never
-- deleted.
CREATE VIRTUAL TABLE action_fts USING fts5(
    name, description, phrases,
    tokenize = 'unicode61 remove_diacritics 2'
);

CREATE TRIGGER action_fts_insert AFTER INSERT ON action BEGIN
    INSERT INTO action_fts(rowid, name, description, phrases)
    SELECT new.id, new.name, new.description, coalesce(group_concat(value, ' '), '')
    FROM json_each(new.phrases);
END;

CREATE TRIGGER action_fts_update AFTER UPDATE OF description, phrases ON action BEGIN
    DELETE FROM action_fts WHERE rowid = old.id;
    INSERT INTO action_fts(rowid, name, description, phrases)
    SELECT new.id, new.name, new.description, coalesce(group_concat(value, ' '), '')
    FROM json_each(new.phrases);
END;
"#;

const ACTION_COLUMNS: &str =
    "a.namespace, a.name, a.description, a.phrases, a.input_schema, a.output_schema";

/// Relevance, weighting matches in the name, description and phrases.
const RANK: &str = "bm25(action_fts, 2.0, 1.0, 4.0)";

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
            let action = &def.action;
            if action.namespace != GLOBAL_NAMESPACE {
                validate_namespace(&action.namespace)?;
            }
            validate_name(&action.name)?;
            check_spec(&action.namespace, &action.name, &action.spec)?;
            check_config(&action.namespace, &action.name, &def.config)?;
        }
        let conn = self.conn.lock().await;
        // Rolled back if dropped before the commit.
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        for def in &actions {
            insert(&tx, &def.action, &def.config).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn create(
        &self,
        namespace: &str,
        scope: Scope,
        name: &str,
        spec: ActionSpec,
        config: Value,
    ) -> Result<Action> {
        let namespace = resolve(namespace, scope)?;
        validate_name(name)?;
        check_spec(namespace, name, &spec)?;
        check_config(namespace, name, &config)?;
        let action = Action {
            namespace: namespace.to_owned(),
            name: name.to_owned(),
            spec,
        };
        let conn = self.conn.lock().await;
        insert(&conn, &action, &config).await?;
        Ok(action)
    }

    async fn get(&self, namespace: &str, scope: Scope, name: &str) -> Result<Option<Action>> {
        let namespace = resolve(namespace, scope)?;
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

    async fn set(
        &self,
        namespace: &str,
        scope: Scope,
        name: &str,
        spec: ActionSpec,
    ) -> Result<Action> {
        let namespace = resolve(namespace, scope)?;
        validate_name(name)?;
        check_spec(namespace, name, &spec)?;
        let conn = self.conn.lock().await;
        let changed = conn
            .execute(
                "UPDATE action
                 SET description = ?3, phrases = ?4, input_schema = ?5, output_schema = ?6
                 WHERE namespace = ?1 AND name = ?2",
                params![
                    namespace,
                    name,
                    spec.description.as_str(),
                    serde_json::to_string(&spec.phrases)?,
                    spec.input_schema.to_string(),
                    spec.output_schema.as_ref().map(Value::to_string)
                ],
            )
            .await?;
        if changed == 0 {
            return Err(Error::NotFound(key(namespace, name)));
        }
        Ok(Action {
            namespace: namespace.to_owned(),
            name: name.to_owned(),
            spec,
        })
    }

    async fn get_config(&self, namespace: &str, scope: Scope, name: &str) -> Result<Option<Value>> {
        let namespace = resolve(namespace, scope)?;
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

    async fn set_config(
        &self,
        namespace: &str,
        scope: Scope,
        name: &str,
        config: Value,
    ) -> Result<()> {
        let namespace = resolve(namespace, scope)?;
        validate_name(name)?;
        check_config(namespace, name, &config)?;
        let conn = self.conn.lock().await;
        let changed = conn
            .execute(
                "UPDATE action SET config = ?3 WHERE namespace = ?1 AND name = ?2",
                params![namespace, name, config.to_string()],
            )
            .await?;
        if changed == 0 {
            return Err(Error::NotFound(key(namespace, name)));
        }
        Ok(())
    }

    async fn list(&self, namespace: &str, query: &ActionQuery) -> Result<Page<Action>> {
        let (condition, params) = in_scope(namespace, query)?;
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

    async fn search(
        &self,
        namespace: &str,
        text: &str,
        query: &ActionQuery,
    ) -> Result<Page<ActionHit>> {
        let fts = match query.match_words {
            MatchWords::All => fts_query(text),
            MatchWords::Any => fts_query_any(text),
        }
        .ok_or_else(|| Error::InvalidArgument("search text has no words".into()))?;
        let (condition, mut params) = in_scope(namespace, query)?;
        params.push(SqlValue::Text(fts));
        let order = order_by(query, true)?;
        let limit = page_size(query.limit)?;
        let from = format!(
            "FROM action_fts JOIN action a ON a.id = action_fts.rowid
             WHERE {condition} AND action_fts MATCH ?"
        );

        let conn = self.conn.lock().await;
        let total = count(&conn, &format!("SELECT count(*) {from}"), params.clone()).await?;
        let select = format!(
            "SELECT {ACTION_COLUMNS}, {RANK} AS relevance {from}
             ORDER BY {order} LIMIT {limit} OFFSET {}",
            query.offset
        );
        let mut rows = conn.query(&select, params).await?;
        let mut items = Vec::new();
        while let Some(row) = rows.next().await? {
            items.push(ActionHit {
                action: action_from_row(&row)?,
                rank: row.get::<f64>(6)?,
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

fn check_spec(namespace: &str, name: &str, spec: &ActionSpec) -> Result<()> {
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

fn check_config(namespace: &str, name: &str, config: &Value) -> Result<()> {
    if config.is_object() {
        Ok(())
    } else {
        Err(Error::InvalidArgument(format!(
            "the config of {} is not a JSON object",
            key(namespace, name)
        )))
    }
}

async fn insert(conn: &Connection, action: &Action, config: &Value) -> Result<()> {
    let spec = &action.spec;
    let result = conn
        .execute(
            "INSERT INTO action
                 (namespace, name, description, phrases, input_schema, output_schema, config)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                action.namespace.as_str(),
                action.name.as_str(),
                spec.description.as_str(),
                serde_json::to_string(&spec.phrases)?,
                spec.input_schema.to_string(),
                spec.output_schema.as_ref().map(Value::to_string),
                config.to_string()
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

/// The condition that keeps a query inside its scope, and its parameters.
fn in_scope(namespace: &str, query: &ActionQuery) -> Result<(String, Vec<SqlValue>)> {
    let namespaces = resolve_list(namespace, query.scope)?;
    let marks = vec!["?"; namespaces.len()].join(", ");
    let params = namespaces
        .into_iter()
        .map(|ns| SqlValue::Text(ns.to_owned()))
        .collect();
    Ok((format!("a.namespace IN ({marks})"), params))
}

fn order_by(query: &ActionQuery, search: bool) -> Result<String> {
    let mut terms = Vec::new();
    for sort in &query.sort {
        let column = match sort.key {
            ActionSortKey::Namespace => "a.namespace",
            ActionSortKey::Name => "a.name",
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
        },
    })
}
