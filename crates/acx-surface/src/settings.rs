//! What the user can set in the app.

use std::path::PathBuf;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Error, Result};

/// All settings. What is left out has its default.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub llm: LlmSettings,
    pub transcription: TranscriptionSettings,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LlmSettings {
    /// [`AUTO_MODEL`](Self::AUTO_MODEL), or the `id` of a model that
    /// [`LLMManager::models`](crate::LLMManager::models) lists.
    pub model: String,
    /// Models that the user has added to the list.
    pub custom_models: Vec<CustomModel>,
    /// Context window in tokens: prompt and answer together. `None` for one that suits the
    /// model and where it runs.
    pub context_size: Option<u32>,
    /// Processor threads, or `None` for as many as suit the processor.
    pub threads: Option<u32>,
    /// Layers of the model to run on the graphics card, or `None` for all if they fit.
    /// Without effect in builds that do not support graphics cards.
    pub gpu_layers: Option<u32>,
}

impl LlmSettings {
    /// Picks a model that suits the device.
    pub const AUTO_MODEL: &str = "auto";
}

impl Default for LlmSettings {
    fn default() -> Self {
        Self {
            model: Self::AUTO_MODEL.into(),
            custom_models: Vec::new(),
            context_size: None,
            threads: None,
            gpu_layers: None,
        }
    }
}

/// A GGUF model that is not one of the app's own.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomModel {
    /// ASCII letters, digits, `-`, `_` and `.`. A downloaded model is
    /// kept under this name.
    pub id: String,
    /// For the user.
    pub name: String,
    pub source: ModelSource,
    /// In bytes, if known.
    #[serde(default)]
    pub size: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelSource {
    /// Downloaded into the models folder.
    Url(String),
    /// Used where it is.
    File(PathBuf),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TranscriptionSettings {
    /// One of [`LANGUAGES`](Self::LANGUAGES).
    pub language: String,
}

impl TranscriptionSettings {
    pub const LANGUAGES: [&str; 6] = ["auto", "en", "zh", "ja", "ko", "yue"];
}

impl Default for TranscriptionSettings {
    fn default() -> Self {
        Self {
            language: Self::LANGUAGES[0].into(),
        }
    }
}

impl Settings {
    /// Fails with `Validation` if a value makes no sense. Whether the chosen model exists
    /// is up to the [`LLMManager`](crate::LLMManager), which knows the app's own.
    pub fn validate(&self) -> Result<()> {
        let mut problems = Vec::new();
        let Self { llm, transcription } = self;
        // Finding an action needs about 2000 tokens.
        if llm.context_size.is_some_and(|size| !(2048..=262_144).contains(&size)) {
            problems.push("llm.context_size: has to be from 2048 to 262144".to_owned());
        }
        if llm.threads.is_some_and(|threads| !(1..=256).contains(&threads)) {
            problems.push("llm.threads: has to be from 1 to 256".to_owned());
        }
        if llm.gpu_layers.is_some_and(|layers| layers > 1000) {
            problems.push("llm.gpu_layers: has to be 1000 at most".to_owned());
        }
        for (n, model) in llm.custom_models.iter().enumerate() {
            let allowed = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
            let id = &model.id;
            if id.is_empty() || id.starts_with('.') || !id.chars().all(allowed) {
                problems.push(format!("llm.custom_models: {id:?} is not a valid id"));
            }
            let taken = llm.custom_models[..n].iter().any(|other| other.id == *id);
            if taken || id == LlmSettings::AUTO_MODEL {
                problems.push(format!("llm.custom_models: the id {id:?} is taken"));
            }
            match &model.source {
                ModelSource::Url(url) if !url.starts_with("https://") => {
                    problems.push(format!("llm.custom_models: {url:?} does not start with https://"));
                }
                ModelSource::File(path) if !path.is_absolute() => {
                    let path = path.display();
                    problems.push(format!("llm.custom_models: {path} is not a full path"));
                }
                _ => {}
            }
        }
        if !TranscriptionSettings::LANGUAGES.contains(&transcription.language.as_str()) {
            let language = &transcription.language;
            problems.push(format!("transcription.language: {language:?} is not supported"));
        }
        match problems.is_empty() {
            true => Ok(()),
            false => Err(Error::Validation(problems)),
        }
    }
}

/// Keeps the [`Settings`]. Only for the user, through the UI: no plugin surfaces this.
///
/// Models are loaded again when a setting of theirs changes, and the files of those that are
/// not chosen any more are deleted.
#[async_trait]
pub trait SettingsManager: Send + Sync {
    async fn get(&self) -> Result<Settings>;
    /// Change the settings that `patch` has, which is a JSON Merge Patch: for example
    /// `{"llm": {"threads": 4}}`. Null restores a default. Lists are replaced as a whole.
    /// Fails without changing anything if the result is not valid.
    async fn update(&self, patch: Value) -> Result<Settings>;
    /// Restore all defaults, which also forgets the models that the user added.
    async fn reset(&self) -> Result<Settings>;
}
