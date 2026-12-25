//! Plugins: the code behind actions, and the manager that loads and runs them.

use std::fmt;
use std::num::NonZeroU64;
use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;

use async_trait::async_trait;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::name::{validate_name, validate_namespace};
use crate::{ActionSpec, Error, Result};

/// A set of actions and the code that runs them.
///
/// Plugins written in Rust implement this directly. For those written in WASM,
/// see [`PluginManager::load_folder`].
#[async_trait]
pub trait Plugin: Send + Sync {
    /// The plugin's name and its actions. Read once, when it is loaded.
    fn get_config(&self) -> PluginConfig;
    /// Run one of the plugin's actions. `input` already satisfies the action's
    /// input schema, and the result must satisfy its output schema: `null` if
    /// it has none.
    async fn exec(&self, ctx: &ExecContext, action: &str, input: Value) -> Result<Value>;
}

/// What a plugin says about itself.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PluginConfig {
    /// Also the namespace of its actions and of the documents they use, so it
    /// follows the rules for namespaces.
    pub name: String,
    pub actions: Vec<PluginAction>,
}

/// An action of a plugin. It names no namespace, since that is the plugin's name.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PluginAction {
    /// Unique within the plugin.
    pub name: String,
    #[serde(flatten)]
    pub spec: ActionSpec,
    /// Internal to the action. Must be a JSON object.
    #[serde(default = "empty_config")]
    pub config: Value,
}

fn empty_config() -> Value {
    json!({})
}

impl PluginAction {
    /// An action with an empty config.
    pub fn new(name: impl Into<String>, spec: ActionSpec) -> Self {
        Self {
            name: name.into(),
            spec,
            config: empty_config(),
        }
    }

    /// An action whose input is described by `I`, with no result. `I` must be a
    /// struct: see [`input_schema`].
    #[cfg(feature = "schemars")]
    pub fn taking<I: schemars::JsonSchema>(
        name: impl Into<String>,
        description: impl Into<String>,
    ) -> Self {
        Self::new(name, ActionSpec::new(description, input_schema::<I>()))
    }

    /// Describe the result by `O`.
    #[cfg(feature = "schemars")]
    pub fn returning<O: schemars::JsonSchema>(mut self) -> Self {
        self.spec.output_schema = Some(output_schema::<O>());
        self
    }

    /// Add sample wordings that ask for the action.
    pub fn phrases(mut self, phrases: &[&str]) -> Self {
        let phrases = phrases.iter().map(|&phrase| phrase.to_owned());
        self.spec.phrases.extend(phrases);
        self
    }

    /// Set the creation time, in Unix time in milliseconds.
    pub fn created_at(mut self, created_at: i64) -> Self {
        self.spec.created_at = Some(created_at);
        self
    }

    pub fn config(mut self, config: Value) -> Self {
        self.config = config;
        self
    }
}

/// One entry of [`AllowedActions`]. Written `plugin/action` for one action or
/// `plugin/*` for all of a plugin's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum AllowedAction {
    One { plugin: String, action: String },
    AllOf { plugin: String },
}

impl AllowedAction {
    pub fn allows(&self, plugin: &str, action: &str) -> bool {
        match self {
            Self::One {
                plugin: p,
                action: a,
            } => p == plugin && a == action,
            Self::AllOf { plugin: p } => p == plugin,
        }
    }
}

impl FromStr for AllowedAction {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        let (plugin, action) = text.split_once('/').ok_or_else(|| {
            Error::InvalidArgument(format!(
                "allowed action `{text}` is not `plugin/action` or `plugin/*`"
            ))
        })?;
        validate_namespace(plugin)?;
        let plugin = plugin.to_owned();
        if action == "*" {
            return Ok(Self::AllOf { plugin });
        }
        validate_name(action)?;
        Ok(Self::One {
            plugin,
            action: action.to_owned(),
        })
    }
}

impl fmt::Display for AllowedAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::One { plugin, action } => write!(f, "{plugin}/{action}"),
            Self::AllOf { plugin } => write!(f, "{plugin}/*"),
        }
    }
}

impl TryFrom<String> for AllowedAction {
    type Error = Error;

    fn try_from(text: String) -> Result<Self> {
        text.parse()
    }
}

impl From<AllowedAction> for String {
    fn from(entry: AllowedAction) -> Self {
        entry.to_string()
    }
}

/// The actions a plugin can see and run. Empty, the default, allows nothing, not
/// even the plugin's own actions.
///
/// Entries need not match anything: they may name plugins loaded later.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AllowedActions(Vec<AllowedAction>);

impl AllowedActions {
    /// Read entries such as `docs/get` and `docs/*`. Fails if any is malformed.
    pub fn parse<S: AsRef<str>>(entries: impl IntoIterator<Item = S>) -> Result<Self> {
        entries
            .into_iter()
            .map(|entry| entry.as_ref().parse())
            .collect::<Result<_>>()
            .map(Self)
    }

    pub fn allows(&self, plugin: &str, action: &str) -> bool {
        self.0.iter().any(|entry| entry.allows(plugin, action))
    }

    /// Whether everything `entry` stands for is allowed.
    pub fn covers(&self, entry: &AllowedAction) -> bool {
        match entry {
            AllowedAction::One { plugin, action } => self.allows(plugin, action),
            AllowedAction::AllOf { .. } => self.0.contains(entry),
        }
    }

    pub fn entries(&self) -> &[AllowedAction] {
        &self.0
    }
}

/// How a plugin is set up by whoever loads it, as opposed to what it says about
/// itself in [`PluginConfig`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PluginSettings {
    #[serde(default)]
    pub allowed_actions: AllowedActions,
    /// Merged into the config of each of the plugin's actions, as a JSON Merge
    /// Patch: these values win over the plugin's own, and `null` removes one.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub config: Map<String, Value>,
    /// How long one call of an action may take, including the actions it runs.
    /// Left out, a plugin written in Rust has no limit and one loaded from a
    /// folder has [`DEFAULT_TIMEOUT_SECONDS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<NonZeroU64>,
}

/// The time limit of plugins loaded from a folder, unless their settings say
/// otherwise.
pub const DEFAULT_TIMEOUT_SECONDS: NonZeroU64 = NonZeroU64::new(120).unwrap();

impl PluginSettings {
    pub fn new(allowed_actions: AllowedActions) -> Self {
        Self {
            allowed_actions,
            ..Self::default()
        }
    }
}

/// What a plugin's `metadata.json` says about it. Nothing depends on these.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginMetadata {
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
    /// Unix time in milliseconds.
    #[serde(default)]
    pub created_at: Option<i64>,
}

/// A plugin that has been loaded from a folder.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PluginInfo {
    pub name: String,
    pub metadata: PluginMetadata,
    /// Actions that the plugin asks for in its `plugin.json` and that its
    /// `allowed_actions` do not include. Running them will fail.
    pub not_granted: Vec<AllowedAction>,
}

/// Runs actions on behalf of one plugin. [`PluginManager`] implementations
/// supply it to [`ExecContext`].
#[async_trait]
pub trait ActionRunner: Send + Sync {
    /// Fails with `NotAllowed` if the plugin may not run the action.
    async fn run(&self, plugin: &str, action: &str, input: Value) -> Result<Value>;
}

/// What an action knows about the call it is serving, and its way to run other
/// actions.
#[derive(Clone)]
pub struct ExecContext {
    caller: String,
    visible: Option<AllowedActions>,
    config: Value,
    runner: Arc<dyn ActionRunner>,
}

impl ExecContext {
    /// For [`PluginManager`] implementations, and for testing a plugin alone.
    pub fn new(
        caller: impl Into<String>,
        visible: Option<AllowedActions>,
        config: Value,
        runner: Arc<dyn ActionRunner>,
    ) -> Self {
        Self {
            caller: caller.into(),
            visible,
            config,
            runner,
        }
    }

    /// The namespace of the caller, which is the name of the plugin whose action
    /// ran this one. Run from the UI, it is this action's own plugin. An action that works on the caller's
    /// documents, as those of the `docs` plugin do, uses this one.
    pub fn caller(&self) -> &str {
        &self.caller
    }

    /// The actions the caller may see. `None` means all of them.
    pub fn visible_actions(&self) -> Option<&AllowedActions> {
        self.visible.as_ref()
    }

    /// The config of the action being run.
    pub fn config(&self) -> &Value {
        &self.config
    }

    /// Run another action as this plugin. Fails with `NotAllowed` if the
    /// plugin's own `allowed_actions` do not include it.
    pub async fn exec(&self, plugin: &str, action: &str, input: Value) -> Result<Value> {
        self.runner.run(plugin, action, input).await
    }
}

/// The loaded plugins.
///
/// Loading a plugin registers its actions with
/// [`ActionManager`](crate::ActionManager), in the namespace that is the
/// plugin's name. Plugins cannot be unloaded.
#[async_trait]
pub trait PluginManager: Send + Sync {
    /// Load a plugin and register its actions, or fail and register nothing.
    /// Fails with `AlreadyExists` if a plugin of that name is loaded, even if it
    /// is written with other capitals.
    async fn load(&self, plugin: Arc<dyn Plugin>, settings: PluginSettings) -> Result<()>;
    /// Load a WASM plugin from a folder holding `plugin.json`, `metadata.json`,
    /// `actions.json` and the binaries that its actions name. `folder` is relative
    /// to the plugins folder, or absolute.
    async fn load_folder(&self, folder: &Path, settings: PluginSettings) -> Result<PluginInfo>;
    /// Copy a plugin into the plugins folder from a zip file or another folder,
    /// list it in `plugins.json` so that it loads on every start, and load it.
    /// If anything fails, nothing is left behind.
    ///
    /// Fails with `AlreadyExists` if a plugin of that name is installed or loaded.
    async fn install(&self, source: &Path, settings: PluginSettings) -> Result<PluginInfo>;
    /// The names of the loaded plugins, sorted.
    async fn list(&self) -> Result<Vec<String>>;
    /// Run any action. A plugin's name is its namespace, so an action run this
    /// way acts for its own plugin: `docs/get` reads the documents of `docs`.
    ///
    /// This is for the UI and other trusted code: `allowed_actions` does not
    /// apply. Plugins run actions with [`ExecContext::exec`].
    ///
    /// Fails with `NotFound` if there is no such plugin or action, with
    /// `Validation` if the input does not satisfy the action's schema, and with
    /// `Plugin` if the result does not or the plugin takes too long. An ephemeral
    /// action fails with `Busy` while its plugin is running another. Errors of the action itself are returned
    /// as they are.
    async fn exec(&self, plugin: &str, action: &str, input: Value) -> Result<Value>;
}

/// Read an action's input into the type its parameters are described by.
pub fn parse_input<T: DeserializeOwned>(input: Value) -> Result<T> {
    serde_json::from_value(input).map_err(|e| Error::InvalidArgument(e.to_string()))
}

/// The JSON Schema of inputs that deserialize into `T`, which must be a struct.
/// Mark it `#[serde(deny_unknown_fields)]` to refuse misspelled parameters.
#[cfg(feature = "schemars")]
pub fn input_schema<T: schemars::JsonSchema>() -> Value {
    schemars::generate::SchemaSettings::default()
        .for_deserialize()
        .into_generator()
        .into_root_schema_for::<T>()
        .to_value()
}

/// The JSON Schema of what `T` serializes to.
#[cfg(feature = "schemars")]
pub fn output_schema<T: schemars::JsonSchema>() -> Value {
    schemars::generate::SchemaSettings::default()
        .for_serialize()
        .into_generator()
        .into_root_schema_for::<T>()
        .to_value()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowed_actions_name_one_action_or_a_whole_plugin() {
        let allowed = AllowedActions::parse(["docs/get", "gmail/*"]).unwrap();
        assert!(allowed.allows("docs", "get"));
        assert!(!allowed.allows("docs", "delete"));
        assert!(allowed.allows("gmail", "send_mail"));
        assert!(!allowed.allows("gmail2", "send_mail"));
        assert!(!AllowedActions::default().allows("docs", "get"));
    }

    #[test]
    fn allowed_actions_are_plain_strings_in_json() {
        let json = json!({"allowed_actions": ["docs/get", "gmail/*"]});
        let settings: PluginSettings = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(settings.allowed_actions.entries().len(), 2);
        assert_eq!(serde_json::to_value(&settings).unwrap(), json);
        assert_eq!(
            serde_json::from_value::<PluginSettings>(json!({})).unwrap(),
            PluginSettings::default()
        );
        assert!(
            serde_json::from_value::<PluginSettings>(json!({"allowed_actions": ["docs"]})).is_err()
        );
    }

    #[test]
    fn a_whole_plugin_is_covered_only_by_the_same_entry() {
        let allowed = AllowedActions::parse(["docs/get", "gmail/*"]).unwrap();
        for (entry, covered) in [
            ("docs/get", true),
            ("docs/set", false),
            ("docs/*", false),
            ("gmail/send", true),
            ("gmail/*", true),
        ] {
            assert_eq!(allowed.covers(&entry.parse().unwrap()), covered, "{entry}");
        }
    }

    #[test]
    fn malformed_entries_are_refused() {
        for bad in [
            "",
            "docs",
            "docs/",
            "/get",
            "*",
            "*/*",
            "*/get",
            "docs/g*",
            "docs/get/x",
            "global/get",
        ] {
            assert!(AllowedActions::parse([bad]).is_err(), "{bad:?}");
        }
    }
}
