//! The plugins that have their own crates.

use std::sync::Arc;

use acx_browser::{BrowserPlugin, UnavailableBrowser};
use acx_core::{Manager, Plugin};
use acx_env::{EnvPlugin, EnvStore};
use acx_forms::{FormsPlugin, UnavailableForms};
use acx_http::HttpPlugin;
use acx_llm::LlmPlugin;
use acx_secrets::{SecretStore, SecretsPlugin};
use acx_transcription::TranscriptionPlugin;

/// The plugins that the first start lists in `plugins.json`, so that they are on
/// unless the user removes them: all of [`internal`].
///
/// `browser` and `forms` are among them although they do nothing yet. Files are not
/// changed once written, so they would otherwise stay off when the UI has them.
pub const STANDARD: [&str; 7] = [
    HttpPlugin::NAME,
    EnvPlugin::NAME,
    SecretsPlugin::NAME,
    LlmPlugin::NAME,
    TranscriptionPlugin::NAME,
    BrowserPlugin::NAME,
    FormsPlugin::NAME,
];

/// The plugins compiled into the app. Each loads only if `plugins.json` lists it.
pub fn internal(
    manager: &dyn Manager,
    env: Arc<EnvStore>,
    secrets: Arc<dyn SecretStore>,
) -> Vec<Arc<dyn Plugin>> {
    let mut plugins: Vec<Arc<dyn Plugin>> = vec![
        Arc::new(EnvPlugin::new(env)),
        Arc::new(SecretsPlugin::new(secrets)),
        Arc::new(LlmPlugin::new(manager.llm())),
        Arc::new(TranscriptionPlugin::new(manager.transcription())),
        // Stand-ins until the UI has a browser window and can show forms.
        Arc::new(BrowserPlugin::new(Arc::new(UnavailableBrowser))),
        Arc::new(FormsPlugin::new(Arc::new(UnavailableForms))),
    ];
    match HttpPlugin::new() {
        Ok(http) => plugins.push(Arc::new(http)),
        Err(e) => tracing::error!("the http plugin is unavailable: {e}"),
    }
    plugins
}
