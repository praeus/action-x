//! LocalSettingsManager.

use acx_core::{Error, LocalSettingsManager, Settings, SettingsManager};
use serde_json::json;

async fn rows(path: &std::path::Path) -> Vec<(String, String)> {
    let db = libsql::Builder::new_local(path).build().await.unwrap();
    let conn = db.connect().unwrap();
    let mut rows = conn.query("SELECT key, value FROM setting ORDER BY key", ()).await.unwrap();
    let mut all = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        all.push((row.get(0).unwrap(), row.get(1).unwrap()));
    }
    all
}

#[tokio::test]
async fn only_what_differs_from_the_defaults_is_stored_and_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app.db");
    let settings = LocalSettingsManager::open(&path).await.unwrap();
    assert_eq!(settings.get().await.unwrap(), Settings::default());
    let changes = settings.subscribe();
    let patch = json!({"llm": {"threads": 4, "context_size": null}, "transcription": {"language": "en"}});
    let changed = settings.update(patch).await.unwrap();
    assert_eq!(changed.llm.threads, Some(4));
    assert_eq!(*changes.borrow(), changed);
    let stored = [("llm.threads", "4"), ("transcription.language", "\"en\"")];
    assert_eq!(rows(&path).await, stored.map(|(k, v)| (k.to_owned(), v.to_owned())));
    drop(settings);

    let settings = LocalSettingsManager::open(&path).await.unwrap();
    assert_eq!(settings.get().await.unwrap(), changed);
    let changed = settings.update(json!({"llm": {"threads": null}})).await.unwrap();
    assert_eq!(changed.llm.threads, None);
    assert_eq!(rows(&path).await.len(), 1);
    assert_eq!(settings.reset().await.unwrap(), Settings::default());
    assert!(rows(&path).await.is_empty());
}

#[tokio::test]
async fn invalid_settings_change_nothing() {
    let settings = LocalSettingsManager::open_in_memory().await.unwrap();
    let model = |id: &str, source| json!({"id": id, "name": "x", "source": source});
    let good = model("a", json!({"url": "https://x.example/a.gguf"}));
    for patch in [
        json!({"llm": {"threads": 0}}),
        json!({"llm": {"threads": 2, "context_size": 10}}),
        json!({"transcription": {"language": "xx"}}),
        json!({"llm": {"custom_models": [model("../a", good["source"].clone())]}}),
        json!({"llm": {"custom_models": [good, good]}}),
        json!({"llm": {"custom_models": [model("b", json!({"url": "file:///a"}))]}}),
        json!({"llm": {"custom_models": [model("b", json!({"file": "a.gguf"}))]}}),
    ] {
        let error = settings.update(patch.clone()).await.unwrap_err();
        assert!(matches!(error, Error::Validation(_)), "{patch}: {error}");
    }
    for patch in [json!({"llm": {"thread": 1}}), json!({"llm": {"threads": "x"}}), json!(1)] {
        let error = settings.update(patch.clone()).await.unwrap_err();
        assert!(matches!(error, Error::InvalidArgument(_)), "{patch}: {error}");
    }
    assert_eq!(settings.get().await.unwrap(), Settings::default());
    settings.update(json!({"llm": {"custom_models": [good]}})).await.unwrap();
}

#[tokio::test]
async fn a_stored_setting_that_is_not_understood_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app.db");
    drop(LocalSettingsManager::open(&path).await.unwrap());
    let db = libsql::Builder::new_local(&path).build().await.unwrap();
    db.connect().unwrap().execute_batch(
        "INSERT INTO setting VALUES ('llm.mood', '1', 0), ('llm.threads', '0', 0),
         ('llm.gpu_layers', '7', 0), ('other', '1', 0)",
    ).await.unwrap();
    let settings = LocalSettingsManager::open(&path).await.unwrap();
    let expected = json!({"llm": {"gpu_layers": 7}});
    let expected: Settings = serde_json::from_value(expected).unwrap();
    assert_eq!(settings.get().await.unwrap(), expected);
}
