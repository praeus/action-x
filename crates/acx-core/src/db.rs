//! Query helpers shared by the managers that store their data in libSQL.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use libsql::{Connection, Database, Value as SqlValue};

use crate::docs::MAX_PAGE_SIZE;
use crate::{Error, Result};

/// Open (or create) a database file. Keep the database for as long as the connection.
pub async fn open(path: &Path) -> Result<(Database, Connection)> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            tokio::fs::create_dir_all(parent).await?;
        }
    }
    let db = libsql::Builder::new_local(path).build().await?;
    let conn = connect(&db).await?;
    // PRAGMAs that report a value return a row, so go through query().
    conn.query("PRAGMA journal_mode = WAL", ()).await?;
    Ok((db, conn))
}

/// A private, throwaway in-memory database.
pub async fn open_in_memory() -> Result<(Database, Connection)> {
    let db = libsql::Builder::new_local(":memory:").build().await?;
    let conn = connect(&db).await?;
    Ok((db, conn))
}

async fn connect(db: &Database) -> Result<Connection> {
    let conn = db.connect()?;
    conn.query("PRAGMA busy_timeout = 5000", ()).await?;
    conn.execute("PRAGMA foreign_keys = ON", ()).await?;
    Ok(conn)
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}

pub fn page_size(limit: u32) -> Result<u32> {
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
pub fn fts_query(text: &str) -> Option<String> {
    let words = quoted_words(text)?;
    Some(format!("{}*", words.join(" ")))
}

/// Like [`fts_query`], but any one of the words is enough, and none is a prefix.
pub fn fts_query_any(text: &str) -> Option<String> {
    Some(quoted_words(text)?.join(" OR "))
}

fn quoted_words(text: &str) -> Option<Vec<String>> {
    let words: Vec<String> = text
        .split_whitespace()
        .map(|w| format!("\"{}\"", w.replace('"', "\"\"")))
        .collect();
    (!words.is_empty()).then_some(words)
}

pub async fn count(conn: &Connection, sql: &str, params: Vec<SqlValue>) -> Result<u64> {
    let mut rows = conn.query(sql, params).await?;
    let row = rows.next().await?.expect("count(*) returns a row");
    Ok(row.get::<i64>(0)? as u64)
}

pub fn is_constraint(e: &libsql::Error, kind: &str) -> bool {
    let msg = e.to_string();
    msg.contains("constraint failed") && msg.contains(kind)
}
