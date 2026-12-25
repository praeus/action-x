//! Plugins: the [`PluginManager`] surface (from `app-surface`), its local
//! implementation, and the plugins that surface the managers as actions.

mod actions;
mod docs;
mod local;

use std::sync::Arc;

use schemars::JsonSchema;

pub use actions::ActionPlugin;
pub use app_surface::plugins::*;
pub use docs::DocPlugin;
pub use local::LocalPluginManager;

use crate::{ActionManager, ActionSpec, DocManager, Result};

/// Load the plugins every app has: [`DocPlugin`] and [`ActionPlugin`]. They run
/// no other actions, so they are allowed none.
pub async fn load_builtin(
    plugins: &dyn PluginManager,
    docs: Arc<dyn DocManager>,
    actions: Arc<dyn ActionManager>,
) -> Result<()> {
    plugins
        .load(Arc::new(DocPlugin::new(docs)), PluginSettings::default())
        .await?;
    plugins
        .load(
            Arc::new(ActionPlugin::new(actions)),
            PluginSettings::default(),
        )
        .await
}

/// When the first built-in actions were created: 2026-12-25 UTC, in Unix
/// milliseconds. An action added later should set its own `spec.created_at`.
const FIRST_CREATED_AT: i64 = 1_798_156_800_000;

/// An action that takes an `I` and returns nothing.
fn action<I: JsonSchema>(name: &str, description: &str, phrases: &[&str]) -> PluginAction {
    let spec = phrases.iter().fold(
        ActionSpec::new(description, input_schema::<I>()).created_at(FIRST_CREATED_AT),
        |spec, phrase| spec.phrase(*phrase),
    );
    PluginAction::new(name, spec)
}

/// An action that takes an `I` and returns an `O`.
fn action_returning<I: JsonSchema, O: JsonSchema>(
    name: &str,
    description: &str,
    phrases: &[&str],
) -> PluginAction {
    let mut action = action::<I>(name, description, phrases);
    action.spec.output_schema = Some(output_schema::<O>());
    action
}
