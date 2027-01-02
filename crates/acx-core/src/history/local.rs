//! [`HistoryManager`] on a local libSQL (SQLite) database.

use std::path::Path;

use async_trait::async_trait;
use libsql::{params, Connection, Database, Row, Value as SqlValue};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use tokio::sync::Mutex;

use super::{HistoryEntry, HistoryManager, HistoryQuery, HistoryState, HistoryUpdate};
use crate::db::{self, count, fts_query, is_constraint, now_ms, page_size};
use crate::{Error, Page, Result};

/// How many bytes of a result are kept.
const MAX_RESULT: usize = 64 * 1024;

const MIGRATION: &str = r#"
-- AUTOINCREMENT, so that no entry ever gets the id of a deleted one.
CREATE TABLE IF NOT EXISTS history (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    request    TEXT NOT NULL,
    reply_to   INTEGER REFERENCES history(id) ON DELETE SET NULL,
    state      TEXT NOT NULL,
    plugin     TEXT,
    action     TEXT,
    input      TEXT CHECK (json_valid(input)),
    result     TEXT CHECK (json_valid(result)),
    result_cut INTEGER NOT NULL DEFAULT 0,
    error      TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS history_reply_to_idx ON history(reply_to);

-- Kept in step with `history` by the triggers below. Its rowid is the entry's id.
CREATE VIRTUAL TABLE IF NOT EXISTS history_fts USING fts5(
    text,
    tokenize = 'unicode61 remove_diacritics 2'
);

CREATE TRIGGER IF NOT EXISTS history_fts_insert AFTER INSERT ON history BEGIN
    INSERT INTO history_fts(rowid, text) VALUES (new.id, new.request);
END;

CREATE TRIGGER IF NOT EXISTS history_fts_update AFTER UPDATE OF state ON history BEGIN
    DELETE FROM history_fts WHERE rowid = old.id;
    INSERT INTO history_fts(rowid, text) SELECT new.id, concat_ws(' ', new.request,
        (SELECT group_concat(atom, ' ') FROM json_tree(new.input)),
        (SELECT group_concat(atom, ' ') FROM json_tree(new.result)),
        new.error);
END;

CREATE TRIGGER IF NOT EXISTS history_fts_delete AFTER DELETE ON history BEGIN
    DELETE FROM history_fts WHERE rowid = old.id;
END;
"#;

const COLUMNS: &str = "h.id, h.request, h.reply_to, h.state, h.plugin, h.action, h.input, \
    h.result, h.result_cut, h.error, h.created_at, h.updated_at";

/// Local libSQL-backed [`HistoryManager`]. It can share its file with a
/// [`LocalDocManager`](crate::LocalDocManager), on a connection of its own.
pub struct LocalHistoryManager {
    conn: Mutex<Connection>,
    // Keeps the database open for the connection's lifetime.
    _db: Database,
}

impl LocalHistoryManager {
    /// Open (or create) a database file and bring its table up to date. Entries that were
    /// unfinished when the app closed become `Interrupted`.
    pub async fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::init(db::open(path.as_ref()).await?).await
    }

    /// A private, throwaway in-memory database. Handy for tests.
    pub async fn open_in_memory() -> Result<Self> {
        Self::init(db::open_in_memory().await?).await
    }

    async fn init((db, conn): (Database, Connection)) -> Result<Self> {
        conn.execute_batch(MIGRATION).await?;
        conn.execute(
            "UPDATE history SET state = 'interrupted', updated_at = ?1
             WHERE state IN ('finding', 'running')",
            [now_ms()],
        )
        .await?;
        Ok(Self {
            conn: Mutex::new(conn),
            _db: db,
        })
    }

    async fn page(&self, text: Option<&str>, query: &HistoryQuery) -> Result<Page<HistoryEntry>> {
        let limit = page_size(query.limit)?;
        let mut conditions = Vec::new();
        let mut params = Vec::new();
        if let Some(text) = text {
            let words = fts_query(text)
                .ok_or_else(|| Error::InvalidArgument("search text has no words".into()))?;
            conditions.push("h.id IN (SELECT rowid FROM history_fts WHERE history_fts MATCH ?)");
            params.push(SqlValue::Text(words));
        }
        if query.finished {
            conditions.push("h.state NOT IN ('finding', 'running')");
        }
        let from = match conditions.as_slice() {
            [] => "FROM history h".to_owned(),
            all => format!("FROM history h WHERE {}", all.join(" AND ")),
        };
        let conn = self.conn.lock().await;
        let total = count(&conn, &format!("SELECT count(*) {from}"), params.clone()).await?;
        let select = format!(
            "SELECT {COLUMNS} {from} ORDER BY h.id DESC LIMIT {limit} OFFSET {}",
            query.offset
        );
        let mut rows = conn.query(&select, params).await?;
        let mut items = Vec::new();
        while let Some(row) = rows.next().await? {
            items.push(entry_from_row(&row)?);
        }
        Ok(Page {
            items,
            total,
            offset: query.offset,
            limit,
        })
    }
}

#[async_trait]
impl HistoryManager for LocalHistoryManager {
    async fn create(&self, request: &str, reply_to: Option<i64>) -> Result<HistoryEntry> {
        let conn = self.conn.lock().await;
        let inserted = conn
            .execute(
                "INSERT INTO history (request, reply_to, state, created_at, updated_at)
                 VALUES (?1, ?2, 'finding', ?3, ?3)",
                params![request, reply_to, now_ms()],
            )
            .await;
        match inserted {
            Err(e) if is_constraint(&e, "FOREIGN KEY") => Err(missing(reply_to.unwrap_or_default())),
            Err(e) => Err(e.into()),
            Ok(_) => fetch(&conn, conn.last_insert_rowid())
                .await?
                .ok_or_else(|| Error::Db("the new history entry is gone".into())),
        }
    }

    async fn update(&self, id: i64, update: HistoryUpdate) -> Result<HistoryEntry> {
        let json = |input: &Map<String, Value>| serde_json::to_string(input).map(SqlValue::Text);
        let (set, mut params) = match &update {
            HistoryUpdate::NoAction => ("state = 'no_action'", vec![]),
            HistoryUpdate::Answered { text } => {
                let (text, cut) = shorten(&Value::String(text.clone()))?;
                (
                    "state = 'answered', result = ?, result_cut = ?",
                    vec![text.into(), SqlValue::Integer(cut.into())],
                )
            }
            HistoryUpdate::Proposed {
                plugin,
                action,
                input,
            } => (
                "state = 'proposed', plugin = ?, action = ?, input = ?",
                vec![plugin.clone().into(), action.clone().into(), json(input)?],
            ),
            HistoryUpdate::Running { input } => (
                "state = 'running', input = ?, result = NULL, result_cut = 0, error = NULL",
                vec![json(input)?],
            ),
            HistoryUpdate::Done { result } => {
                let (text, cut) = shorten(result)?;
                (
                    "state = 'done', result = ?, result_cut = ?",
                    vec![text.into(), SqlValue::Integer(cut.into())],
                )
            }
            HistoryUpdate::Failed { error } => ("state = 'failed', error = ?", vec![error.clone().into()]),
        };
        let only = match update {
            HistoryUpdate::Running { .. } => {
                "AND action IS NOT NULL AND state IN ('proposed', 'failed', 'interrupted')"
            }
            _ => "",
        };
        params.extend([now_ms().into(), id.into()]);
        let sql = format!("UPDATE history SET {set}, updated_at = ? WHERE id = ? {only}");
        let conn = self.conn.lock().await;
        let changed = conn.execute(&sql, params).await?;
        let entry = fetch(&conn, id)
            .await?
            .ok_or_else(|| missing(id))?;
        if changed == 0 {
            return Err(Error::InvalidArgument(format!(
                "history entry {id} has no action that can be run"
            )));
        }
        Ok(entry)
    }

    async fn get(&self, id: i64) -> Result<Option<HistoryEntry>> {
        let conn = self.conn.lock().await;
        fetch(&conn, id).await
    }

    async fn list(&self, query: &HistoryQuery) -> Result<Page<HistoryEntry>> {
        self.page(None, query).await
    }

    async fn search(&self, text: &str, query: &HistoryQuery) -> Result<Page<HistoryEntry>> {
        self.page(Some(text), query).await
    }

    async fn delete(&self, id: i64) -> Result<bool> {
        let conn = self.conn.lock().await;
        Ok(conn.execute("DELETE FROM history WHERE id = ?1", [id]).await? > 0)
    }

    async fn clear(&self) -> Result<u64> {
        let conn = self.conn.lock().await;
        Ok(conn.execute("DELETE FROM history WHERE true", ()).await?)
    }
}

fn missing(id: i64) -> Error {
    Error::NotFound(format!("history entry {id}"))
}

/// The JSON of a result. If it is too long, the start of that as a JSON string, and true.
fn shorten(result: &Value) -> Result<(String, bool)> {
    let text = serde_json::to_string(result)?;
    if text.len() <= MAX_RESULT {
        return Ok((text, false));
    }
    let start = &text[..text.floor_char_boundary(MAX_RESULT)];
    Ok((serde_json::to_string(start)?, true))
}

async fn fetch(conn: &Connection, id: i64) -> Result<Option<HistoryEntry>> {
    let sql = format!("SELECT {COLUMNS} FROM history h WHERE h.id = ?1");
    let mut rows = conn.query(&sql, [id]).await?;
    rows.next().await?.map(|row| entry_from_row(&row)).transpose()
}

fn entry_from_row(row: &Row) -> Result<HistoryEntry> {
    Ok(HistoryEntry {
        id: row.get(0)?,
        request: row.get(1)?,
        reply_to: row.get(2)?,
        state: state_from(row.get(3)?)?,
        plugin: row.get(4)?,
        action: row.get(5)?,
        input: json_from(row.get(6)?)?,
        result: json_from(row.get(7)?)?,
        result_cut: row.get::<i64>(8)? != 0,
        error: row.get(9)?,
        created_at: row.get(10)?,
        updated_at: row.get(11)?,
    })
}

fn state_from(text: String) -> Result<HistoryState> {
    Ok(serde_json::from_value(Value::String(text))?)
}

fn json_from<T: DeserializeOwned>(text: Option<String>) -> Result<Option<T>> {
    Ok(text.map(|text| serde_json::from_str(&text)).transpose()?)
}
