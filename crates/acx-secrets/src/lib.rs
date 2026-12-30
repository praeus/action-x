//! The plugin `secrets`: passwords, tokens and keys in the credential store of
//! the OS, separate for each plugin.
//!
//! A secret belongs to a namespace, which is the name of a plugin. The actions
//! have no parameter for it: they use [`ExecContext::namespace`], which
//! `PluginManager` sets and a plugin written in WASM cannot influence. Plugins
//! written in Rust are part of the app and are trusted not to go around this. The
//! assistant has no namespace, so for it every action fails.
//!
//! [`SecretStore`] is for the app's own code, which may use any namespace.

mod keyring_store;
mod memory;

use std::sync::Arc;

use acx_surface::plugins::parse_input;
use acx_surface::{Error, ExecContext, Plugin, PluginAction, PluginConfig, Result};
use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};

pub use keyring_store::KeyringStore;
pub use memory::MemoryStore;

/// When these actions were created: 2026-12-25 UTC, in Unix milliseconds.
const CREATED_AT: i64 = 1_798_156_800_000;

/// Where secrets are kept. Namespaces and names follow the rules for those of
/// documents and are case-sensitive.
///
/// The namespace is trusted: a store does not check who is calling.
/// Implementations must not put secrets in errors or logs.
#[async_trait]
pub trait SecretStore: Send + Sync {
    /// `None` if there is no such secret.
    async fn get(&self, namespace: &str, name: &str) -> Result<Option<String>>;
    /// Add or replace a secret.
    async fn set(&self, namespace: &str, name: &str, value: &str) -> Result<()>;
    /// Returns whether there was one.
    async fn delete(&self, namespace: &str, name: &str) -> Result<bool>;
}

/// Its actions work on the secrets of whoever runs them, and on no others.
pub struct SecretsPlugin {
    store: Arc<dyn SecretStore>,
}

impl SecretsPlugin {
    pub const NAME: &'static str = "secrets";

    pub fn new(store: Arc<dyn SecretStore>) -> Self {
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
    /// Windows holds at most 2560 bytes.
    value: String,
}

#[async_trait]
impl Plugin for SecretsPlugin {
    fn get_config(&self) -> PluginConfig {
        let actions = vec![
            PluginAction::taking::<Target>(
                "get",
                "Get one of the plugin's secrets, or null if it is not set",
            )
            .returning::<Option<String>>(),
            PluginAction::taking::<Set>("set", "Store one of the plugin's secrets"),
            PluginAction::taking::<Target>(
                "exists",
                "Tell whether one of the plugin's secrets is set",
            )
            .returning::<bool>(),
            PluginAction::taking::<Target>(
                "delete",
                "Delete one of the plugin's secrets. Returns whether it was set",
            )
            .returning::<bool>(),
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
        let plugin = ctx.namespace()?;
        match action {
            "get" => {
                let Target { name } = parse_input(input)?;
                Ok(json!(self.store.get(plugin, &name).await?))
            }
            "set" => {
                let Set { name, value } = parse_input(input)?;
                self.store.set(plugin, &name, &value).await?;
                Ok(Value::Null)
            }
            "exists" => {
                let Target { name } = parse_input(input)?;
                Ok(json!(self.store.get(plugin, &name).await?.is_some()))
            }
            "delete" => {
                let Target { name } = parse_input(input)?;
                Ok(json!(self.store.delete(plugin, &name).await?))
            }
            _ => Err(Error::NotFound(format!("action `{}/{action}`", Self::NAME))),
        }
    }
}
