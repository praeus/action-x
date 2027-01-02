//! LocalHistoryManager, and the plugin that surfaces it.

use std::sync::Arc;

use acx_core::plugins::HistoryPlugin;
use acx_core::{
    Error, HistoryManager, HistoryQuery, HistoryState, HistoryUpdate, LocalActionManager,
    LocalDocManager, LocalHistoryManager, LocalPluginManager, PluginManager, PluginSettings,
};
use serde_json::{json, Map, Value};

async fn new() -> LocalHistoryManager {
    LocalHistoryManager::open_in_memory().await.unwrap()
}

fn proposed(input: Value) -> HistoryUpdate {
    HistoryUpdate::Proposed {
        plugin: "docs".into(),
        action: "get".into(),
        input: input.as_object().unwrap().clone(),
    }
}

/// Add an entry that is done.
async fn done(history: &LocalHistoryManager, request: &str, result: Value) -> i64 {
    let id = history.create(request, None).await.unwrap().id;
    history.update(id, proposed(json!({}))).await.unwrap();
    history.update(id, HistoryUpdate::Running { input: Map::new() }).await.unwrap();
    history.update(id, HistoryUpdate::Done { result }).await.unwrap();
    id
}

async fn found(history: &LocalHistoryManager, text: &str) -> Vec<i64> {
    let page = history.search(text, &HistoryQuery::default()).await.unwrap();
    page.items.into_iter().map(|entry| entry.id).collect()
}

#[tokio::test]
async fn entries_come_newest_first_in_pages() {
    let history = new().await;
    for n in 1..=5 {
        history.create(&format!("request {n}"), None).await.unwrap();
    }
    let query = HistoryQuery { offset: 1, limit: 2, ..Default::default() };
    let page = history.list(&query).await.unwrap();
    let requests: Vec<_> = page.items.iter().map(|entry| entry.request.as_str()).collect();
    assert_eq!((requests, page.total), (vec!["request 4", "request 3"], 5));
}

#[tokio::test]
async fn requests_inputs_results_and_errors_can_be_searched() {
    let history = new().await;
    let id = history.create("Get the café list", None).await.unwrap().id;
    assert_eq!(found(&history, "cafe").await, [id]);
    history.update(id, proposed(json!({"name": "breakfast", "deep": [{"n": 42}]}))).await.unwrap();
    assert_eq!(found(&history, "42 café break").await, [id]);
    history.update(id, HistoryUpdate::Failed { error: "the moon is full".into() }).await.unwrap();
    assert_eq!(found(&history, "moon").await, [id]);
    let input = json!({}).as_object().unwrap().clone();
    history.update(id, HistoryUpdate::Running { input }).await.unwrap();
    history.update(id, HistoryUpdate::Done { result: json!(["pancakes"]) }).await.unwrap();
    assert_eq!(found(&history, "pancakes").await, [id]);
    assert!(found(&history, "moon").await.is_empty());
    assert!(matches!(history.search(" ", &Default::default()).await, Err(Error::InvalidArgument(_))));
    assert!(history.delete(id).await.unwrap());
    assert!(found(&history, "pancakes").await.is_empty());
}

#[tokio::test]
async fn only_an_action_that_is_not_running_or_done_can_be_run() {
    let history = new().await;
    let id = history.create("x", None).await.unwrap().id;
    let run = || history.update(id, HistoryUpdate::Running { input: Map::new() });
    assert!(matches!(run().await, Err(Error::InvalidArgument(_))));
    history.update(id, proposed(json!({}))).await.unwrap();
    assert_eq!(run().await.unwrap().state, HistoryState::Running);
    assert!(matches!(run().await, Err(Error::InvalidArgument(_))));
    let answered = history.create("y", None).await.unwrap().id;
    history.update(answered, HistoryUpdate::Answered { text: "forty-two".into() }).await.unwrap();
    assert_eq!(found(&history, "forty").await, [answered]);
    let run = history.update(answered, HistoryUpdate::Running { input: Map::new() }).await;
    assert!(matches!(run, Err(Error::InvalidArgument(_))));
    let missing = history.update(99, HistoryUpdate::NoAction).await;
    assert!(matches!(missing, Err(Error::NotFound(_))));
}

#[tokio::test]
async fn a_long_result_is_cut() {
    let history = new().await;
    let id = done(&history, "x", json!("ä".repeat(50_000))).await;
    let entry = history.get(id).await.unwrap().unwrap();
    assert!(entry.result_cut);
    let kept = entry.result.unwrap().as_str().unwrap().len();
    assert!((65_000..=65_536).contains(&kept), "{kept}");
    let id = done(&history, "y", json!({"a": 1})).await;
    let entry = history.get(id).await.unwrap().unwrap();
    assert_eq!((entry.result, entry.result_cut), (Some(json!({"a": 1})), false));
}

#[tokio::test]
async fn deleting_an_entry_leaves_the_replies_to_it() {
    let history = new().await;
    let first = history.create("first", None).await.unwrap().id;
    let reply = history.create("reply", Some(first)).await.unwrap();
    assert_eq!(reply.reply_to, Some(first));
    assert!(history.delete(first).await.unwrap());
    assert!(!history.delete(first).await.unwrap());
    assert_eq!(history.get(reply.id).await.unwrap().unwrap().reply_to, None);
    assert!(matches!(history.create("x", Some(first)).await, Err(Error::NotFound(_))));
    assert_eq!(history.clear().await.unwrap(), 1);
    assert_eq!(history.list(&Default::default()).await.unwrap().total, 0);
    // No id is used twice, so a late reply cannot be to another entry.
    assert!(history.create("next", None).await.unwrap().id > reply.id);
}

#[tokio::test]
async fn it_shares_a_file_with_documents_and_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app.db");
    let (waiting, kept) = {
        let _docs = LocalDocManager::open(&path).await.unwrap();
        let history = LocalHistoryManager::open(&path).await.unwrap();
        let waiting = history.create("was being looked for", None).await.unwrap().id;
        (waiting, done(&history, "was done", json!(1)).await)
    };
    let history = LocalHistoryManager::open(&path).await.unwrap();
    let state = |entry: Option<acx_core::HistoryEntry>| entry.unwrap().state;
    assert_eq!(state(history.get(waiting).await.unwrap()), HistoryState::Interrupted);
    assert_eq!(state(history.get(kept).await.unwrap()), HistoryState::Done);
}

#[tokio::test]
async fn the_plugin_finds_finished_requests_only() {
    let history = Arc::new(new().await);
    let id = done(&history, "email Bob", json!("sent")).await;
    let asking = history.create("what did I ask about Bob?", None).await.unwrap().id;
    let actions = Arc::new(LocalActionManager::open(Vec::new()).await.unwrap());
    let plugins = LocalPluginManager::new(actions);
    let plugin = Arc::new(HistoryPlugin::new(history));
    plugins.load(plugin, PluginSettings::default()).await.unwrap();

    // By the assistant, which may do so by default.
    let run = |action: &'static str, input| plugins.exec_as_assistant("history", action, input, false);
    for (action, input) in [("list", json!({})), ("search", json!({"text": "bob"}))] {
        let page = run(action, input).await.unwrap();
        assert_eq!((&page["total"], &page["items"][0]["id"]), (&json!(1), &json!(id)));
        assert!(page["items"][0].get("result").is_none());
    }
    assert_eq!(run("get", json!({"id": id})).await.unwrap()["result"], "sent");
    assert_eq!(run("get", json!({"id": asking})).await.unwrap(), Value::Null);
}
