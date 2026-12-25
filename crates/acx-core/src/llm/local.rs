//! [`LLMManager`] on llama.cpp.
//!
//! A tokio task owns the model. On start it downloads the GGUF file if it is
//! missing and loads it, both off the async runtime. Requests are queued on a
//! channel and the task runs them one at a time on the blocking pool, which
//! keeps the (large) model in memory once and serializes access to it.

use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use llama_cpp_2::context::params::LlamaContextParams;
use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::params::LlamaModelParams;
use llama_cpp_2::model::{LlamaChatMessage, LlamaChatTemplate, LlamaModel};
use llama_cpp_2::sampling::LlamaSampler;
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, watch};
use tokio_stream::wrappers::ReceiverStream;

use super::{GenerateOptions, LLMManager, TokenStream};
use crate::models::{ensure_files, wait_ready};
use crate::{Error, ModelFile, ModelStatus, Result};

const SERVICE: &str = "llm";
const BATCH: usize = 512;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LlmConfig {
    /// Where model files are kept (and downloaded to).
    pub model_dir: PathBuf,
    /// The GGUF model.
    pub model: ModelFile,
    /// Context window in tokens (prompt + response). Capped at what the model
    /// was trained for.
    pub context_size: u32,
    /// CPU threads; `None` uses half the logical CPUs (1 to 8). Using every
    /// logical CPU makes llama.cpp's spinning thread pool fight the rest of
    /// the system: on an 8-thread laptop that was 100x slower than 4 threads.
    pub threads: Option<i32>,
    /// Layers to offload to the GPU, for builds with a GPU backend.
    pub gpu_layers: u32,
}

impl LlmConfig {
    /// Qwen2.5 0.5B Instruct (Q4_K_M, ~490 MB): small enough for phones.
    pub fn default_model() -> ModelFile {
        ModelFile::new(
            "https://huggingface.co/Qwen/Qwen2.5-0.5B-Instruct-GGUF/resolve/main/qwen2.5-0.5b-instruct-q4_k_m.gguf",
            "qwen2.5-0.5b-instruct-q4_k_m.gguf",
        )
    }

    pub fn new(model_dir: impl Into<PathBuf>) -> Self {
        Self {
            model_dir: model_dir.into(),
            model: Self::default_model(),
            context_size: 4096,
            threads: None,
            gpu_layers: 0,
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
}

impl LocalLLMManager {
    /// Start the model task: download and load in the background, then serve
    /// requests. Returns immediately; must be called inside a tokio runtime.
    pub fn start(config: LlmConfig) -> Self {
        let (status_tx, status) = watch::channel(ModelStatus::Pending);
        let (requests, rx) = mpsc::channel(64);
        tokio::spawn(run(config, status_tx, rx));
        Self { requests, status }
    }
}

#[async_trait]
impl LLMManager for LocalLLMManager {
    async fn status(&self) -> ModelStatus {
        self.status.borrow().clone()
    }

    async fn wait_ready(&self) -> Result<()> {
        wait_ready(self.status.clone(), SERVICE).await
    }

    async fn prompt_stream(&self, prompt: &str, options: GenerateOptions) -> Result<TokenStream> {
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
    status: watch::Sender<ModelStatus>,
    mut requests: mpsc::Receiver<Request>,
) {
    let model = match load(&config, &status).await {
        Ok(model) => {
            status.send_replace(ModelStatus::Ready);
            Ok(Arc::new(model))
        }
        Err(e) => {
            tracing::error!("llm failed to load: {e}");
            status.send_replace(ModelStatus::Failed {
                error: e.to_string(),
            });
            Err(e.to_string())
        }
    };
    let config = Arc::new(config);
    while let Some(request) = requests.recv().await {
        match &model {
            Ok(model) => {
                let (model, config) = (model.clone(), config.clone());
                // Await each generation before taking the next request.
                let _ = tokio::task::spawn_blocking(move || {
                    let out = request.out.clone();
                    if let Err(e) = generate(&model, &config, request) {
                        let _ = out.blocking_send(Err(e));
                    }
                })
                .await;
            }
            Err(e) => {
                let _ = request
                    .out
                    .send(Err(Error::ModelUnavailable(e.clone())))
                    .await;
            }
        }
    }
}

async fn load(config: &LlmConfig, status: &watch::Sender<ModelStatus>) -> Result<LlamaModel> {
    let paths = ensure_files(std::slice::from_ref(&config.model), &config.model_dir, status).await?;
    status.send_replace(ModelStatus::Loading);
    let path = paths.into_iter().next().unwrap();
    let gpu_layers = config.gpu_layers;
    tokio::task::spawn_blocking(move || {
        let params = LlamaModelParams::default().with_n_gpu_layers(gpu_layers);
        LlamaModel::load_from_file(backend(), &path, &params)
            .map_err(|e| Error::Llm(format!("loading {}: {e}", path.display())))
    })
    .await
    .map_err(|e| Error::Llm(e.to_string()))?
}

fn llm_err(e: impl std::fmt::Display) -> Error {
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
    model
        .apply_chat_template(&template, &messages, true)
        .map_err(llm_err)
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
/// Stops early if the receiver is dropped.
fn generate(model: &LlamaModel, config: &LlmConfig, request: Request) -> Result<()> {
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

    let n_ctx = config.context_size.min(model.n_ctx_train()).max(64);
    if tokens.len() as u32 >= n_ctx {
        return Err(Error::InvalidArgument(format!(
            "prompt is {} tokens; the context holds {n_ctx}",
            tokens.len()
        )));
    }
    let max_tokens = options.max_tokens.min(n_ctx - tokens.len() as u32);

    let threads = config.threads();
    let params = LlamaContextParams::default()
        .with_n_ctx(NonZeroU32::new(n_ctx))
        .with_n_batch(BATCH as u32)
        .with_n_threads(threads)
        .with_n_threads_batch(threads);
    let mut ctx = model.new_context(backend(), params).map_err(llm_err)?;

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

    let mut sampler = sampler(&options);
    let mut utf8 = Utf8Buffer::default();
    let mut pos = tokens.len() as i32;
    for _ in 0..max_tokens {
        // sample() also accepts the token into the sampler chain.
        let token = sampler.sample(&ctx, batch.n_tokens() - 1);
        if vocab.is_eog(token) {
            break;
        }
        let piece = utf8.push(&vocab.token_to_piece(token, false, None));
        if !piece.is_empty() && out.blocking_send(Ok(piece)).is_err() {
            return Ok(()); // the caller stopped listening
        }
        batch.clear();
        batch.add(token, pos, &[0], true).map_err(llm_err)?;
        pos += 1;
        ctx.decode(&mut batch).map_err(llm_err)?;
    }
    let rest = utf8.finish();
    if !rest.is_empty() {
        let _ = out.blocking_send(Ok(rest));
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
