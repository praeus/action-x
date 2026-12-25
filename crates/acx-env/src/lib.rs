//! The plugin `env`: named text values that each plugin keeps for itself, such as
//! an account name or a base URL. For passwords and tokens use `acx-secrets`.
//!
//! These are not the environment variables of the process, which plugins cannot
//! read.

use std::collections::BTreeMap;
use std::sync::Arc;

use app_surface::name::validate_name;
use app_surface::plugins::parse_input;
use app_surface::{
    DocManager, Error, ExecContext, Plugin, PluginAction, PluginConfig, Result, Scope,
};
use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};

/// When these actions were created: 2026-12-25 UTC, in Unix milliseconds.
const CREATED_AT: i64 = 1_798_156_800_000;

type Variables = BTreeMap<String, String>;

/// Its actions work on the variables of whoever runs them.
///
/// They are stored as documents in the namespace `env`, one per plugin and named
/// after it, so the UI can edit any of them as documents. Plugins cannot: the
/// documents they reach are in their own namespace.
pub struct EnvPlugin {
    docs: Arc<dyn DocManager>,
}

impl EnvPlugin {
    pub const NAME: &'static str = "env";

    pub fn new(docs: Arc<dyn DocManager>) -> Self {
        Self { docs }
    }

    async fn variables(&self, plugin: &str) -> Result<Variables> {
        let document = self.docs.get(Self::NAME, Scope::Namespace, plugin).await?;
        match document {
            // The UI can store anything in the document.
            Some(document) => serde_json::from_value(document.contents).map_err(|e| {
                Error::InvalidArgument(format!(
                    "document `{}/{plugin}` must hold only text values: {e}",
                    Self::NAME
                ))
            }),
            None => Ok(Variables::new()),
        }
    }

    /// Set a variable, or remove it if `value` is null.
    async fn write(&self, plugin: &str, name: &str, value: Value) -> Result<()> {
        self.docs
            .merge_upsert(
                Self::NAME,
                Scope::Namespace,
                plugin,
                None,
                json!({ name: value }),
            )
            .await?;
        Ok(())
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
            PluginAction::taking::<Set>("set", "Set one of the plugin's variables"),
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
                validate_name(&name)?;
                Ok(json!(self.variables(plugin).await?.get(&name)))
            }
            "set" => {
                let Set { name, value } = parse_input(input)?;
                validate_name(&name)?;
                self.write(plugin, &name, json!(value)).await?;
                Ok(Value::Null)
            }
            "delete" => {
                let Target { name } = parse_input(input)?;
                validate_name(&name)?;
                let was_set = self.variables(plugin).await?.contains_key(&name);
                if was_set {
                    self.write(plugin, &name, Value::Null).await?;
                }
                Ok(json!(was_set))
            }
            "list" => {
                let List {} = parse_input(input)?;
                Ok(json!(self.variables(plugin).await?))
            }
            _ => Err(Error::NotFound(format!("action `{}/{action}`", Self::NAME))),
        }
    }
}
