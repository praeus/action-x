//! [`PluginManager`] for plugins running in this process.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use serde_json::Value;
use tokio::sync::Mutex;

use super::{ActionRunner, AllowedActions, ExecContext, Plugin, PluginManager, PluginSettings};
use crate::name::validate_namespace;
use crate::schema::{compile, validate_with};
use crate::{Action, ActionDef, ActionManager, Error, Result};

/// How many actions deep a call may go, so that actions running each other in a
/// loop fail instead of overflowing the stack.
const MAX_DEPTH: usize = 16;

/// [`PluginManager`] that calls plugins directly.
pub struct LocalPluginManager(Arc<Inner>);

struct Inner {
    actions: Arc<dyn ActionManager>,
    plugins: RwLock<BTreeMap<String, Loaded>>,
    /// Held while loading, so two plugins cannot claim one name.
    loading: Mutex<()>,
}

#[derive(Clone)]
struct Loaded {
    plugin: Arc<dyn Plugin>,
    settings: Arc<PluginSettings>,
}

impl LocalPluginManager {
    /// A manager with no plugins, which will register their actions in `actions`.
    pub fn new(actions: Arc<dyn ActionManager>) -> Self {
        Self(Arc::new(Inner {
            actions,
            plugins: RwLock::default(),
            loading: Mutex::default(),
        }))
    }
}

#[async_trait]
impl PluginManager for LocalPluginManager {
    async fn load(&self, plugin: Arc<dyn Plugin>, settings: PluginSettings) -> Result<()> {
        let config = plugin.get_config();
        let name = config.name;
        validate_namespace(&name)?;
        let _loading = self.0.loading.lock().await;
        if self.0.plugins.read().unwrap().contains_key(&name) {
            return Err(Error::AlreadyExists(format!("plugin `{name}`")));
        }
        let actions = config
            .actions
            .into_iter()
            .map(|action| ActionDef {
                action: Action {
                    namespace: name.clone(),
                    name: action.name,
                    spec: action.spec,
                },
                config: action.config,
            })
            .collect();
        self.0.actions.add(actions).await?;
        let loaded = Loaded {
            plugin,
            settings: Arc::new(settings),
        };
        self.0.plugins.write().unwrap().insert(name, loaded);
        Ok(())
    }

    async fn list(&self) -> Result<Vec<String>> {
        Ok(self.0.plugins.read().unwrap().keys().cloned().collect())
    }

    async fn exec(
        &self,
        namespace: &str,
        plugin: &str,
        action: &str,
        input: Value,
    ) -> Result<Value> {
        validate_namespace(namespace)?;
        self.0.run(namespace, None, plugin, action, input, 1).await
    }
}

impl Inner {
    /// Run an action for a caller that has been found to be allowed to. `visible`
    /// is what that caller may see, and `depth` counts this action.
    async fn run(
        self: &Arc<Self>,
        caller: &str,
        visible: Option<AllowedActions>,
        plugin: &str,
        action: &str,
        input: Value,
        depth: usize,
    ) -> Result<Value> {
        // Bound first, so the lock is released before anything is awaited.
        let loaded = self.plugins.read().unwrap().get(plugin).cloned();
        let loaded = loaded.ok_or_else(|| Error::NotFound(format!("plugin `{plugin}`")))?;
        let not_found = || Error::NotFound(format!("action `{plugin}/{action}`"));
        let spec = self
            .actions
            .get(plugin, action)
            .await?
            .ok_or_else(not_found)?
            .spec;
        let config = self
            .actions
            .get_config(plugin, action)
            .await?
            .ok_or_else(not_found)?;
        validate_with(&compile(&spec.input_schema)?, &input)?;

        let runner = Runner {
            inner: self.clone(),
            plugin: plugin.to_owned(),
            settings: loaded.settings,
            depth,
        };
        let ctx = ExecContext::new(caller, visible, config, Arc::new(runner));
        let output = loaded.plugin.exec(&ctx, action, input).await?;
        check_output(spec.output_schema.as_ref(), &output)
            .map_err(|e| Error::Plugin(format!("bad result from `{plugin}/{action}`: {e}")))?;
        Ok(output)
    }
}

fn check_output(schema: Option<&Value>, output: &Value) -> Result<()> {
    match schema {
        Some(schema) => validate_with(&compile(schema)?, output),
        None if output.is_null() => Ok(()),
        None => Err(Error::InvalidArgument(
            "it has no output schema, so it must return null".into(),
        )),
    }
}

/// Runs actions for the plugin whose action, at `depth`, is running.
struct Runner {
    inner: Arc<Inner>,
    plugin: String,
    settings: Arc<PluginSettings>,
    depth: usize,
}

#[async_trait]
impl ActionRunner for Runner {
    async fn run(&self, plugin: &str, action: &str, input: Value) -> Result<Value> {
        let allowed = &self.settings.allowed_actions;
        if !allowed.allows(plugin, action) {
            return Err(Error::NotAllowed(format!(
                "plugin `{}` may not run `{plugin}/{action}`",
                self.plugin
            )));
        }
        if self.depth >= MAX_DEPTH {
            return Err(Error::Plugin(format!(
                "`{plugin}/{action}` would run more than {MAX_DEPTH} actions deep"
            )));
        }
        self.inner
            .run(
                &self.plugin,
                Some(allowed.clone()),
                plugin,
                action,
                input,
                self.depth + 1,
            )
            .await
    }
}
