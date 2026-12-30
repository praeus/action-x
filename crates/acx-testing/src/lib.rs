//! Runs a plugin's actions the way the app does, for the tests of the
//! plugin crates.

use std::sync::Arc;

use acx_core::{
    ActionSpec, AllowedActions, AllowedHosts, AssistantSettings, ExecContext, LocalActionManager, LocalPluginManager,
    Plugin, PluginAction, PluginConfig, PluginManager, PluginSettings, Result,
};
use async_trait::async_trait;
use serde_json::{json, Value};

/// Plugins that may run every action of the plugin under test, and of `docs`. They
/// may reach no hosts.
pub const CALLERS: [&str; 2] = ["gmail", "calendar"];

/// A real plugin manager with the plugin under test and the [`CALLERS`].
pub struct Harness {
    pub plugins: LocalPluginManager,
    name: String,
}

impl Harness {
    pub async fn new(plugin: impl Plugin + 'static) -> Self {
        Self::with_settings(plugin, PluginSettings::default()).await
    }

    pub async fn with_settings(plugin: impl Plugin + 'static, settings: PluginSettings) -> Self {
        let actions = LocalActionManager::open(Vec::new()).await.unwrap();
        let plugins = LocalPluginManager::new(Arc::new(actions));
        let name = plugin.get_config().name;
        plugins.load(Arc::new(plugin), settings).await.unwrap();
        let harness = Self { plugins, name };
        for caller in CALLERS {
            harness.add_caller(caller, &[]).await;
        }
        harness
    }

    /// Add a plugin like the [`CALLERS`] that may reach these hosts.
    pub async fn add_caller(&self, name: &'static str, hosts: &[&str]) {
        let allowed = [format!("{}/*", self.name), "docs/*".into()];
        let mut settings = PluginSettings::new(AllowedActions::parse(&allowed).unwrap());
        settings.allowed_hosts = AllowedHosts::parse(hosts).unwrap();
        self.plugins
            .load(Arc::new(Caller(name)), settings)
            .await
            .unwrap();
    }

    /// Run an action of the plugin under test as the UI.
    pub async fn ui(&self, action: &str, input: Value) -> Result<Value> {
        self.plugins.exec(&self.name, action, input).await
    }

    /// Run an action of the plugin under test as the assistant, which may run them all.
    /// The user has confirmed it.
    pub async fn assistant(&self, action: &str, input: Value) -> Result<Value> {
        let settings = AssistantSettings {
            allowed_actions: AllowedActions::parse([format!("{}/*", self.name)])?,
            allowed_hosts: AllowedHosts::default(),
        };
        self.plugins.set_assistant(settings).await?;
        self.plugins
            .exec_as_assistant(&self.name, action, input, true)
            .await
    }

    /// Run an action of the plugin under test as one of the [`CALLERS`].
    pub async fn run(&self, caller: &str, action: &str, input: Value) -> Result<Value> {
        self.run_other(caller, &self.name, action, input).await
    }

    /// Run any plugin's action as one of the [`CALLERS`].
    pub async fn run_other(
        &self,
        caller: &str,
        plugin: &str,
        action: &str,
        input: Value,
    ) -> Result<Value> {
        let input = json!({"plugin": plugin, "action": action, "input": input});
        self.plugins.exec(caller, "run", input).await
    }
}

/// A plugin with the action `run`, which runs the action its input names.
struct Caller(&'static str);

#[async_trait]
impl Plugin for Caller {
    fn get_config(&self) -> PluginConfig {
        let spec = ActionSpec::new("Run an action", json!({"type": "object"})).output(json!({}));
        PluginConfig {
            name: self.0.into(),
            actions: vec![PluginAction::new("run", spec)],
        }
    }

    async fn exec(&self, ctx: &ExecContext, _: &str, mut input: Value) -> Result<Value> {
        let inner = input["input"].take();
        let text = |key: &str| input[key].as_str().unwrap();
        ctx.exec(text("plugin"), text("action"), inner).await
    }
}
