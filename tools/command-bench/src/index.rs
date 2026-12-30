//! Search as proposed: like the app's, but matching word forms and ignoring common words.

use acx_core::Action;
use libsql::{params, Connection, Database};

use crate::words::meaningful;

pub struct Index {
    conn: Connection,
    actions: Vec<Action>,
    _db: Database,
}

impl Index {
    pub async fn new(actions: Vec<Action>) -> Self {
        let db = libsql::Builder::new_local(":memory:").build().await.unwrap();
        let conn = db.connect().unwrap();
        conn.execute_batch(
            "CREATE VIRTUAL TABLE f USING fts5(name, description, phrases,
             tokenize = 'porter unicode61 remove_diacritics 2')",
        )
        .await
        .unwrap();
        for (n, a) in actions.iter().enumerate() {
            let row = params![n as i64, a.name.as_str(), a.spec.description.as_str(), a.spec.phrases.join(" ")];
            conn.execute("INSERT INTO f (rowid, name, description, phrases) VALUES (?, ?, ?, ?)", row)
                .await
                .unwrap();
        }
        Self { conn, actions, _db: db }
    }

    pub async fn search(&self, text: &str) -> Vec<Action> {
        let words: Vec<_> = meaningful(text).iter().map(|w| format!("\"{w}\"")).collect();
        if words.is_empty() {
            return Vec::new();
        }
        let sql = "SELECT rowid FROM f WHERE f MATCH ? ORDER BY bm25(f, 2.0, 1.0, 4.0), name LIMIT 20";
        let mut rows = self.conn.query(sql, [words.join(" OR ")]).await.unwrap();
        let mut found = Vec::new();
        while let Some(row) = rows.next().await.unwrap() {
            found.push(self.actions[row.get::<i64>(0).unwrap() as usize].clone());
        }
        found
    }
}
