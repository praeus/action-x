//! [`LLMManager`] on llama.cpp.
//!
//! A tokio task owns the model. On start it downloads the GGUF file if it is
//! missing, and loads it. A thread of the blocking pool then runs the requests, which
//! are queued on a channel, one at a time. That keeps the (large) model in memory
//! once, serializes access to it, and lets all requests share one context.
//!
//! When the settings ask for another model, the task finishes the current request, frees
//! the model and loads the other one. If that fails it goes back to the one before. Once it
//! works, the files of the models that are not chosen are deleted: see [`Tidy`].

use std::collections::HashSet;
use std::future::Future;
use std::num::NonZeroU32;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use llama_cpp_2::context::params::LlamaContextParams;
use llama_cpp_2::context::LlamaContext;
use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::{LlamaChatMessage, LlamaChatTemplate, LlamaModel};
use llama_cpp_2::sampling::LlamaSampler;
use llama_cpp_2::token::data::LlamaTokenData;
use llama_cpp_2::token::data_array::LlamaTokenDataArray;
use llama_cpp_2::token::LlamaToken;
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, watch};
use tokio_stream::wrappers::ReceiverStream;

use super::device::{self, GraphicsCard};
use super::grammar;
use super::{cut, hugging_face, FoundModel, GenerateOptions, LLMManager, LlmModels, ModelInfo, TokenStream};
use crate::models::{check_downloaded, wait_ready, Consent, Partial, NOT_DOWNLOADED};
use crate::settings::{LlmSettings, ModelSource, Settings};
use crate::{Error, ModelFile, ModelStatus, Result};

const SERVICE: &str = "llm";
const BATCH: usize = 512;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LlmConfig {
    /// Where model files are kept (and downloaded to).
    pub model_dir: PathBuf,
    /// The GGUF model. `None` picks one of the default models: the
    /// [`large_model`](Self::large_model) if it can run on a graphics card, else the
    /// [`default_model`](Self::default_model).
    pub model: Option<ModelFile>,
    /// Context window in tokens (prompt + response). Capped at what the model
    /// was trained for. `None` gives larger models a larger one: see [`context_sizes`].
    pub context_size: Option<u32>,
    /// CPU threads; `None` uses half the logical CPUs (1 to 8). Using every
    /// logical CPU makes llama.cpp's spinning thread pool fight the rest of
    /// the system: on an 8-thread laptop that was 100x slower than 4 threads.
    pub threads: Option<i32>,
    /// Layers to run on the graphics card, for builds with the feature `vulkan`.
    /// `None` runs all of them there if they fit in its free memory, else none.
    pub gpu_layers: Option<u32>,
    /// Have the user agree before a file is downloaded: see [`ModelStatus::NotDownloaded`].
    /// By default on Android, where it may cost them money.
    pub ask_before_download: bool,
}

/// About how many bytes [`LlmConfig::large_model`] has.
const LARGE_MODEL_SIZE: u64 = 5_700_000_000;

/// The ids of [`LlmConfig::large_model`] and [`LlmConfig::default_model`].
const LARGE_MODEL: &str = "qwen3.5-9b";
const DEFAULT_MODEL: &str = if cfg!(target_os = "android") { "qwen3.5-2b" } else { "qwen3.5-4b" };

impl LlmConfig {
    /// The models that the app knows, with an id and a name.
    fn models() -> Vec<(&'static str, &'static str, ModelFile)> {
        let mut models = vec![
            ("qwen3.5-2b", "Qwen3.5 2B", Self::model_2b()),
            ("qwen3.5-4b", "Qwen3.5 4B", Self::model_4b()),
        ];
        // No phone has the memory for it.
        if !cfg!(target_os = "android") {
            models.push((LARGE_MODEL, "Qwen3.5 9B", Self::large_model()));
        }
        models
    }

    fn model_2b() -> ModelFile {
        ModelFile::new(
            "https://huggingface.co/unsloth/Qwen3.5-2B-GGUF/resolve/main/Qwen3.5-2B-Q4_K_M.gguf",
            "Qwen3.5-2B-Q4_K_M.gguf",
        )
        .with_size(1_300_000_000)
    }

    fn model_4b() -> ModelFile {
        ModelFile::new(
            "https://huggingface.co/unsloth/Qwen3.5-4B-GGUF/resolve/main/Qwen3.5-4B-Q4_K_M.gguf",
            "Qwen3.5-4B-Q4_K_M.gguf",
        )
        .with_size(2_700_000_000)
    }

    /// Qwen3.5 4B (Q4_K_M, ~2.7 GB) on desktop. On Android Qwen3.5 2B (Q4_K_M,
    /// ~1.3 GB), which makes more mistakes: on a recent phone it takes some 7 seconds
    /// per request, and the 4B nearly 20.
    pub fn default_model() -> ModelFile {
        if cfg!(target_os = "android") {
            Self::model_2b()
        } else {
            Self::model_4b()
        }
    }

    /// Qwen3.5 9B (Q4_K_M, ~5.7 GB). It picks the right action more often than the 4B,
    /// but takes some 10 seconds per request without a graphics card.
    pub fn large_model() -> ModelFile {
        ModelFile::new(
            "https://huggingface.co/unsloth/Qwen3.5-9B-GGUF/resolve/main/Qwen3.5-9B-Q4_K_M.gguf",
            "Qwen3.5-9B-Q4_K_M.gguf",
        )
        .with_size(LARGE_MODEL_SIZE)
    }

    /// Qwen2.5 0.5B Instruct (Q4_K_M, ~490 MB). Quick to download, for tests, but it
    /// often picks the wrong action.
    pub fn small_model() -> ModelFile {
        ModelFile::new(
            "https://huggingface.co/Qwen/Qwen2.5-0.5B-Instruct-GGUF/resolve/main/qwen2.5-0.5b-instruct-q4_k_m.gguf",
            "qwen2.5-0.5b-instruct-q4_k_m.gguf",
        )
    }

    pub fn new(model_dir: impl Into<PathBuf>) -> Self {
        Self {
            model_dir: model_dir.into(),
            model: None,
            context_size: None,
            threads: None,
            gpu_layers: None,
            ask_before_download: cfg!(target_os = "android"),
        }
    }

    fn threads(&self) -> i32 {
        self.threads.unwrap_or_else(|| {
            std::thread::available_parallelism()
                .map(|n| (n.get() / 2).clamp(1, 8) as i32)
                .unwrap_or(4)
        })
    }
}

struct Request {
    prompt: String,
    work: Work,
    out: mpsc::Sender<Result<String>>,
}

enum Work {
    Generate(GenerateOptions),
    /// Give back as much of the start of the prompt as has so many tokens.
    Cut(u32),
}

impl Request {
    fn refuse(self, error: &str) {
        let _ = self.out.try_send(Err(Error::ModelUnavailable(error.to_owned())));
    }
}

pub struct LocalLLMManager {
    requests: mpsc::Sender<Request>,
    status: watch::Receiver<ModelStatus>,
    in_use: watch::Receiver<InUse>,
    consent: Arc<Consent>,
    config: LlmConfig,
    settings: Option<watch::Receiver<Settings>>,
}

/// Which model the task works with.
#[derive(Clone, Default)]
struct InUse {
    id: Option<String>,
    /// Why the chosen one is not.
    problem: Option<String>,
    /// Once it is loaded.
    context_size: Option<u32>,
}

impl LocalLLMManager {
    /// Start the model task: download and load in the background, then serve
    /// requests. Returns immediately; must be called inside a tokio runtime.
    pub fn start(config: LlmConfig) -> Self {
        Self::launch(config, None)
    }

    /// Like [`LocalLLMManager::start`], with the settings of the user, also when they
    /// change later. What `config` sets is for the settings that are left at `None`, and
    /// its model, if it has one, is used whatever the user chose.
    pub fn start_with(config: LlmConfig, settings: watch::Receiver<Settings>) -> Self {
        Self::launch(config, Some(settings))
    }

    fn launch(config: LlmConfig, settings: Option<watch::Receiver<Settings>>) -> Self {
        let (status_tx, status) = watch::channel(ModelStatus::Pending);
        let (in_use_tx, in_use) = watch::channel(InUse::default());
        let (requests, rx) = mpsc::channel(64);
        let consent = Arc::new(Consent::new(config.ask_before_download));
        let task = Task {
            config: config.clone(),
            settings: settings.clone(),
            consent: consent.clone(),
            status: status_tx,
            in_use: in_use_tx,
        };
        tokio::spawn(task.run(rx));
        Self { requests, status, in_use, consent, config, settings }
    }

    async fn request(&self, prompt: &str, work: Work) -> Result<mpsc::Receiver<Result<String>>> {
        check_downloaded(&self.status.borrow())?;
        let (out, rx) = mpsc::channel(64);
        let prompt = prompt.to_owned();
        self.requests
            .send(Request { prompt, work, out })
            .await
            .map_err(|_| Error::ServiceStopped(SERVICE))?;
        Ok(rx)
    }

    fn settings(&self) -> LlmSettings {
        self.settings.as_ref().map(|s| s.borrow().llm.clone()).unwrap_or_default()
    }
}

#[async_trait]
impl LLMManager for LocalLLMManager {
    async fn status(&self) -> ModelStatus {
        self.status.borrow().clone()
    }

    async fn download(&self) -> Result<()> {
        self.consent.give();
        Ok(())
    }

    async fn wait_ready(&self) -> Result<()> {
        wait_ready(self.status.clone(), SERVICE).await
    }

    async fn prompt_stream(&self, prompt: &str, options: GenerateOptions) -> Result<TokenStream> {
        let answer = self.request(prompt, Work::Generate(options)).await?;
        Ok(Box::pin(ReceiverStream::new(answer)))
    }

    async fn start_of(&self, text: &str, tokens: u32) -> Result<String> {
        let mut answer = self.request(text, Work::Cut(tokens)).await?;
        answer.recv().await.unwrap_or(Err(Error::ServiceStopped(SERVICE)))
    }

    async fn models(&self) -> Result<LlmModels> {
        let InUse { id, problem, context_size } = self.in_use.borrow().clone();
        let items = choices(&self.settings()).into_iter().map(|choice| ModelInfo {
            downloaded: choice.source.path(&self.config.model_dir).exists(),
            id: choice.id,
            name: choice.name,
            size: choice.size,
            custom: choice.custom,
        });
        Ok(LlmModels {
            items: items.collect(),
            active: id,
            problem,
            graphics_card: cfg!(feature = "vulkan"),
            context_size,
        })
    }

    async fn find_models(&self, link: &str) -> Result<Vec<FoundModel>> {
        hugging_face::find(link).await
    }

    async fn delete_model(&self, id: &str) -> Result<bool> {
        let settings = self.settings();
        if settings.model == id || self.in_use.borrow().id.as_deref() == Some(id) {
            return Err(Error::InvalidArgument(format!("the model `{id}` is in use")));
        }
        let choice = choices(&settings).into_iter().find(|choice| choice.id == id);
        let choice = choice.ok_or_else(|| Error::NotFound(format!("model `{id}`")))?;
        let path = choice.source.path(&self.config.model_dir);
        // A file of the user's.
        if !path.starts_with(&self.config.model_dir) {
            return Ok(false);
        }
        delete_file(&path).await
    }
}

/// Delete a model and what there is of an unfinished download. Returns whether it was there.
async fn delete_file(path: &Path) -> Result<bool> {
    Partial::discard(path).await;
    match tokio::fs::remove_file(path).await {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

/// The folder in the models folder for those that the user added: downloads, and on Android
/// copies of files.
const ADDED: &str = "added";

/// A model that the user can choose.
struct Choice {
    id: String,
    name: String,
    size: Option<u64>,
    custom: bool,
    source: Source,
}

#[derive(Clone, Debug, PartialEq)]
enum Source {
    Download(ModelFile),
    /// Used where it is.
    File(PathBuf),
}

impl Source {
    fn path(&self, model_dir: &Path) -> PathBuf {
        match self {
            Source::Download(file) => model_dir.join(&file.file_name),
            Source::File(path) => path.clone(),
        }
    }
}

/// The app's own models, and those that the user has added.
fn choices(settings: &LlmSettings) -> Vec<Choice> {
    let own = LlmConfig::models().into_iter().map(|(id, name, file)| Choice {
        id: id.into(),
        name: name.into(),
        size: Some(file.size),
        custom: false,
        source: Source::Download(file),
    });
    let added = settings.custom_models.iter().map(|model| Choice {
        id: model.id.clone(),
        name: model.name.clone(),
        size: model.size,
        custom: true,
        source: match &model.source {
            ModelSource::File(path) => Source::File(path.clone()),
            ModelSource::Url(url) => {
                let file = ModelFile::new(url, format!("{ADDED}/{}.gguf", model.id));
                Source::Download(file.with_size(model.size.unwrap_or(0)))
            }
        },
    });
    own.chain(added).collect()
}

fn backend() -> &'static LlamaBackend {
    static BACKEND: OnceLock<LlamaBackend> = OnceLock::new();
    BACKEND.get_or_init(|| {
        let mut backend = LlamaBackend::init().expect("llama.cpp backend initializes once");
        if std::env::var_os("LLAMA_LOG").is_none() {
            backend.void_logs();
        }
        backend
    })
}

/// What to load, and how.
#[derive(Clone, PartialEq)]
struct Plan {
    config: LlmConfig,
    /// `None` picks one of the default models.
    model: Option<Wanted>,
}

#[derive(Clone, PartialEq)]
struct Wanted {
    id: String,
    /// `None` if there is no such model.
    source: Option<Source>,
}

impl Plan {
    fn new(config: &LlmConfig, settings: Option<&LlmSettings>) -> Self {
        let mut config = config.clone();
        let mut model = config.model.clone().map(|file| Wanted {
            id: file.file_name.clone(),
            source: Some(Source::Download(file)),
        });
        if let Some(settings) = settings {
            config.context_size = settings.context_size.or(config.context_size);
            config.threads = settings.threads.map(|n| n as i32).or(config.threads);
            config.gpu_layers = settings.gpu_layers.or(config.gpu_layers);
            if model.is_none() && settings.model != LlmSettings::AUTO_MODEL {
                let id = settings.model.clone();
                let choice = choices(settings).into_iter().find(|choice| choice.id == id);
                let source = choice.map(|choice| choice.source);
                model = Some(Wanted { id, source });
            }
        }
        Self { config, model }
    }
}

/// Deletes the models that the user does not want any more, which can be gigabytes. A file
/// that was not downloaded or copied by the app is never touched.
struct Tidy {
    model_dir: PathBuf,
    /// What there was to choose from the last time.
    known: Vec<Choice>,
    /// Files that were loaded since the app started.
    used: HashSet<PathBuf>,
}

impl Tidy {
    /// Also deletes what is left of added models that are not in the settings any more: the
    /// app may have been closed before it got to that.
    async fn start(model_dir: &Path, settings: &LlmSettings) -> Self {
        let known = choices(settings);
        let added = model_dir.join(ADDED);
        let listed: Vec<_> = known.iter().map(|choice| choice.source.path(model_dir)).collect();
        let belongs = |path: &Path| {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            listed.iter().any(|file| {
                let file = file.file_name().unwrap_or_default().to_string_lossy();
                // `model.gguf.<version>.<random>.part`
                let rest = name.strip_prefix(&*file);
                rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
            })
        };
        if let Ok(mut entries) = tokio::fs::read_dir(&added).await {
            while let Ok(Some(entry)) = entries.next_entry().await {
                let path = entry.path();
                let model = path.extension().is_some_and(|e| ["gguf", "part", "tmp"].iter().any(|x| e == *x));
                if model && !belongs(&path) {
                    tracing::info!("deleting {}, which is not in the settings", path.display());
                    if let Err(e) = tokio::fs::remove_file(&path).await {
                        tracing::warn!("cannot delete {}: {e}", path.display());
                    }
                }
            }
        }
        Self { model_dir: model_dir.to_owned(), known, used: HashSet::new() }
    }

    fn used(&mut self, plan: &Plan) {
        if let Some(Wanted { source: Some(source), .. }) = &plan.model {
            self.used.insert(source.path(&self.model_dir));
        }
    }

    /// To be called when the model that `settings` ask for works.
    async fn run(&mut self, settings: &LlmSettings) {
        let now = choices(settings);
        let path = |choice: &Choice| choice.source.path(&self.model_dir);
        let wanted = |choice: &&Choice| match settings.model.as_str() {
            // Which of them is used depends on how full the graphics card is.
            LlmSettings::AUTO_MODEL => [LARGE_MODEL, DEFAULT_MODEL].contains(&choice.id.as_str()),
            id => choice.id == id,
        };
        // The same file can be written in several ways.
        let real = |path: PathBuf| std::fs::canonicalize(&path).unwrap_or(path);
        let keep: HashSet<_> = now.iter().filter(wanted).map(path).map(real).collect();
        let listed: HashSet<_> = now.iter().map(path).collect();
        let mut unwanted = HashSet::new();
        for choice in self.known.iter().chain(&now) {
            let path = path(choice);
            let ours = match choice.source {
                Source::Download(_) => true,
                // A copy that was just added has yet to be chosen.
                Source::File(_) => {
                    path.starts_with(self.model_dir.join(ADDED))
                        && (self.used.contains(&path) || !listed.contains(&path))
                }
            };
            if ours && !keep.contains(&real(path.clone())) {
                unwanted.insert(path);
            }
        }
        self.known = now;
        for path in unwanted {
            match delete_file(&path).await {
                Ok(true) => tracing::info!("deleted {}, which is not used any more", path.display()),
                Ok(false) => {}
                Err(e) => {
                    tracing::warn!("cannot delete {}: {e}", path.display());
                    continue;
                }
            }
            self.used.remove(&path);
        }
    }
}

/// How an attempt to open a model ended.
enum Opened {
    /// With the size of its context.
    Model(LlamaModel, u32),
    /// The user wants something else by now.
    Outdated,
    /// Nobody is there to use it.
    Abandoned,
}

/// Owns the model.
struct Task {
    config: LlmConfig,
    settings: Option<watch::Receiver<Settings>>,
    consent: Arc<Consent>,
    status: watch::Sender<ModelStatus>,
    in_use: watch::Sender<InUse>,
}

impl Task {
    fn plan(&self) -> Plan {
        let settings = self.settings.as_ref().map(|s| s.borrow().llm.clone());
        Plan::new(&self.config, settings.as_ref())
    }

    /// Resolves once the settings ask for something else than `plan`.
    async fn outdated(&self, plan: &Plan) {
        if let Some(mut settings) = self.settings.clone() {
            let differs = |s: &Settings| Plan::new(&self.config, Some(&s.llm)) != *plan;
            if settings.wait_for(differs).await.is_ok() {
                return;
            }
        }
        std::future::pending().await
    }

    async fn run(self, mut requests: mpsc::Receiver<Request>) {
        // The last one that could be loaded.
        let mut worked: Option<Plan> = None;
        // A model that the program itself asks for says nothing about the others.
        let mut tidy = match &self.settings {
            Some(settings) if self.config.model.is_none() => {
                let settings = settings.borrow().llm.clone();
                Some(Tidy::start(&self.config.model_dir, &settings).await)
            }
            _ => None,
        };
        'plans: loop {
            let plan = self.plan();
            self.in_use.send_replace(InUse::default());
            let back = worked.clone().filter(|worked| *worked != plan);
            let mut problem = None;
            let mut loaded = None;
            for attempt in std::iter::once(plan.clone()).chain(back) {
                match self.open(&attempt, &plan, &mut requests).await {
                    Ok(Opened::Model(model, context_size)) => {
                        self.in_use.send_modify(|in_use| in_use.context_size = Some(context_size));
                        loaded = Some((model, context_size, attempt));
                        break;
                    }
                    Ok(Opened::Outdated) => {
                        self.status.send_replace(ModelStatus::Pending);
                        continue 'plans;
                    }
                    Ok(Opened::Abandoned) => return,
                    Err(e) => {
                        tracing::error!("llm failed to load: {e}");
                        let problem = problem.get_or_insert(e.to_string());
                        self.in_use.send_modify(|in_use| in_use.problem = Some(problem.clone()));
                    }
                }
            }
            let again = self.consent.try_again();
            let goes_on = match loaded {
                Some((model, context_size, attempt)) => {
                    worked = Some(attempt.clone());
                    if let Some(tidy) = &mut tidy {
                        tidy.used(&attempt);
                    }
                    let tidy = tidy.as_mut().filter(|_| problem.is_none());
                    let again = async {
                        match problem {
                            Some(_) => again.await,
                            None => std::future::pending().await,
                        }
                    };
                    self.status.send_replace(ModelStatus::Ready);
                    let context_size = Some(context_size);
                    let config = LlmConfig { context_size, ..attempt.config };
                    self.serve(model, config, &plan, again, tidy, &mut requests).await
                }
                None => {
                    let error = problem.unwrap_or_default();
                    self.status.send_replace(ModelStatus::Failed { error: error.clone() });
                    self.refuse(&error, &plan, again, &mut requests).await
                }
            };
            if !goes_on {
                return;
            }
        }
    }

    /// Tidies up now, and whenever the settings change without asking for something else than
    /// `plan`. Never resolves.
    async fn keep_tidy(&self, plan: &Plan, tidy: Option<&mut Tidy>) {
        if let (Some(tidy), Some(mut settings)) = (tidy, self.settings.clone()) {
            loop {
                let llm = settings.borrow_and_update().llm.clone();
                if Plan::new(&self.config, Some(&llm)) == *plan {
                    tidy.run(&llm).await;
                }
                if settings.changed().await.is_err() {
                    break;
                }
            }
        }
        std::future::pending().await
    }

    /// Run requests until `again` or the settings ask for another model, and free this one.
    /// Meanwhile `tidy` deletes the others. Returns false if no more requests can come.
    async fn serve(
        &self,
        model: LlamaModel,
        config: LlmConfig,
        plan: &Plan,
        again: impl Future<Output = ()>,
        tidy: Option<&mut Tidy>,
        requests: &mut mpsc::Receiver<Request>,
    ) -> bool {
        let (next, queue) = mpsc::channel(1);
        let served = tokio::task::spawn_blocking(move || serve(&model, &config, queue));
        let mut again = std::pin::pin!(again);
        let mut outdated = std::pin::pin!(self.outdated(plan));
        let mut tidy = std::pin::pin!(self.keep_tidy(plan, tidy));
        let goes_on = loop {
            let request = async {
                let place = next.reserve().await.ok()?;
                Some((place, requests.recv().await?))
            };
            tokio::select! {
                biased;
                () = &mut outdated => break true,
                () = &mut again => break true,
                () = &mut tidy => {}
                request = request => match request {
                    Some((place, request)) => place.send(request),
                    None => break false,
                },
            }
        };
        if goes_on {
            self.status.send_replace(ModelStatus::Pending);
        }
        drop(next);
        if let Err(e) = served.await {
            tracing::error!("llm stopped: {e}");
        }
        goes_on
    }

    /// Like [`Task::serve`], without a model.
    async fn refuse(
        &self,
        error: &str,
        plan: &Plan,
        again: impl Future<Output = ()>,
        requests: &mut mpsc::Receiver<Request>,
    ) -> bool {
        let mut again = std::pin::pin!(again);
        let mut outdated = std::pin::pin!(self.outdated(plan));
        loop {
            tokio::select! {
                () = &mut outdated => break,
                () = &mut again => break,
                request = requests.recv() => match request {
                    Some(request) => request.refuse(error),
                    None => return false,
                },
            }
        }
        self.status.send_replace(ModelStatus::Pending);
        true
    }

    /// Load the model that `attempt` names, or one of the default ones. `plan` is what the
    /// user wants, which may be another one.
    async fn open(
        &self,
        attempt: &Plan,
        plan: &Plan,
        requests: &mut mpsc::Receiver<Request>,
    ) -> Result<Opened> {
        device::check_processor()?;
        let config = &attempt.config;
        if let Some(Wanted { id, source }) = &attempt.model {
            let missing = || Error::Llm(format!("there is no model `{id}`"));
            let source = source.as_ref().ok_or_else(missing)?;
            return self.fetch_and_load(config, id, source, false, plan, requests).await;
        }
        let room = || {
            backend();
            GraphicsCard::find().is_some_and(|card| card.has_room_for(LARGE_MODEL_SIZE))
        };
        // Starting the graphics driver takes a while.
        if config.gpu_layers != Some(0) && blocking(room).await? {
            let (id, source) = (LARGE_MODEL, Source::Download(LlmConfig::large_model()));
            // Without the card this one is too slow, and it may not even have been downloaded.
            match self.fetch_and_load(config, id, &source, true, plan, requests).await {
                Err(e) => tracing::warn!("using the smaller model: {e}"),
                opened => return opened,
            }
        }
        let (id, source) = (DEFAULT_MODEL, Source::Download(LlmConfig::default_model()));
        self.fetch_and_load(config, id, &source, false, plan, requests).await
    }

    /// Load a model, which is downloaded first if its file is missing. With `card_only` this
    /// fails if it cannot run on the graphics card.
    async fn fetch_and_load(
        &self,
        config: &LlmConfig,
        id: &str,
        source: &Source,
        card_only: bool,
        plan: &Plan,
        requests: &mut mpsc::Receiver<Request>,
    ) -> Result<Opened> {
        self.in_use.send_modify(|in_use| in_use.id = Some(id.to_owned()));
        if let Source::Download(file) = source {
            let files = std::slice::from_ref(file);
            let stop = self.outdated(plan);
            let fetched = self.consent.ensure_files(files, &config.model_dir, &self.status, stop);
            tokio::select! {
                fetched = fetched => match fetched {
                    Some(fetched) => fetched?,
                    None => return Ok(Opened::Outdated),
                },
                () = refuse_while_waiting(self.status.subscribe(), requests) => {
                    return Ok(Opened::Abandoned);
                }
            };
        }
        self.status.send_replace(ModelStatus::Loading);
        let (config, path) = (config.clone(), source.path(&config.model_dir));
        let loaded = blocking(move || load(&config, &path, card_only)).await?;
        loaded.map(|(model, context_size)| Opened::Model(model, context_size))
    }
}

/// Refuse requests while the user has yet to agree to a download: that can take forever.
/// Resolves if no more can come.
async fn refuse_while_waiting(
    mut status: watch::Receiver<ModelStatus>,
    requests: &mut mpsc::Receiver<Request>,
) {
    let waits = |s: &ModelStatus| matches!(s, ModelStatus::NotDownloaded { .. });
    while status.wait_for(waits).await.is_ok() {
        tokio::select! {
            request = requests.recv() => match request {
                Some(request) => request.refuse(NOT_DOWNLOADED),
                None => return,
            },
            _ = status.wait_for(|s| !waits(s)) => {}
        }
    }
    std::future::pending().await
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(work).await.map_err(llm_err)
}

/// The context window of a model of less than 2 GB, and the smallest one that is picked.
const SMALL_CONTEXT: u32 = 4096;

/// The context windows to try for a model of so many bytes, the largest first. It grows with
/// the model, as larger ones make more of a long text. `spare` is what is left on the graphics
/// card beside the model and a small context, of which each token takes `per_token`.
/// On the processor the small one is enough: there a 4B model takes over two minutes to read
/// 8192 tokens. Phones have no memory for more either.
fn context_sizes(model: u64, spare: Option<u64>, per_token: u64) -> Vec<u32> {
    let largest = match model {
        _ if spare.is_none() => SMALL_CONTEXT,
        ..2_000_000_000 => SMALL_CONTEXT,
        2_000_000_000..5_000_000_000 => 8192,
        _ => 16_384,
    };
    let fits = |size: &u32| {
        u64::from(size - SMALL_CONTEXT) * per_token <= spare.unwrap_or(0)
    };
    [16_384, 8192, SMALL_CONTEXT].into_iter().filter(|size| *size <= largest).filter(fits).collect()
}

/// The most bytes that a token can take in the context: a key and a value of 16-bit numbers in
/// each layer. Models such as Qwen3.5 keep them in some layers only.
fn bytes_per_token(model: &LlamaModel) -> u64 {
    let width = model.n_embd().max(0) as u64 / u64::from(model.n_head().max(1));
    u64::from(model.n_layer()) * u64::from(model.n_head_kv()) * width * 2 * 2
}

/// Returns the model and the size of its context.
fn load(config: &LlmConfig, path: &Path, card_only: bool) -> Result<(LlamaModel, u32)> {
    backend();
    let size = std::fs::metadata(path)?.len();
    let card = GraphicsCard::find().filter(|card| match config.gpu_layers {
        Some(layers) => layers > 0,
        None => card.has_room_for(size),
    });
    if card_only && card.is_none() {
        return Err(Error::Llm("the graphics card has no room for the model".into()));
    }
    let load_on = |card: Option<&GraphicsCard>| {
        let place = card.map_or("the processor", |card| &card.name);
        tracing::info!("loading {} on {place}", path.display());
        let params = device::params(card, config.gpu_layers)?;
        let model = LlamaModel::load_from_file(backend(), path, &params)
            .map_err(|e| Error::Llm(format!("loading {}: {e}", path.display())))?;
        // This needs memory as well.
        let sizes = match config.context_size {
            Some(size) => vec![size],
            None => {
                let spare = card.map(|card| card.spare(size));
                context_sizes(size, spare, bytes_per_token(&model))
            }
        };
        let mut problem = Error::Llm("there is no memory for the context".into());
        for size in sizes {
            let config = LlmConfig { context_size: Some(size), ..config.clone() };
            let context = new_context(&model, &config).and_then(|mut context| {
                if card.is_some() {
                    warm_up(&mut context)?;
                }
                Ok(())
            });
            match context {
                Ok(()) => {
                    let size = context_size(&model, &config);
                    tracing::info!("the context holds {size} tokens");
                    return Ok((model, size));
                }
                Err(e) => {
                    tracing::warn!("no context of {size} tokens: {e}");
                    problem = e;
                }
            }
        }
        Err(problem)
    };
    match load_on(card.as_ref()) {
        // Another program may have taken the memory.
        Err(e) if card.is_some() && config.gpu_layers.is_none() && !card_only => {
            tracing::warn!("the graphics card cannot be used: {e}");
            load_on(None)
        }
        loaded => loaded,
    }
}

fn new_context<'m>(model: &'m LlamaModel, config: &LlmConfig) -> Result<LlamaContext<'m>> {
    let threads = config.threads();
    let params = LlamaContextParams::default()
        .with_n_ctx(NonZeroU32::new(context_size(model, config)))
        .with_n_batch(BATCH as u32)
        .with_n_threads(threads)
        .with_n_threads_batch(threads);
    model.new_context(backend(), params).map_err(llm_err)
}

/// Use the graphics card once in each way that requests do. The first time that a program
/// does so the driver compiles its shaders, which can take half a minute, and the first
/// request would seem stuck.
fn warm_up(ctx: &mut LlamaContext) -> Result<()> {
    let mut batch = LlamaBatch::new(BATCH, 1);
    // Prompts of any length, and answers, which come token by token. The shaders for
    // multiplying matrices depend on the length, with limits such as 128 and 256.
    for length in [BATCH, 200, 100, 40, 1] {
        let length = length.min(ctx.n_ctx() as usize);
        batch.clear();
        for pos in 0..length {
            let is_last = pos + 1 == length;
            batch
                .add(LlamaToken::new(0), pos as i32, &[0], is_last)
                .map_err(llm_err)?;
        }
        ctx.clear_kv_cache();
        ctx.decode(&mut batch).map_err(llm_err)?;
        // The card works on its own until someone wants the result.
        let _ = ctx.get_logits_ith(batch.n_tokens() - 1);
    }
    Ok(())
}

fn context_size(model: &LlamaModel, config: &LlmConfig) -> u32 {
    config.context_size.unwrap_or(SMALL_CONTEXT).min(model.n_ctx_train()).max(64)
}

/// Run requests until no more can come.
fn serve(model: &LlamaModel, config: &LlmConfig, mut requests: mpsc::Receiver<Request>) {
    // Making a context takes a good part of a second on a graphics card, so it is kept.
    // After an error or a panic it is gone, and the next request makes a new one.
    let mut context = None;
    while let Some(request) = requests.blocking_recv() {
        let out = request.out.clone();
        let run = AssertUnwindSafe(|| generate(model, config, &mut context, request));
        let result = catch_unwind(run)
            .unwrap_or_else(|_| Err(Error::Llm("the model stopped unexpectedly".into())));
        if let Err(e) = result {
            let _ = out.blocking_send(Err(e));
        }
    }
}

pub(super) fn llm_err(e: impl std::fmt::Display) -> Error {
    Error::Llm(e.to_string())
}

fn format_prompt(model: &LlamaModel, prompt: &str, options: &GenerateOptions) -> Result<String> {
    if options.raw {
        return Ok(prompt.to_owned());
    }
    let mut messages = Vec::new();
    if let Some(system) = &options.system {
        messages.push(LlamaChatMessage::new("system".into(), system.clone()).map_err(llm_err)?);
    }
    messages.push(LlamaChatMessage::new("user".into(), prompt.to_owned()).map_err(llm_err)?);
    let template = match model.chat_template(None) {
        Ok(template) => template,
        Err(_) => LlamaChatTemplate::new("chatml").map_err(llm_err)?,
    };
    let mut text = model
        .apply_chat_template(&template, &messages, true)
        .map_err(llm_err)?;
    // llama.cpp does not run the template itself, which ends this way to have models
    // such as Qwen3.5 answer without thinking first.
    let thinks = |t: &str| t.contains("enable_thinking") && t.contains("<|im_start|>");
    if template.to_str().is_ok_and(thinks) {
        text.push_str("<think>\n\n</think>\n\n");
    }
    Ok(text)
}

/// Picks tokens, only from those that the grammar allows if there is one.
struct Picker {
    sampler: LlamaSampler,
    grammar: Option<LlamaSampler>,
}

impl Picker {
    fn new(model: &LlamaModel, options: &GenerateOptions) -> Result<Self> {
        let grammar = match (&options.json_schema, options.choices.as_slice()) {
            (None, []) => None,
            (Some(schema), []) => Some(grammar::from_schema(schema)?),
            (None, choices) => Some(grammar::from_choices(choices)?),
            (Some(_), _) => {
                return Err(Error::InvalidArgument(
                    "`json_schema` and `choices` exclude each other".into(),
                ))
            }
        };
        // llama.cpp refuses some, such as those with too many repetitions.
        let refused = |e| Error::InvalidSchema(format!("no grammar: {e}"));
        let grammar = grammar
            .map(|grammar| LlamaSampler::grammar(model, &grammar, "root").map_err(refused))
            .transpose()?;
        Ok(Self {
            sampler: sampler(options),
            grammar,
        })
    }

    fn pick(&mut self, logits: &[f32]) -> Result<LlamaToken> {
        let mut all = LlamaTokenDataArray::from_iter(
            (0..).zip(logits).map(|(id, &logit)| candidate(LlamaToken::new(id), logit)),
            false,
        );
        let Some(grammar) = &mut self.grammar else {
            return Self::choose(&mut self.sampler, all);
        };
        // Checking the whole vocabulary is slow, and most of the time the token that
        // the model wants is allowed.
        let wanted = Self::choose(&mut self.sampler, all.clone())?;
        let mut only = LlamaTokenDataArray::new(vec![candidate(wanted, 0.0)], false);
        grammar.apply(&mut only);
        if only.data[0].logit().is_finite() {
            return Ok(wanted);
        }
        grammar.apply(&mut all);
        all.data.retain(|token| token.logit().is_finite());
        if all.data.is_empty() {
            return Err(Error::Llm("the grammar allows no token".into()));
        }
        Self::choose(&mut self.sampler, all)
    }

    fn choose(sampler: &mut LlamaSampler, mut from: LlamaTokenDataArray) -> Result<LlamaToken> {
        sampler.apply(&mut from);
        from.selected_token()
            .ok_or_else(|| Error::Llm("no token was sampled".into()))
    }

    /// Go on to the next token. If the grammar did not allow this one, llama.cpp ends
    /// the program, so it has to come from [`Picker::pick`].
    fn accept(&mut self, token: LlamaToken) {
        self.sampler.accept(token);
        if let Some(grammar) = &mut self.grammar {
            grammar.accept(token);
        }
    }
}

fn candidate(token: LlamaToken, logit: f32) -> LlamaTokenData {
    LlamaTokenData::new(token, logit, 0.0)
}

fn sampler(options: &GenerateOptions) -> LlamaSampler {
    if options.temperature <= 0.0 {
        return LlamaSampler::greedy();
    }
    let seed = options.seed.unwrap_or_else(rand_seed);
    LlamaSampler::chain_simple([
        LlamaSampler::top_k(options.top_k.max(1)),
        LlamaSampler::top_p(options.top_p, 1),
        LlamaSampler::temp(options.temperature),
        LlamaSampler::dist(seed),
    ])
}

fn rand_seed() -> u32 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos() ^ d.as_secs() as u32)
        .unwrap_or(42)
}

/// Run one generation, sending text pieces to `request.out` as they decode.
/// Stops early if the receiver is dropped. Takes the context if there is one, and
/// leaves it for the next request unless this one fails.
fn generate<'m>(
    model: &'m LlamaModel,
    config: &LlmConfig,
    context: &mut Option<LlamaContext<'m>>,
    request: Request,
) -> Result<()> {
    let Request { prompt, work, out } = request;
    let options = match work {
        Work::Generate(options) => options,
        Work::Cut(tokens) => {
            let _ = out.blocking_send(Ok(start_of(model, &prompt, tokens)));
            return Ok(());
        }
    };
    let text = format_prompt(model, &prompt, &options)?;
    let vocab = model.vocab();
    let tokens = vocab.tokenize(text.as_bytes(), true, true);
    if tokens.is_empty() {
        return Err(Error::InvalidArgument("prompt is empty".into()));
    }

    let n_ctx = context_size(model, config);
    if tokens.len() as u32 >= n_ctx {
        return Err(Error::InvalidArgument(format!(
            "prompt is {} tokens; the context holds {n_ctx}",
            tokens.len()
        )));
    }
    let max_tokens = options.max_tokens.min(n_ctx - tokens.len() as u32);
    let mut picker = Picker::new(model, &options)?;

    let mut ctx = match context.take() {
        Some(mut ctx) => {
            ctx.clear_kv_cache();
            ctx
        }
        None => new_context(model, config)?,
    };

    // Feed the prompt in batches; only the last token needs logits.
    let mut batch = LlamaBatch::new(BATCH, 1);
    let last = tokens.len() - 1;
    for (chunk_index, chunk) in tokens.chunks(BATCH).enumerate() {
        batch.clear();
        for (i, token) in chunk.iter().enumerate() {
            let pos = chunk_index * BATCH + i;
            batch
                .add(*token, pos as i32, &[0], pos == last)
                .map_err(llm_err)?;
        }
        ctx.decode(&mut batch).map_err(llm_err)?;
    }

    let mut utf8 = Utf8Buffer::default();
    let mut pos = tokens.len() as i32;
    let mut finished = false;
    for _ in 0..max_tokens {
        let token = picker.pick(ctx.get_logits_ith(batch.n_tokens() - 1))?;
        if vocab.is_eog(token) {
            finished = true;
            break;
        }
        picker.accept(token);
        let piece = utf8.push(&vocab.token_to_piece(token, false, None));
        if !piece.is_empty() && out.blocking_send(Ok(piece)).is_err() {
            *context = Some(ctx);
            return Ok(()); // the caller stopped listening
        }
        batch.clear();
        batch.add(token, pos, &[0], true).map_err(llm_err)?;
        pos += 1;
        ctx.decode(&mut batch).map_err(llm_err)?;
    }
    *context = Some(ctx);
    let rest = utf8.finish();
    if !rest.is_empty() {
        let _ = out.blocking_send(Ok(rest));
    }
    if picker.grammar.is_some() && !finished {
        return Err(Error::Llm(format!(
            "the answer did not fit in {max_tokens} tokens"
        )));
    }
    Ok(())
}

/// See [`LLMManager::start_of`].
fn start_of(model: &LlamaModel, text: &str, tokens: u32) -> String {
    let vocab = model.vocab();
    // As `generate` reads a prompt.
    let all = vocab.tokenize(text.as_bytes(), false, true);
    let Some(kept) = all.get(..tokens as usize).filter(|kept| kept.len() < all.len()) else {
        return text.to_owned();
    };
    let bytes = kept.iter().map(|token| vocab.token_to_piece(*token, true, None).len()).sum();
    cut(text, bytes)
}

/// Tokens can end in the middle of a UTF-8 character; hold the partial bytes
/// back until the character is complete.
#[derive(Default)]
struct Utf8Buffer(Vec<u8>);

impl Utf8Buffer {
    fn push(&mut self, bytes: &[u8]) -> String {
        self.0.extend_from_slice(bytes);
        match std::str::from_utf8(&self.0) {
            Ok(s) => {
                let s = s.to_owned();
                self.0.clear();
                s
            }
            Err(e) if e.error_len().is_none() => {
                // Incomplete sequence at the end: emit the valid prefix.
                let valid = e.valid_up_to();
                let s = String::from_utf8_lossy(&self.0[..valid]).into_owned();
                self.0.drain(..valid);
                s
            }
            Err(_) => {
                // Invalid bytes: give up on them.
                let s = String::from_utf8_lossy(&self.0).into_owned();
                self.0.clear();
                s
            }
        }
    }

    fn finish(&mut self) -> String {
        let s = String::from_utf8_lossy(&self.0).into_owned();
        self.0.clear();
        s
    }
}

#[cfg(test)]
mod tests {
    use super::Utf8Buffer;

    #[test]
    fn larger_models_get_a_larger_context_if_the_card_has_room() {
        let (small, medium, large) = (1_300_000_000, 2_700_000_000, 5_700_000_000);
        let sizes = |model, spare| super::context_sizes(model, spare, 128 * 1024);
        assert_eq!(sizes(large, Some(4_000_000_000)), [16_384, 8192, 4096]);
        assert_eq!(sizes(large, Some(1_000_000_000)), [8192, 4096]);
        assert_eq!(sizes(large, Some(100_000_000)), [4096]);
        assert_eq!(sizes(medium, Some(4_000_000_000)), [8192, 4096]);
        assert_eq!(sizes(small, Some(4_000_000_000)), [4096]);
        assert_eq!(sizes(large, None), [4096]);
    }

    #[test]
    fn utf8_buffer_holds_partial_characters() {
        let bytes = "héllo".as_bytes();
        let mut buf = Utf8Buffer::default();
        assert_eq!(buf.push(&bytes[..2]), "h"); // 'é' is split
        assert_eq!(buf.push(&bytes[2..]), "éllo");
        assert_eq!(buf.finish(), "");
    }
}
