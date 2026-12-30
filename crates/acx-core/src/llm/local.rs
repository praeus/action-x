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
use llama_cpp_2::token::data::LlamaTokenData;
use llama_cpp_2::token::data_array::LlamaTokenDataArray;
use llama_cpp_2::token::LlamaToken;
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, watch};
use tokio_stream::wrappers::ReceiverStream;

use super::grammar;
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
    /// Qwen3.5 4B (Q4_K_M, ~2.7 GB) on desktop. On Android Qwen2.5 0.5B Instruct
    /// (Q4_K_M, ~490 MB), which is small enough for any phone but often picks the
    /// wrong action.
    pub fn default_model() -> ModelFile {
        if cfg!(target_os = "android") {
            Self::small_model()
        } else {
            ModelFile::new(
                "https://huggingface.co/unsloth/Qwen3.5-4B-GGUF/resolve/main/Qwen3.5-4B-Q4_K_M.gguf",
                "Qwen3.5-4B-Q4_K_M.gguf",
            )
        }
    }

    /// Qwen2.5 0.5B Instruct (Q4_K_M, ~490 MB).
    pub fn small_model() -> ModelFile {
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
    let mut picker = Picker::new(model, &options)?;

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
