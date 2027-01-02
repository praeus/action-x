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
    // The whole text has 3000 tokens, give or take one.
    assert_eq!(t.llm.start_of(&long, 4000).await.unwrap(), long);
    let start = t.llm.start_of(&long, 1000).await.unwrap();
    assert!(start.ends_with("x …") && (900..1100).contains(&start.len()), "{}", start.len());
    assert_eq!(t.llm.models().await.unwrap().context_size, Some(4096));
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

/// Waits until the files in the models folder are these, with `/` in their paths.
async fn until_files(t: &Setup, expected: &[&str]) {
    let models = t.dir.path().join("models");
    let mut files = Vec::new();
    for _ in 0..500 {
        files.clear();
        for folder in ["", "added/"] {
            for entry in std::fs::read_dir(models.join(folder)).into_iter().flatten().flatten() {
                if entry.path().is_file() {
                    files.push(format!("{folder}{}", entry.file_name().to_string_lossy()));
                }
            }
        }
        files.sort();
        if files == expected {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("expected {expected:?}, found {files:?}");
}

const SMALL: &str = "Qwen3.5-2B-Q4_K_M.gguf";
const MIDDLE: &str = "Qwen3.5-4B-Q4_K_M.gguf";

#[tokio::test]
async fn only_the_chosen_model_is_kept() {
    let t = setup("a", false).await;
    t.until_ready("a").await;
    let models = t.dir.path().join("models");
    for file in [SMALL, MIDDLE, "added/remote.gguf", "speech.onnx"] {
        downloaded(&models.join(file));
    }
    std::fs::write(models.join("Qwen3.5-9B-Q4_K_M.gguf.v1.1.part"), "?").unwrap();

    // Nothing is deleted for a model that does not work.
    t.choose("broken").await;
    t.until("broken", |s, _, problem| s.is_ready() && problem.is_some()).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(models.join(SMALL).exists());

    t.choose("qwen3.5-4b").await;
    t.until_ready("qwen3.5-4b").await;
    until_files(&t, &[MIDDLE, "speech.onnx"]).await;
    downloaded(&models.join("added/remote.gguf"));
    t.choose("remote").await;
    t.until_ready("remote").await;
    until_files(&t, &["added/remote.gguf", "speech.onnx"]).await;
    // The user's own files stay.
    t.choose("b").await;
    t.until_ready("b").await;
    until_files(&t, &["speech.onnx"]).await;
    assert!(t.dir.path().join("a.gguf").exists() && t.dir.path().join("b.gguf").exists());
}

#[tokio::test]
async fn a_copied_model_is_kept_until_it_was_used_or_forgotten() {
    let t = setup("a", false).await;
    t.until_ready("a").await;
    let models = t.dir.path().join("models");
    let copy = |id: &str| {
        let path = models.join(format!("added/{id}.gguf"));
        downloaded(&path);
        json!({"id": id, "name": id, "source": {"file": path}})
    };
    let b = t.settings.get().await.unwrap().llm.custom_models[1].clone();
    let (one, two) = (copy("one"), copy("two"));
    t.update(json!({"custom_models": [b, one, two]})).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    until_files(&t, &["added/one.gguf", "added/two.gguf"]).await;
    t.choose("one").await;
    t.until_ready("one").await;
    t.choose("b").await;
    t.until_ready("b").await;
    until_files(&t, &["added/two.gguf"]).await;
    // Taken off the list, without a change of the chosen model.
    t.update(json!({"custom_models": [b]})).await;
    until_files(&t, &[]).await;
}

#[tokio::test]
async fn a_reset_deletes_the_added_models() {
    let t = setup("remote", false).await;
    let models = t.dir.path().join("models");
    // Either of these can be the automatic choice.
    let own = if cfg!(target_os = "android") { SMALL } else { MIDDLE };
    downloaded(&models.join("added/remote.gguf"));
    t.llm.download().await.unwrap();
    t.choose("a").await;
    t.choose("remote").await;
    t.until_ready("remote").await;
    downloaded(&models.join(own));
    t.settings.update(json!({"llm": {"gpu_layers": 0}})).await.unwrap();
    until_files(&t, &["added/remote.gguf"]).await;
    downloaded(&models.join(own));
    t.settings.reset().await.unwrap();
    t.until("reset", |s, id, _| s.is_ready() && id != Some("remote")).await;
    until_files(&t, &[own]).await;
}

#[tokio::test]
async fn forgotten_models_are_deleted_at_the_start() {
    let dir = tempfile::tempdir().unwrap();
    for file in ["added/old.gguf", "added/old.gguf.v1.1.part", "added/new.gguf.v1.1.part", "added/notes.txt"] {
        downloaded(&dir.path().join("models").join(file));
    }
    let a = dir.path().join("a.gguf");
    downloaded(&a);
    let settings = LocalSettingsManager::open_in_memory().await.unwrap();
    let models = json!([
        {"id": "a", "name": "a", "source": {"file": a}},
        {"id": "new", "name": "new", "source": {"url": "https://127.0.0.1:9/x"}},
    ]);
    // `new` cannot be downloaded, so only the start can have deleted anything.
    settings.update(json!({"llm": {"model": "new", "custom_models": models}})).await.unwrap();
    let mut config = LlmConfig::new(dir.path().join("models"));
    config.ask_before_download = true;
    let llm = LocalLLMManager::start_with(config, settings.subscribe());
    let t = Setup { settings, llm, dir };
    until_files(&t, &["added/new.gguf.v1.1.part", "added/notes.txt"]).await;
}
