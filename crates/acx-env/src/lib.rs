//! The plugin `env`: virtual environment variables, separate for each plugin, such
//! as an account name or a base URL. They last until the app closes, or for good if
//! set to persist. The global ones can be read by every plugin and the assistant, but
//! only the UI can set them.
//!
//! They are kept as plain text: for passwords and tokens use `acx-secrets`. They are
//! not the environment variables of the process, which plugins cannot read.

mod store;

use std::sync::Arc;

use acx_surface::plugins::parse_input;
use acx_surface::{
    Error, ExecContext, Plugin, PluginAction, PluginConfig, Result, Scope, GLOBAL_NAMESPACE,
};
use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};

pub use store::{EnvStore, Variables};

/// The usual name of the file of an [`EnvStore`].
pub const ENV_FILE: &str = "env.json";

/// When these actions were created: 2026-12-25 UTC, in Unix milliseconds.
const CREATED_AT: i64 = 1_798_156_800_000;

/// Its actions work on the variables of whoever runs them, and read global ones. The
/// assistant has none of its own, so for it they read only those.
pub struct EnvPlugin {
    store: Arc<EnvStore>,
}

impl EnvPlugin {
    pub const NAME: &'static str = "env";

    pub fn new(store: Arc<EnvStore>) -> Self {
        Self { store }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Get {
    /// Letters, digits, hyphens and underscores.
    name: String,
    #[serde(default)]
    scope: Scope,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Delete {
    /// Letters, digits, hyphens and underscores.
    name: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Set {
    /// Letters, digits, hyphens and underscores.
    name: String,
    value: String,
    /// Keep the value after the app closes.
    #[serde(default)]
    persist: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct List {
    #[serde(default)]
    scope: Scope,
}

/// Whose variables to read.
fn owner(ctx: &ExecContext, scope: Scope) -> Result<&str> {
    match scope {
        Scope::Namespace if !ctx.is_assistant() => ctx.namespace(),
        _ => Ok(GLOBAL_NAMESPACE),
    }
}

#[async_trait]
impl Plugin for EnvPlugin {
    fn get_config(&self) -> PluginConfig {
        let actions = vec![
            PluginAction::taking::<Get>(
                "get",
                "Get one of the plugin's variables or a global one, or null if it is not set",
            )
            .returning::<Option<String>>()
            .read_only(),
            PluginAction::taking::<Set>(
                "set",
                "Set one of the plugin's variables, until the app closes or for good",
            ),
            PluginAction::taking::<Delete>(
                "delete",
                "Remove one of the plugin's variables. Returns whether it was set",
            )
            .returning::<bool>(),
            PluginAction::taking::<List>(
                "list",
                "Get all of the plugin's variables, or the global ones",
            )
            .returning::<Variables>()
            .read_only(),
        ];
        PluginConfig {
            name: Self::NAME.into(),
            actions: actions
                .into_iter()
                .map(|action| action.created_at(CREATED_AT))
                .collect(),
        }
    }

    async fn exec(&self, ctx: &ExecContext, action: &str, input: Value) -> Result<Value> {
        match action {
            "get" => {
                let Get { name, scope } = parse_input(input)?;
                Ok(json!(self.store.get(owner(ctx, scope)?, &name).await?))
            }
            "set" => {
                let Set {
                    name,
                    value,
                    persist,
                } = parse_input(input)?;
                self.store.set(ctx.namespace()?, &name, &value, persist).await?;
                Ok(Value::Null)
            }
            "delete" => {
                let Delete { name } = parse_input(input)?;
                Ok(json!(self.store.delete(ctx.namespace()?, &name).await?))
            }
            "list" => {
                let List { scope } = parse_input(input)?;
                Ok(json!(self.store.list(owner(ctx, scope)?).await?))
            }
            _ => Err(Error::NotFound(format!("action `{}/{action}`", Self::NAME))),
        }
    }
}
