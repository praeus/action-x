//! The plugin `browser`: control of a browser window in the UI.
//!
//! The UI has no browser window yet. Until it implements [`BrowserHost`], the app
//! uses [`UnavailableBrowser`] and every action fails.

use std::sync::Arc;

use acx_surface::plugins::parse_input;
use acx_surface::{Error, ExecContext, Plugin, PluginAction, PluginConfig, Result};
use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// When these actions were created: 2026-12-25 UTC, in Unix milliseconds.
const CREATED_AT: i64 = 1_798_156_800_000;

/// What a window shows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Page {
    pub url: String,
    pub title: String,
    /// The text a reader would see.
    pub text: String,
}

/// Browser windows, one for each plugin that opens one. The UI implements it.
///
/// `plugin` is the one asking, or [`ASSISTANT`](acx_surface::ASSISTANT), and a method
/// acts only on its window. Windows
/// should not share cookies or storage, so that no plugin can use a site that
/// the user signed in to for another.
///
/// Except for `open`, methods fail with `NotFound` if the plugin has no window.
#[async_trait]
pub trait BrowserHost: Send + Sync {
    /// Go to an address, opening the window if needed, and wait for it to load.
    async fn open(&self, plugin: &str, url: &str) -> Result<()>;
    async fn read(&self, plugin: &str) -> Result<Page>;
    /// Click the first element that matches a CSS selector.
    async fn click(&self, plugin: &str, selector: &str) -> Result<()>;
    /// Replace the text of the first field that matches a CSS selector.
    async fn fill(&self, plugin: &str, selector: &str, text: &str) -> Result<()>;
    async fn close(&self, plugin: &str) -> Result<()>;
}

/// Stand-in used while the UI has no browser window.
pub struct UnavailableBrowser;

impl UnavailableBrowser {
    fn error<T>() -> Result<T> {
        Err(Error::Unavailable(
            "the app has no browser window yet".into(),
        ))
    }
}

#[async_trait]
impl BrowserHost for UnavailableBrowser {
    async fn open(&self, _: &str, _: &str) -> Result<()> {
        Self::error()
    }

    async fn read(&self, _: &str) -> Result<Page> {
        Self::error()
    }

    async fn click(&self, _: &str, _: &str) -> Result<()> {
        Self::error()
    }

    async fn fill(&self, _: &str, _: &str, _: &str) -> Result<()> {
        Self::error()
    }

    async fn close(&self, _: &str) -> Result<()> {
        Self::error()
    }
}

/// Its actions work on the window of whoever runs them.
pub struct BrowserPlugin {
    host: Arc<dyn BrowserHost>,
}

impl BrowserPlugin {
    pub const NAME: &'static str = "browser";

    pub fn new(host: Arc<dyn BrowserHost>) -> Self {
        Self { host }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Open {
    url: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Click {
    /// CSS selector.
    selector: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Fill {
    /// CSS selector.
    selector: String,
    text: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Nothing {}

#[async_trait]
impl Plugin for BrowserPlugin {
    fn get_config(&self) -> PluginConfig {
        let actions = vec![
            PluginAction::taking::<Open>("open", "Open a web page in the browser window")
                .phrases(&["open a web page", "go to a website"]),
            PluginAction::taking::<Nothing>(
                "read",
                "Get the address, title and text of the open web page",
            )
            .returning::<Page>()
            .read_only()
            .phrases(&["read this web page"]),
            PluginAction::taking::<Click>("click", "Click something on the open web page"),
            PluginAction::taking::<Fill>("fill", "Type into a field of the open web page"),
            PluginAction::taking::<Nothing>("close", "Close the browser window")
                .phrases(&["close the browser"]),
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
        let plugin = ctx.caller_name();
        match action {
            "open" => {
                let Open { url } = parse_input(input)?;
                self.host.open(plugin, &url).await?;
            }
            "read" => {
                let Nothing {} = parse_input(input)?;
                return Ok(serde_json::to_value(self.host.read(plugin).await?)?);
            }
            "click" => {
                let Click { selector } = parse_input(input)?;
                self.host.click(plugin, &selector).await?;
            }
            "fill" => {
                let Fill { selector, text } = parse_input(input)?;
                self.host.fill(plugin, &selector, &text).await?;
            }
            "close" => {
                let Nothing {} = parse_input(input)?;
                self.host.close(plugin).await?;
            }
            _ => return Err(Error::NotFound(format!("action `{}/{action}`", Self::NAME))),
        }
        Ok(Value::Null)
    }
}
