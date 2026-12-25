//! Query helpers shared by the managers that store their data in libSQL.

use libsql::{Connection, Value as SqlValue};

use crate::docs::MAX_PAGE_SIZE;
use crate::{Error, Result};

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
