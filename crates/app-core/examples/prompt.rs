//! Prompt the local LLM from the command line and stream the answer.
//!
//! `cargo run -p app-core --example prompt -- "Why is the sky blue?"`
//! Models are kept in `target/test-models` (or `$APP_CORE_MODEL_DIR`).

use std::io::Write;
use std::path::PathBuf;
use std::time::Instant;

use app_core::llm::{LlmConfig, LocalLLMManager};
use app_core::{GenerateOptions, LLMManager};
use futures::StreamExt;

#[tokio::main]
async fn main() -> app_core::Result<()> {
    let prompt = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "Why is the sky blue? Answer in two sentences.".into());
    let dir = std::env::var_os("APP_CORE_MODEL_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/test-models"));

    let started = Instant::now();
    let mut config = LlmConfig::new(dir);
    config.threads = std::env::var("LLM_THREADS").ok().and_then(|t| t.parse().ok());
    let llm = LocalLLMManager::start(config);
    llm.wait_ready().await?;
    eprintln!("[model ready in {:.1?}]", started.elapsed());

    let started = Instant::now();
    let mut pieces = 0;
    let mut stream = llm.prompt_stream(&prompt, GenerateOptions::default()).await?;
    while let Some(piece) = stream.next().await {
        print!("{}", piece?);
        std::io::stdout().flush().ok();
        pieces += 1;
    }
    let secs = started.elapsed().as_secs_f64();
    eprintln!("\n[{pieces} tokens in {secs:.1}s, {:.1} tokens/s]", pieces as f64 / secs);
    Ok(())
}
