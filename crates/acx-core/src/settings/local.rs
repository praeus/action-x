//! [`SettingsManager`] on a local libSQL (SQLite) database.

use std::collections::BTreeMap;
use std::path::Path;

use async_trait::async_trait;
use libsql::{params, Connection, Database};
use serde_json::{json, Map, Value};
use tokio::sync::{watch, Mutex};

use super::{Settings, SettingsManager};
use crate::db::{self, now_ms};
use crate::{Error, Result};

/// A row for each setting that is not the default, such as `llm.threads`. So a better
/// default in a later version reaches everybody who has not chosen something else.
const MIGRATION: &str = "
CREATE TABLE IF NOT EXISTS setting (
    key        TEXT PRIMARY KEY NOT NULL,
    value      TEXT NOT NULL CHECK (json_valid(value)),
    updated_at INTEGER NOT NULL
)";

/// Local libSQL-backed [`SettingsManager`]. It can share its file with other managers.
pub struct LocalSettingsManager {
    conn: Mutex<Connection>,
    current: watch::Sender<Settings>,
    // Keeps the database open for the connection's lifetime.
    _db: Database,
}

impl LocalSettingsManager {
    /// Open (or create) a database file and bring its table up to date. A stored setting
    /// that this version does not understand is logged, and has its default.
    pub async fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::init(db::open(path.as_ref()).await?).await
    }

    /// A private, throwaway in-memory database. Handy for tests.
    pub async fn open_in_memory() -> Result<Self> {
        Self::init(db::open_in_memory().await?).await
    }

    async fn init((db, conn): (Database, Connection)) -> Result<Self> {
        conn.execute_batch(MIGRATION).await?;
        let mut settings = Settings::default();
        let mut rows = conn.query("SELECT key, value FROM setting ORDER BY key", ()).await?;
        while let Some(row) = rows.next().await? {
            let (key, value): (String, String) = (row.get(0)?, row.get(1)?);
            let with = serde_json::from_str(&value)
                .map_err(Error::from)
                .and_then(|value| patched(&settings, nested(&key, value)));
            match with {
                Ok(with) => settings = with,
                Err(e) => tracing::warn!("ignored the setting `{key}`: {e}"),
            }
        }
        drop(rows);
        Ok(Self {
            conn: Mutex::new(conn),
            current: watch::Sender::new(settings),
            _db: db,
        })
    }

    /// The settings, and news of every change.
    pub fn subscribe(&self) -> watch::Receiver<Settings> {
        self.current.subscribe()
    }

    async fn store(&self, conn: &Connection, settings: Settings) -> Result<Settings> {
        let (now, was) = (rows_of(&settings)?, rows_of(&self.current.borrow())?);
        let tx = conn.transaction().await?;
        for key in was.keys().filter(|key| !now.contains_key(*key)) {
            tx.execute("DELETE FROM setting WHERE key = ?1", [key.as_str()]).await?;
        }
        for (key, value) in now.iter().filter(|(key, value)| was.get(*key) != Some(value)) {
            tx.execute(
                "INSERT INTO setting (key, value, updated_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
                params![key.as_str(), value.to_string(), now_ms()],
            )
            .await?;
        }
        tx.commit().await?;
        self.current.send_replace(settings.clone());
        Ok(settings)
    }
}

#[async_trait]
impl SettingsManager for LocalSettingsManager {
    async fn get(&self) -> Result<Settings> {
        Ok(self.current.borrow().clone())
    }

    async fn update(&self, patch: Value) -> Result<Settings> {
        if !patch.is_object() {
            return Err(Error::InvalidArgument("the changes are not an object".into()));
        }
        let conn = self.conn.lock().await;
        let settings = patched(&self.current.borrow(), patch)?;
        self.store(&conn, settings).await
    }

    async fn reset(&self) -> Result<Settings> {
        let conn = self.conn.lock().await;
        // Also those that this version does not understand.
        conn.execute("DELETE FROM setting WHERE true", ()).await?;
        self.store(&conn, Settings::default()).await
    }
}

fn patched(settings: &Settings, patch: Value) -> Result<Settings> {
    let mut value = serde_json::to_value(settings)?;
    json_patch::merge(&mut value, &patch);
    let settings: Settings = serde_json::from_value(value)
        .map_err(|e| Error::InvalidArgument(format!("not a setting: {e}")))?;
    settings.validate()?;
    Ok(settings)
}

/// `{"llm": {"threads": 4}}` for `llm.threads`.
fn nested(key: &str, value: Value) -> Value {
    match key.split_once('.') {
        Some((group, name)) => json!({ group: { name: value } }),
        None => json!({ key: value }),
    }
}

/// The settings that are not the default, as they are stored.
fn rows_of(settings: &Settings) -> Result<BTreeMap<String, Value>> {
    let groups = |settings: &Settings| -> Result<Map<String, Value>> {
        Ok(serde_json::from_value(serde_json::to_value(settings)?)?)
    };
    let defaults = groups(&Settings::default())?;
    let mut rows = BTreeMap::new();
    for (group, values) in groups(settings)? {
        for (name, value) in values.as_object().into_iter().flatten() {
            if *value != defaults[&group][name] {
                rows.insert(format!("{group}.{name}"), value.clone());
            }
        }
    }
    Ok(rows)
}
