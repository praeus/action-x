//! Greedy generation under a GBNF grammar, with timings.

use std::num::NonZeroU32;
use std::path::Path;
use std::time::{Duration, Instant};

use llama_cpp_2::context::params::LlamaContextParams;
use llama_cpp_2::context::LlamaContext;
use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::params::LlamaModelParams;
use llama_cpp_2::model::LlamaModel;
use llama_cpp_2::sampling::LlamaSampler;
use llama_cpp_2::token::data::LlamaTokenData;
use llama_cpp_2::token::data_array::LlamaTokenDataArray;
use llama_cpp_2::token::LlamaToken;

const CONTEXT: u32 = 4096;
const BATCH: usize = 512;

pub struct Reply {
    pub text: String,
    /// Whether the model ended the text itself, rather than hitting the token limit.
    pub finished: bool,
    pub prompt_tokens: usize,
    pub tokens: usize,
    pub prompt_time: Duration,
    pub time: Duration,
}

pub fn load(backend: &LlamaBackend, path: &Path, gpu_layers: u32) -> LlamaModel {
    LlamaModel::load_from_file(backend, path, &LlamaModelParams::default().with_n_gpu_layers(gpu_layers))
        .unwrap_or_else(|e| panic!("loading {}: {e}", path.display()))
}

/// How a model marks the turns. The last one ends by skipping the thinking of models
/// that do that.
struct Format {
    system: &'static str,
    user: &'static str,
    answer: &'static str,
}

const CHATML: Format = Format {
    system: "<|im_start|>system\n",
    user: "<|im_end|>\n<|im_start|>user\n",
    answer: "<|im_end|>\n<|im_start|>assistant\n",
};
const CHATML_THINKING: Format = Format {
    answer: "<|im_end|>\n<|im_start|>assistant\n<think>\n\n</think>\n\n",
    ..CHATML
};
const GEMMA_4: Format = Format {
    system: "<|turn>system\n",
    user: "<turn|>\n<|turn>user\n",
    answer: "<turn|>\n<|turn>model\n<|channel>thought\n<channel|>",
};

pub struct Llm<'a> {
    model: &'a LlamaModel,
    ctx: LlamaContext<'a>,
    format: Format,
}

impl<'a> Llm<'a> {
    pub fn new(backend: &LlamaBackend, model: &'a LlamaModel, threads: i32) -> Self {
        let params = LlamaContextParams::default()
            .with_n_ctx(NonZeroU32::new(CONTEXT))
            .with_n_batch(BATCH as u32)
            .with_n_threads(threads)
            .with_n_threads_batch(threads);
        let template = model.chat_template(None).ok();
        let template = template.and_then(|t| t.to_string().ok()).unwrap_or_default();
        let format = if template.contains("<|turn>") {
            GEMMA_4
        } else if template.contains("enable_thinking") {
            CHATML_THINKING
        } else {
            CHATML
        };
        Self {
            model,
            ctx: model.new_context(backend, params).expect("a context"),
            format,
        }
    }

    pub fn ask(&mut self, system: &str, user: &str, grammar: &str, max_tokens: usize) -> Reply {
        let started = Instant::now();
        let Format { system: s, user: u, answer } = self.format;
        let text = format!("{s}{system}{u}{user}{answer}");
        let vocab = self.model.vocab();
        let prompt = vocab.tokenize(text.as_bytes(), true, true);
        assert!(prompt.len() + max_tokens <= CONTEXT as usize, "the prompt is too long");
        // As the app does today, every prompt is read from the start.
        self.ctx.clear_kv_cache();
        let mut batch = LlamaBatch::new(BATCH, 1);
        for (n, chunk) in prompt.chunks(BATCH).enumerate() {
            batch.clear();
            for (i, token) in chunk.iter().enumerate() {
                let pos = n * BATCH + i;
                let last = pos + 1 == prompt.len();
                batch.add(*token, pos as i32, &[0], last).unwrap();
            }
            self.ctx.decode(&mut batch).expect("decoding the prompt");
        }
        // Makes llama.cpp finish the work, so that the time is right.
        let _ = self.ctx.get_logits_ith(batch.n_tokens() - 1);
        let prompt_time = started.elapsed();

        let mut grammar = LlamaSampler::grammar(self.model, grammar, "root").expect("a valid grammar");
        let mut bytes = Vec::new();
        let (mut tokens, mut finished) = (0, false);
        while tokens < max_tokens {
            let token = pick(self.ctx.get_logits_ith(batch.n_tokens() - 1), &mut grammar);
            if vocab.is_eog(token) {
                finished = true;
                break;
            }
            grammar.try_accept(token).expect("the grammar allows the token");
            bytes.extend(vocab.token_to_piece(token, false, None));
            batch.clear();
            batch.add(token, (prompt.len() + tokens) as i32, &[0], true).unwrap();
            self.ctx.decode(&mut batch).expect("decoding a token");
            tokens += 1;
        }
        Reply {
            text: String::from_utf8_lossy(&bytes).into_owned(),
            finished,
            prompt_tokens: prompt.len(),
            tokens,
            prompt_time,
            time: started.elapsed(),
        }
    }
}

fn data(id: usize, logit: f32) -> LlamaTokenData {
    LlamaTokenData::new(LlamaToken::new(id as i32), logit, 0.0)
}

fn best<'d>(data: impl Iterator<Item = &'d LlamaTokenData>) -> (LlamaToken, f32) {
    data.map(|d| (d.id(), d.logit()))
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .expect("a vocabulary")
}

/// The most likely token that the grammar allows. Checking only the most likely one
/// first saves checking the whole vocabulary most of the time.
fn pick(logits: &[f32], grammar: &mut LlamaSampler) -> LlamaToken {
    let (top, logit) = logits
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .expect("a vocabulary");
    let mut one = LlamaTokenDataArray::new(vec![data(top, *logit)], false);
    grammar.apply(&mut one);
    if one.data[0].logit().is_finite() {
        return one.data[0].id();
    }
    let all = logits.iter().enumerate().map(|(id, l)| data(id, *l)).collect();
    let mut all = LlamaTokenDataArray::new(all, false);
    grammar.apply(&mut all);
    best(all.data.iter()).0
}
