//! The plugin `forms`: asks the user to fill in a form in the UI.
//!
//! The UI does not show forms yet. Until it implements [`FormHost`], the app uses
//! [`UnavailableForms`] and `forms/show` fails.

use std::sync::Arc;

use acx_surface::plugins::parse_input;
use acx_surface::{Error, ExecContext, Plugin, PluginAction, PluginConfig, Result};
use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// When these actions were created: 2026-12-25 UTC, in Unix milliseconds.
const CREATED_AT: i64 = 1_798_156_800_000;

/// A form to show.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Form {
    pub title: String,
    /// Shown above the fields.
    #[serde(default)]
    pub description: Option<String>,
    /// JSON Schema of type `object`. Each property is a field.
    pub schema: Map<String, Value>,
    /// What the fields hold at first.
    #[serde(default)]
    pub values: Map<String, Value>,
}

/// Shows forms. The UI implements it.
#[async_trait]
pub trait FormHost: Send + Sync {
    /// Show a form and wait for the user. Returns values that satisfy its schema,
    /// or `None` if the user closes it. If the future is dropped, as when the
    /// caller times out, the form should close.
    ///
    /// `plugin` is the one asking, or [`ASSISTANT`](acx_surface::ASSISTANT). The user
    /// should see it, so that one plugin cannot pose as another.
    async fn show(&self, plugin: &str, form: Form) -> Result<Option<Map<String, Value>>>;
}

/// Stand-in used while there is no UI for forms.
pub struct UnavailableForms;

#[async_trait]
impl FormHost for UnavailableForms {
    async fn show(&self, _: &str, _: Form) -> Result<Option<Map<String, Value>>> {
        Err(Error::Unavailable("the app cannot show forms yet".into()))
    }
}

pub struct FormsPlugin {
    host: Arc<dyn FormHost>,
}

impl FormsPlugin {
    pub const NAME: &'static str = "forms";

    pub fn new(host: Arc<dyn FormHost>) -> Self {
        Self { host }
    }
}

#[async_trait]
impl Plugin for FormsPlugin {
    fn get_config(&self) -> PluginConfig {
        PluginConfig {
            name: Self::NAME.into(),
            actions: vec![PluginAction::taking::<Form>(
                "show",
                "Ask the user to fill in a form. Returns the values, or null if it is closed",
            )
            .returning::<Option<Map<String, Value>>>()
            .created_at(CREATED_AT)],
        }
    }

    async fn exec(&self, ctx: &ExecContext, action: &str, input: Value) -> Result<Value> {
        match action {
            "show" => {
                let form = parse_input(input)?;
                let values = self.host.show(ctx.caller_name(), form).await?;
                Ok(serde_json::to_value(values)?)
            }
            _ => Err(Error::NotFound(format!("action `{}/{action}`", Self::NAME))),
        }
    }
}
