//! [`ActionPlugin`]: finding actions, as actions.

use std::sync::Arc;

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use super::{action_returning, parse_input, ExecContext, Plugin, PluginConfig};
use crate::docs::DEFAULT_PAGE_SIZE;
use crate::{
    Action, ActionHit, ActionManager, ActionQuery, ActionSort, Error, MatchWords, Page, Result,
};

/// Surfaces [`ActionManager`] as the plugin `actions`. Callers find only the
/// actions they are allowed to run. Registering actions and reading their config
/// are left out.
pub struct ActionPlugin {
    actions: Arc<dyn ActionManager>,
}

impl ActionPlugin {
    pub const NAME: &'static str = "actions";

    pub fn new(actions: Arc<dyn ActionManager>) -> Self {
        Self { actions }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Get {
    /// The plugin the action belongs to.
    namespace: String,
    name: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct List {
    #[serde(default)]
    query: Query,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Search {
    text: String,
    #[serde(default)]
    query: Query,
}

/// An [`ActionQuery`] without its filters: those are not the caller's to set.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, default)]
struct Query {
    /// Which words of a search must match. Ignored by listing.
    #[serde(rename = "match")]
    match_words: MatchWords,
    /// Applied in order. Defaults to name for listing and rank for search.
    sort: Vec<ActionSort>,
    /// Page size.
    limit: u32,
    offset: u64,
}

impl Default for Query {
    fn default() -> Self {
        Self {
            match_words: MatchWords::default(),
            sort: Vec::new(),
            limit: DEFAULT_PAGE_SIZE,
            offset: 0,
        }
    }
}

impl Query {
    fn visible_to_caller(self, ctx: &ExecContext) -> ActionQuery {
        ActionQuery {
            namespace: None,
            allowed: ctx.visible_actions().cloned(),
            match_words: self.match_words,
            sort: self.sort,
            limit: self.limit,
            offset: self.offset,
        }
    }
}

#[async_trait]
impl Plugin for ActionPlugin {
    fn get_config(&self) -> PluginConfig {
        PluginConfig {
            name: Self::NAME.into(),
            actions: vec![
                action_returning::<Get, Option<Action>>(
                    "get",
                    "Get the description and parameters of an action, or null if there is none",
                    &["describe an action", "how do I use this action"],
                )
                .read_only(),
                action_returning::<List, Page<Action>>(
                    "list",
                    "List the available actions",
                    &["what can you do", "list actions"],
                )
                .read_only(),
                action_returning::<Search, Page<ActionHit>>(
                    "search",
                    "Find actions by the words in their name, description and phrases",
                    &["find an action"],
                )
                .read_only(),
            ],
        }
    }

    async fn exec(&self, ctx: &ExecContext, action: &str, input: Value) -> Result<Value> {
        let output = match action {
            "get" => {
                let Get { namespace, name } = parse_input(input)?;
                let visible = ctx
                    .visible_actions()
                    .is_none_or(|allowed| allowed.allows(&namespace, &name));
                let action = match visible {
                    true => self.actions.get(&namespace, &name).await?,
                    false => None,
                };
                serde_json::to_value(action)
            }
            "list" => {
                let List { query } = parse_input(input)?;
                let query = query.visible_to_caller(ctx);
                serde_json::to_value(self.actions.list(&query).await?)
            }
            "search" => {
                let Search { text, query } = parse_input(input)?;
                let query = query.visible_to_caller(ctx);
                serde_json::to_value(self.actions.search(&text, &query).await?)
            }
            _ => return Err(Error::NotFound(format!("action `{}/{action}`", Self::NAME))),
        };
        Ok(output?)
    }
}
