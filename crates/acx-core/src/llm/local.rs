//! [`LLMManager`] on llama.cpp.
//!
//! A tokio task owns the model. On start it downloads the GGUF file if it is
//! missing, and loads it. A thread of the blocking pool then runs the requests, which
//! are queued on a channel, one at a time. That keeps the (large) model in memory
//! once, serializes access to it, and lets all requests share one context.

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
use super::{GenerateOptions, LLMManager, TokenStream};
use crate::models::{check_downloaded, wait_ready, Consent};
use crate::{Error, ModelFile, ModelStatus, Result};

const SERVICE: &str = "llm";
const BATCH: usize = 512;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LlmConfig {
    /// Where model files are kept (and downloaded to).
    pub model_dir: PathBuf,
    /// The GGUF model. `None` picks one of the default models: the
    /// [`large_model`](Self::large_model) if it can run on a graphics card, else the
    /// [`default_model`](Self::default_model).
    pub model: Option<ModelFile>,
    /// Context window in tokens (prompt + response). Capped at what the model
    /// was trained for.
    pub context_size: u32,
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

impl LlmConfig {
    /// Qwen3.5 4B (Q4_K_M, ~2.7 GB) on desktop. On Android Qwen3.5 2B (Q4_K_M,
    /// ~1.3 GB), which makes more mistakes: on a recent phone it takes some 7 seconds
    /// per request, and the 4B nearly 20.
    pub fn default_model() -> ModelFile {
        if cfg!(target_os = "android") {
            ModelFile::new(
                "https://huggingface.co/unsloth/Qwen3.5-2B-GGUF/resolve/main/Qwen3.5-2B-Q4_K_M.gguf",
                "Qwen3.5-2B-Q4_K_M.gguf",
            )
            .with_size(1_300_000_000)
        } else {
            ModelFile::new(
                "https://huggingface.co/unsloth/Qwen3.5-4B-GGUF/resolve/main/Qwen3.5-4B-Q4_K_M.gguf",
                "Qwen3.5-4B-Q4_K_M.gguf",
            )
            .with_size(2_700_000_000)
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
            context_size: 4096,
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
    options: GenerateOptions,
    out: mpsc::Sender<Result<String>>,
}

pub struct LocalLLMManager {
    requests: mpsc::Sender<Request>,
    status: watch::Receiver<ModelStatus>,
    consent: Arc<Consent>,
}

impl LocalLLMManager {
    /// Start the model task: download and load in the background, then serve
    /// requests. Returns immediately; must be called inside a tokio runtime.
    pub fn start(config: LlmConfig) -> Self {
        let (status_tx, status) = watch::channel(ModelStatus::Pending);
        let (requests, rx) = mpsc::channel(64);
        let consent = Arc::new(Consent::new(config.ask_before_download));
        tokio::spawn(run(config, consent.clone(), status_tx, rx));
        Self { requests, status, consent }
    }
}

#[async_trait]
impl LLMManager for LocalLLMManager {
    async fn status(&self) -> ModelStatus {
        self.status.borrow().clone()
    }

    async fn download(&self) -> Result<()> {
        self.consent.give(&self.status.borrow());
        Ok(())
    }

    async fn wait_ready(&self) -> Result<()> {
        wait_ready(self.status.clone(), SERVICE).await
    }

    async fn prompt_stream(&self, prompt: &str, options: GenerateOptions) -> Result<TokenStream> {
        check_downloaded(&self.status.borrow())?;
        let (out, rx) = mpsc::channel(64);
        self.requests
            .send(Request {
                prompt: prompt.to_owned(),
                options,
                out,
            })
            .await
            .map_err(|_| Error::ServiceStopped(SERVICE))?;
        Ok(Box::pin(ReceiverStream::new(rx)))
    }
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

async fn run(
    config: LlmConfig,
    consent: Arc<Consent>,
    status: watch::Sender<ModelStatus>,
    mut requests: mpsc::Receiver<Request>,
) {
    let model = match open(&config, &consent, &status).await {
        Ok(model) => model,
        Err(e) => {
            tracing::error!("llm failed to load: {e}");
            let error = e.to_string();
            status.send_replace(ModelStatus::Failed { error: error.clone() });
            while let Some(request) = requests.recv().await {
                let refusal = Error::ModelUnavailable(error.clone());
                let _ = request.out.send(Err(refusal)).await;
            }
            return;
        }
    };
    status.send_replace(ModelStatus::Ready);
    let served = tokio::task::spawn_blocking(move || serve(&model, &config, requests));
    if let Err(e) = served.await {
        tracing::error!("llm stopped: {e}");
    }
}

/// Load the model that `config` names, or one of the default ones.
async fn open(
    config: &LlmConfig,
    consent: &Consent,
    status: &watch::Sender<ModelStatus>,
) -> Result<LlamaModel> {
    device::check_processor()?;
    if let Some(model) = &config.model {
        return fetch_and_load(config, model, false, consent, status).await;
    }
    let room = || {
        backend();
        GraphicsCard::find().is_some_and(|card| card.has_room_for(LARGE_MODEL_SIZE))
    };
    // Starting the graphics driver takes a while.
    if config.gpu_layers != Some(0) && blocking(room).await? {
        // Without the card this one is too slow, and it may not even have been downloaded.
        match fetch_and_load(config, &LlmConfig::large_model(), true, consent, status).await {
            Err(e) => tracing::warn!("using the smaller model: {e}"),
            loaded => return loaded,
        }
    }
    fetch_and_load(config, &LlmConfig::default_model(), false, consent, status).await
}

/// Load a model, which is downloaded first if its file is missing. With `card_only` this
/// fails if it cannot run on the graphics card.
async fn fetch_and_load(
    config: &LlmConfig,
    model: &ModelFile,
    card_only: bool,
    consent: &Consent,
    status: &watch::Sender<ModelStatus>,
) -> Result<LlamaModel> {
    let files = std::slice::from_ref(model);
    let paths = consent.ensure_files(files, &config.model_dir, status).await?;
    let path = paths.into_iter().next().expect("one path for one file");
    status.send_replace(ModelStatus::Loading);
    let config = config.clone();
    blocking(move || load(&config, &path, card_only)).await?
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(work).await.map_err(llm_err)
}

fn load(config: &LlmConfig, path: &Path, card_only: bool) -> Result<LlamaModel> {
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
        if card.is_some() {
            // This needs graphics memory as well.
            warm_up(&mut new_context(&model, config)?)?;
        }
        Ok(model)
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
    config.context_size.min(model.n_ctx_train()).max(64)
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
    let Request {
        prompt,
        options,
        out,
    } = request;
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
    fn utf8_buffer_holds_partial_characters() {
        let bytes = "héllo".as_bytes();
        let mut buf = Utf8Buffer::default();
        assert_eq!(buf.push(&bytes[..2]), "h"); // 'é' is split
        assert_eq!(buf.push(&bytes[2..]), "éllo");
        assert_eq!(buf.finish(), "");
    }
}
