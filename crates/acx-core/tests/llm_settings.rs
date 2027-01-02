//! LocalLLMManager when the settings change, with a tiny model and without the internet.
#![cfg(feature = "llm")]

mod common;
#[path = "common/tiny_model.rs"]
mod tiny_model;

use std::path::Path;
use std::time::Duration;

use acx_core::llm::{LlmConfig, LocalLLMManager};
use acx_core::{
    Error, GenerateOptions, LLMManager, LocalSettingsManager, ModelStatus, SettingsManager,
};
use serde_json::{json, Value};

struct Setup {
    settings: LocalSettingsManager,
    llm: LocalLLMManager,
    dir: tempfile::TempDir,
}

/// With the models `a` and `b`, which exist, `broken`, which does not load, and `remote`,
/// which cannot be downloaded.
async fn setup(model: &str, ask: bool) -> Setup {
    let dir = tempfile::tempdir().unwrap();
    for name in ["a.gguf", "b.gguf"] {
        std::fs::write(dir.path().join(name), tiny_model::gguf()).unwrap();
    }
    std::fs::write(dir.path().join("broken.gguf"), "?").unwrap();
    let file = |id: &str| {
        let path = dir.path().join(format!("{id}.gguf"));
        json!({"id": id, "name": id, "source": {"file": path}})
    };
    let settings = LocalSettingsManager::open_in_memory().await.unwrap();
    let remote = json!({"id": "remote", "name": "Remote", "source": {"url": "https://127.0.0.1:9/x"}, "size": 7});
    let models = [file("a"), file("b"), file("broken"), remote];
    settings.update(json!({"llm": {"model": model, "custom_models": models}})).await.unwrap();
    let mut config = LlmConfig::new(dir.path().join("models"));
    config.ask_before_download = ask;
    let llm = LocalLLMManager::start_with(config, settings.subscribe());
    Setup { settings, llm, dir }
}

impl Setup {
    async fn choose(&self, model: &str) {
        self.update(json!({"model": model})).await;
    }

    async fn update(&self, llm: Value) {
        self.settings.update(json!({ "llm": llm })).await.unwrap();
    }

    /// Wait until the status and the model in use are as expected.
    async fn until(&self, what: &str, test: impl Fn(&ModelStatus, Option<&str>, Option<&str>) -> bool) {
        let mut last = None;
        for _ in 0..1000 {
            let (models, status) = (self.llm.models().await.unwrap(), self.llm.status().await);
            if test(&status, models.active.as_deref(), models.problem.as_deref()) {
                return;
            }
            last = Some((status, models.active, models.problem));
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("never {what}: {last:?}");
    }

    async fn until_ready(&self, model: &str) {
        let ready = |s: &ModelStatus, id: Option<&str>, problem: Option<&str>| {
            s.is_ready() && id == Some(model) && problem.is_none()
        };
        self.until(model, ready).await;
    }

    async fn ask(&self) -> acx_core::Result<String> {
        let options = GenerateOptions::deterministic().choices(["yes".to_owned()]);
        self.llm.prompt("?", options).await
    }
}

fn downloaded(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, tiny_model::gguf()).unwrap();
}

#[tokio::test]
async fn another_model_is_loaded_while_running() {
    let t = setup("a", false).await;
    t.until_ready("a").await;
    assert_eq!(t.ask().await.unwrap(), "yes");
    // Requests made before, while and after the change are all answered.
    let (first, _, second) = tokio::join!(t.ask(), t.choose("b"), t.ask());
    assert_eq!((first.unwrap(), second.unwrap()), ("yes".into(), "yes".into()));
    t.until_ready("b").await;
    assert_eq!(t.ask().await.unwrap(), "yes");

    // Other settings of the model count at once too. The prompt has more than 1000 tokens.
    let long = "x".repeat(3000);
    let options = || GenerateOptions::deterministic().choices(["yes".to_owned()]);
    assert_eq!(t.llm.prompt(&long, options()).await.unwrap(), "yes");
    t.update(json!({"context_size": 2048, "threads": 1})).await;
    let error = t.llm.prompt(&long, options()).await.unwrap_err();
    assert!(error.to_string().contains("2048"), "{error}");
}

#[tokio::test]
async fn a_model_that_does_not_load_is_replaced_by_the_one_before() {
    let t = setup("a", false).await;
    t.until_ready("a").await;
    for (bad, reason) in [("broken", "broken.gguf"), ("none", "no model `none`"), ("remote", "download failed")] {
        t.choose(bad).await;
        t.until(bad, |s, id, problem| {
            s.is_ready() && id == Some("a") && problem.is_some_and(|p| p.contains(reason))
        })
        .await;
        assert_eq!(t.ask().await.unwrap(), "yes");
    }
    t.choose("broken").await;
    t.until("broken", |s, _, problem| s.is_ready() && problem.is_some_and(|p| p.contains("broken"))).await;
    std::fs::write(t.dir.path().join("broken.gguf"), tiny_model::gguf()).unwrap();
    t.llm.download().await.unwrap();
    t.until_ready("broken").await;
}

#[tokio::test]
async fn without_a_model_before_it_fails_until_another_try() {
    let t = setup("broken", false).await;
    assert!(matches!(t.llm.wait_ready().await, Err(Error::ModelUnavailable(_))));
    assert!(matches!(t.ask().await, Err(Error::ModelUnavailable(_))));
    std::fs::write(t.dir.path().join("broken.gguf"), tiny_model::gguf()).unwrap();
    t.llm.download().await.unwrap();
    t.until_ready("broken").await;
    // Another choice also ends a failure.
    let t = setup("broken", false).await;
    assert!(t.llm.wait_ready().await.is_err());
    t.choose("b").await;
    t.until_ready("b").await;
}

#[tokio::test]
async fn a_model_that_waits_for_the_user_can_be_left() {
    let t = setup("a", true).await;
    t.until_ready("a").await;
    t.choose("remote").await;
    let waits = |s: &ModelStatus, _: Option<&str>, _: Option<&str>| {
        *s == ModelStatus::NotDownloaded { size: 7, error: None }
    };
    t.until("waiting", waits).await;
    assert!(matches!(t.ask().await, Err(Error::ModelUnavailable(_))));
    t.choose("b").await;
    t.until_ready("b").await;

    // Requests that came just before the change do not wait for the user either.
    t.choose("remote").await;
    let asked = tokio::time::timeout(Duration::from_secs(10), t.ask()).await;
    asked.expect("answered or refused").ok();
}

#[tokio::test]
async fn models_are_listed_and_deleted() {
    let t = setup("a", false).await;
    t.until_ready("a").await;
    let models = t.llm.models().await.unwrap();
    let ids: Vec<_> = models.items.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["qwen3.5-2b", "qwen3.5-4b", "qwen3.5-9b", "a", "b", "broken", "remote"]);
    assert_eq!(models.items.iter().map(|m| m.downloaded).collect::<Vec<_>>(), [
        false, false, false, true, true, true, false,
    ]);
    assert!(models.items[3].custom && !models.items[0].custom);
    assert_eq!(models.items[6].size, Some(7));

    assert!(matches!(t.llm.delete_model("a").await, Err(Error::InvalidArgument(_))));
    assert!(matches!(t.llm.delete_model("none").await, Err(Error::NotFound(_))));
    // Not in the models folder.
    assert!(!t.llm.delete_model("b").await.unwrap());
    assert!(t.dir.path().join("b.gguf").exists());
    assert!(!t.llm.delete_model("remote").await.unwrap());
    let path = t.dir.path().join("models/added/remote.gguf");
    downloaded(&path);
    let part = path.with_file_name("remote.gguf.v1.1.part");
    std::fs::write(&part, "?").unwrap();
    assert!(t.llm.delete_model("remote").await.unwrap());
    assert!(!path.exists() && !part.exists());

    // One that is there is used without a download.
    downloaded(&path);
    t.choose("remote").await;
    t.until_ready("remote").await;
}
