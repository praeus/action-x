//! The plugin `env`: virtual environment variables, separate for each plugin, such
//! as an account name or a base URL. They last until the app closes, or for good if
//! set to persist.
//!
//! They are kept as plain text: for passwords and tokens use `acx-secrets`. They are
//! not the environment variables of the process, which plugins cannot read.

mod store;

use std::sync::Arc;

use app_surface::plugins::parse_input;
use app_surface::{Error, ExecContext, Plugin, PluginAction, PluginConfig, Result};
use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};

pub use store::{EnvStore, Variables};

/// The usual name of the file of an [`EnvStore`].
pub const ENV_FILE: &str = "env.json";

/// When these actions were created: 2026-12-25 UTC, in Unix milliseconds.
const CREATED_AT: i64 = 1_798_156_800_000;

/// Its actions work on the variables of whoever runs them, and on no others.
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
struct Target {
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
struct List {}

#[async_trait]
impl Plugin for EnvPlugin {
    fn get_config(&self) -> PluginConfig {
        let actions = vec![
            PluginAction::taking::<Target>(
                "get",
                "Get one of the plugin's variables, or null if it is not set",
            )
            .returning::<Option<String>>(),
            PluginAction::taking::<Set>(
                "set",
                "Set one of the plugin's variables, until the app closes or for good",
            ),
            PluginAction::taking::<Target>(
                "delete",
                "Remove one of the plugin's variables. Returns whether it was set",
            )
            .returning::<bool>(),
            PluginAction::taking::<List>("list", "Get all of the plugin's variables")
                .returning::<Variables>(),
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
        let plugin = ctx.caller();
        match action {
            "get" => {
                let Target { name } = parse_input(input)?;
                Ok(json!(self.store.get(plugin, &name).await?))
            }
            "set" => {
                let Set {
                    name,
                    value,
                    persist,
                } = parse_input(input)?;
                self.store.set(plugin, &name, &value, persist).await?;
                Ok(Value::Null)
            }
            "delete" => {
                let Target { name } = parse_input(input)?;
                Ok(json!(self.store.delete(plugin, &name).await?))
            }
            "list" => {
                let List {} = parse_input(input)?;
                Ok(json!(self.store.list(plugin).await?))
            }
            _ => Err(Error::NotFound(format!("action `{}/{action}`", Self::NAME))),
        }
    }
}
