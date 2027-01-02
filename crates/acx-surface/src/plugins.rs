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

    /// Say that the action only looks things up: see [`ActionSpec::read_only`].
    pub fn read_only(mut self) -> Self {
        self.spec.read_only = true;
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
    /// Add an entry, unless what it stands for is already allowed.
    pub fn allow(&mut self, entry: AllowedAction) {
        if !self.covers(&entry) {
            self.0.push(entry);
        }
    }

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

/// One entry of [`AllowedHosts`]: `example.com`, `*.example.com` for the hosts under
/// it but not itself, or `*` for every host. With a port, as in `localhost:8080`,
/// it allows only that one, and otherwise only 80 and 443.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct AllowedHost {
    /// Lowercase. IPv6 addresses are in brackets.
    host: String,
    port: Option<u16>,
}

impl AllowedHost {
    /// `host` as in a parsed URL: lowercase, and IPv6 addresses in brackets.
    pub fn allows(&self, host: &str, port: u16) -> bool {
        let host_allowed = match self.host.strip_prefix('*') {
            Some("") => true,
            // The suffix starts with a dot.
            Some(suffix) => host.len() > suffix.len() && host.ends_with(suffix),
            None => host == self.host,
        };
        let port_allowed = match self.port {
            Some(allowed) => port == allowed,
            None => matches!(port, 80 | 443),
        };
        host_allowed && port_allowed
    }
}

impl FromStr for AllowedHost {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        let bad = || {
            Error::InvalidArgument(format!(
                "allowed host `{text}` is not like `example.com`, `*.example.com`, \
                 `localhost:8080` or `*`"
            ))
        };
        // The colons of an IPv6 address are inside its brackets.
        let (host, port) = match text.rsplit_once(':') {
            Some((host, port)) if !port.ends_with(']') => {
                (host, Some(port.parse().map_err(|_| bad())?))
            }
            _ => (text, None),
        };
        let valid = match host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
            Some(address) => address.parse::<std::net::Ipv6Addr>().is_ok(),
            None => {
                let name = host.strip_prefix("*.").unwrap_or(host);
                let label = |l: &str| {
                    let valid = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
                    !l.is_empty() && l.chars().all(valid)
                };
                host == "*" || name.split('.').all(label)
            }
        };
        if !valid {
            return Err(bad());
        }
        Ok(Self {
            host: host.to_ascii_lowercase(),
            port,
        })
    }
}

impl fmt::Display for AllowedHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.port {
            Some(port) => write!(f, "{}:{port}", self.host),
            None => f.write_str(&self.host),
        }
    }
}

impl TryFrom<String> for AllowedHost {
    type Error = Error;

    fn try_from(text: String) -> Result<Self> {
        text.parse()
    }
}

impl From<AllowedHost> for String {
    fn from(entry: AllowedHost) -> Self {
        entry.to_string()
    }
}

/// The hosts a plugin can reach through the `http` plugin. Empty, the default,
/// allows none.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AllowedHosts(Vec<AllowedHost>);

impl AllowedHosts {
    /// Fails if any entry is malformed.
    pub fn parse<S: AsRef<str>>(entries: impl IntoIterator<Item = S>) -> Result<Self> {
        entries
            .into_iter()
            .map(|entry| entry.as_ref().parse())
            .collect::<Result<_>>()
            .map(Self)
    }

    /// See [`AllowedHost::allows`].
    pub fn allows(&self, host: &str, port: u16) -> bool {
        self.0.iter().any(|entry| entry.allows(host, port))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// How a plugin is set up by whoever loads it, as opposed to what it says about
/// itself in [`PluginConfig`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PluginSettings {
    #[serde(default)]
    pub allowed_actions: AllowedActions,
    /// Also needs the actions of `http` in `allowed_actions`.
    #[serde(default, skip_serializing_if = "AllowedHosts::is_empty")]
    pub allowed_hosts: AllowedHosts,
    /// Merged into the config of each of the plugin's actions, as a JSON Merge
    /// Patch: these values win over the plugin's own, and `null` removes one.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub config: Map<String, Value>,
    /// How long one call of an action may take, including the actions it runs.
    /// Left out, a plugin written in Rust has no limit and one loaded from a
    /// folder has [`DEFAULT_TIMEOUT_SECONDS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<NonZeroU64>,
    /// The most memory, in MB, that each running instance of a plugin loaded from a
    /// folder may use. Left out, it is [`DEFAULT_MAX_MEMORY_MB`]. It has no effect on
    /// a plugin written in Rust.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_memory_mb: Option<NonZeroU64>,
    /// Believe a plugin loaded from a folder about which of its actions are
    /// `read_only`. Otherwise the assistant asks the user before running any of them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub trust_read_only: bool,
}

/// The time limit of plugins loaded from a folder, unless their settings say
/// otherwise.
pub const DEFAULT_TIMEOUT_SECONDS: NonZeroU64 = NonZeroU64::new(120).unwrap();

/// The memory limit of plugins loaded from a folder, unless their settings say
/// otherwise. Lower on Android, which closes apps that use too much.
pub const DEFAULT_MAX_MEMORY_MB: NonZeroU64 =
    NonZeroU64::new(if cfg!(target_os = "android") { 64 } else { 256 }).unwrap();

impl PluginSettings {
    pub fn new(allowed_actions: AllowedActions) -> Self {
        Self {
            allowed_actions,
            ..Self::default()
        }
    }
}

/// The name that the assistant goes by, which no plugin can have.
pub const ASSISTANT: &str = "assistant";

/// What the assistant may use. It is the language model picking actions for the user,
/// and it is limited as if it were a plugin. Unlike one it has no namespace, so it has
/// no variables or secrets of its own, and it can reach documents in any namespace.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct AssistantSettings {
    /// By default the actions of the standard plugins that make sense without a
    /// namespace: `docs`, `http`, `browser`, `forms`, `history`, and reading from `env`.
    pub allowed_actions: AllowedActions,
    /// Also needs the actions of `http` in `allowed_actions`. None by default.
    pub allowed_hosts: AllowedHosts,
}

impl Default for AssistantSettings {
    fn default() -> Self {
        let actions = [
            "docs/*", "http/*", "browser/*", "forms/*", "env/get", "env/list", "history/*",
        ];
        Self {
            allowed_actions: AllowedActions::parse(actions).expect("valid entries"),
            allowed_hosts: AllowedHosts::default(),
        }
    }
}

impl AssistantSettings {
    /// Settings that allow nothing.
    pub fn nothing() -> Self {
        Self {
            allowed_actions: AllowedActions::default(),
            allowed_hosts: AllowedHosts::default(),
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
    /// `None` for the assistant.
    caller: Option<String>,
    caller_settings: Option<Arc<PluginSettings>>,
    config: Value,
    runner: Arc<dyn ActionRunner>,
}

impl ExecContext {
    /// For [`PluginManager`] implementations, and for testing a plugin alone.
    /// `caller_settings` are those of the plugin that is the caller, or `None` if
    /// the action is run by the UI, which has no limits.
    pub fn new(
        caller: impl Into<String>,
        caller_settings: Option<Arc<PluginSettings>>,
        config: Value,
        runner: Arc<dyn ActionRunner>,
    ) -> Self {
        Self {
            caller: Some(caller.into()),
            caller_settings,
            config,
            runner,
        }
    }

    /// Like [`ExecContext::new`], for an action that the assistant runs.
    pub fn for_assistant(
        settings: Arc<PluginSettings>,
        config: Value,
        runner: Arc<dyn ActionRunner>,
    ) -> Self {
        Self {
            caller: None,
            caller_settings: Some(settings),
            config,
            runner,
        }
    }

    /// The namespace of the caller, which is the name of the plugin whose action
    /// ran this one. Run from the UI, it is this action's own plugin. An action that
    /// works on what belongs to the caller, as those of the `docs` plugin do, uses
    /// this one.
    ///
    /// Fails with `NotAllowed` for the assistant, which has none.
    pub fn namespace(&self) -> Result<&str> {
        self.caller.as_deref().ok_or_else(|| {
            Error::NotAllowed("this belongs to a plugin, and the assistant is none".into())
        })
    }

    /// Whether the assistant runs this action, rather than a plugin or the UI.
    pub fn is_assistant(&self) -> bool {
        self.caller.is_none()
    }

    /// What to call the caller when telling the user who asks: the name of a plugin,
    /// or [`ASSISTANT`]. To find what belongs to it, use [`ExecContext::namespace`].
    pub fn caller_name(&self) -> &str {
        self.caller.as_deref().unwrap_or(ASSISTANT)
    }

    /// The actions the caller may see. `None` means all of them.
    pub fn visible_actions(&self) -> Option<&AllowedActions> {
        Some(&self.caller_settings.as_ref()?.allowed_actions)
    }

    /// The hosts the caller may reach. `None` means all of them.
    pub fn allowed_hosts(&self) -> Option<&AllowedHosts> {
        Some(&self.caller_settings.as_ref()?.allowed_hosts)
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
    /// Run an action that the assistant picked, with its limits instead of the UI's.
    /// `confirmed` tells whether the user agreed to run it with this input.
    ///
    /// Besides the errors of [`PluginManager::exec`], fails with `NotAllowed` if
    /// [`AssistantSettings`] do not allow the action, and with `NotConfirmed` if it is
    /// not `read_only` and not `confirmed`.
    async fn exec_as_assistant(
        &self,
        plugin: &str,
        action: &str,
        input: Value,
        confirmed: bool,
    ) -> Result<Value>;
    /// What the assistant may use.
    async fn assistant(&self) -> Result<AssistantSettings>;
    /// Change what the assistant may use, and save it in `plugins.json` if there is
    /// a plugins folder. For the UI, on the user's behalf.
    async fn set_assistant(&self, settings: AssistantSettings) -> Result<()>;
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
    fn allowing_what_is_allowed_adds_nothing() {
        let mut allowed = AllowedActions::parse(["docs/*"]).unwrap();
        for entry in ["docs/get", "docs/*", "gmail/*"] {
            allowed.allow(entry.parse().unwrap());
        }
        assert_eq!(json!(allowed), json!(["docs/*", "gmail/*"]));
    }

    #[test]
    fn what_the_assistant_file_leaves_out_has_the_default() {
        let read = |json| serde_json::from_value::<AssistantSettings>(json);
        assert_eq!(read(json!({})).unwrap(), AssistantSettings::default());
        let settings = read(json!({"allowed_hosts": ["example.com"]})).unwrap();
        assert!(settings.allowed_actions.allows("docs", "get"));
        assert!(!settings.allowed_actions.allows("env", "set"));
        let nothing = read(json!({"allowed_actions": []})).unwrap();
        assert_eq!(nothing, AssistantSettings::nothing());
        assert!(read(json!({"allowed_action": []})).is_err());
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
    fn allowed_hosts_match_names_and_ports() {
        let hosts = [
            "API.example.com",
            "*.google.com",
            "localhost:8080",
            "[::1]:81",
            "10.0.0.1",
        ];
        let hosts = AllowedHosts::parse(hosts).unwrap();
        for (host, port, allowed) in [
            ("api.example.com", 443, true),
            ("api.example.com", 80, true),
            ("api.example.com", 8443, false),
            ("example.com", 443, false),
            ("x.api.example.com", 443, false),
            ("api.example.com.evil.org", 443, false),
            ("a.google.com", 443, true),
            ("a.b.google.com", 443, true),
            ("google.com", 443, false),
            (".google.com", 443, false),
            ("evilgoogle.com", 443, false),
            ("localhost", 8080, true),
            ("localhost", 80, false),
            ("[::1]", 81, true),
            ("[::1]", 80, false),
            ("10.0.0.1", 80, true),
            ("10.0.0.10", 80, false),
        ] {
            assert_eq!(hosts.allows(host, port), allowed, "{host}:{port}");
        }
        assert!(AllowedHosts::parse(["*"]).unwrap().allows("anything", 443));
        assert!(!AllowedHosts::parse(["*"]).unwrap().allows("anything", 22));
        assert!(AllowedHosts::parse(["*:22"]).unwrap().allows("anything", 22));
        assert!(!AllowedHosts::default().allows("localhost", 80));
    }

    #[test]
    fn malformed_hosts_are_refused() {
        for bad in [
            "",
            "https://example.com",
            "example.com/path",
            "example.com:",
            "example.com:x",
            "example.com:70000",
            "user@example.com",
            "*example.com",
            "a.*.com",
            "**",
            "*.",
            "a..b",
            "::1",
            "[x]",
            "[]",
            " example.com",
        ] {
            assert!(AllowedHosts::parse([bad]).is_err(), "{bad:?}");
        }
        let json = json!(["example.com", "*.example.com:81", "[::1]"]);
        let hosts: AllowedHosts = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(serde_json::to_value(&hosts).unwrap(), json);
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
