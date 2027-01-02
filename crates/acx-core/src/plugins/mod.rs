//! Plugins: the [`PluginManager`] surface (from `acx-surface`), its local
//! implementation, and the plugins that surface the managers as actions.

mod actions;
mod docs;
mod history;
mod local;
mod startup;
#[cfg(feature = "wasm")]
mod wasm;

use std::sync::Arc;

use schemars::JsonSchema;

pub use actions::ActionPlugin;
pub use acx_surface::plugins::*;
pub use docs::DocPlugin;
pub use history::HistoryPlugin;
pub use local::{LocalPluginManager, PluginFolders};
pub use startup::{assistant_settings, load_listed, PLUGINS_FILE};

use crate::{ActionManager, DocManager, HistoryManager, Result};

/// The plugins every app has: [`DocPlugin`], [`ActionPlugin`] and [`HistoryPlugin`].
pub fn builtin(
    docs: Arc<dyn DocManager>,
    actions: Arc<dyn ActionManager>,
    history: Arc<dyn HistoryManager>,
) -> Vec<Arc<dyn Plugin>> {
    vec![
        Arc::new(DocPlugin::new(docs)),
        Arc::new(ActionPlugin::new(actions)),
        Arc::new(HistoryPlugin::new(history)),
    ]
}

/// Load the [`builtin`] plugins. They run no other actions, so they are allowed
/// none.
pub async fn load_builtin(
    plugins: &dyn PluginManager,
    docs: Arc<dyn DocManager>,
    actions: Arc<dyn ActionManager>,
    history: Arc<dyn HistoryManager>,
) -> Result<()> {
    for plugin in builtin(docs, actions, history) {
        plugins.load(plugin, PluginSettings::default()).await?;
    }
    Ok(())
}

/// When the first built-in actions were created: 2026-12-25 UTC, in Unix
/// milliseconds. An action added later should set its own `spec.created_at`.
const FIRST_CREATED_AT: i64 = 1_798_156_800_000;

/// An action that takes an `I` and returns nothing.
fn action<I: JsonSchema>(name: &str, description: &str, phrases: &[&str]) -> PluginAction {
    PluginAction::taking::<I>(name, description)
        .phrases(phrases)
        .created_at(FIRST_CREATED_AT)
}

/// An action that takes an `I` and returns an `O`.
fn action_returning<I: JsonSchema, O: JsonSchema>(
    name: &str,
    description: &str,
    phrases: &[&str],
) -> PluginAction {
    action::<I>(name, description, phrases).returning::<O>()
}
