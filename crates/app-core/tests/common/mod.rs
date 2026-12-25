#![allow(dead_code)]

use std::path::PathBuf;

/// Where tests keep downloaded models, so they are fetched once:
/// `$APP_CORE_MODEL_DIR`, or `target/test-models` in the workspace.
pub fn model_dir() -> PathBuf {
    std::env::var_os("APP_CORE_MODEL_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/test-models")
        })
}

/// A URL nothing listens on, to make downloads fail fast.
pub const DEAD_URL: &str = "http://127.0.0.1:9/missing-model";

/// Run a future on one runtime shared by all tests in the binary.
///
/// The model services spawn their task on the runtime that starts them, and
/// `#[tokio::test]` gives every test its own runtime that dies with the test,
/// so tests that share one loaded model must share a runtime too.
pub fn block_on<F: std::future::Future>(future: F) -> F::Output {
    static RUNTIME: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .unwrap()
        })
        .block_on(future)
}
