//! [`HistoryPlugin`]: looking up earlier requests, as actions.

use std::sync::Arc;

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{parse_input, ExecContext, Plugin, PluginAction, PluginConfig};
use crate::{Error, HistoryEntry, HistoryManager, HistoryQuery, HistoryState, Page, Result};

/// When these actions were created: 2027-01-02 UTC, in Unix milliseconds.
const CREATED_AT: i64 = 1_798_848_000_000;

const PAGE_SIZE: u32 = 20;

/// Surfaces the lookups of [`HistoryManager`] as the plugin `history`. Adding and deleting
/// entries is left out. Requests that are not finished are not found: the one that asks
/// would find itself.
pub struct HistoryPlugin {
    history: Arc<dyn HistoryManager>,
}

impl HistoryPlugin {
    pub const NAME: &'static str = "history";

    pub fn new(history: Arc<dyn HistoryManager>) -> Self {
        Self { history }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Get {
    /// The `id` of an earlier request, as `list` and `search` give it.
    id: i64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct List {
    /// How many requests to return at most.
    #[serde(default = "page_size")]
    limit: u32,
    /// How many of the newest requests to skip.
    #[serde(default)]
    offset: u64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Search {
    /// Words that the earlier request or its result has.
    text: String,
    /// How many requests to return at most.
    #[serde(default = "page_size")]
    limit: u32,
    /// How many of the newest requests to skip.
    #[serde(default)]
    offset: u64,
}

fn page_size() -> u32 {
    PAGE_SIZE
}

fn query(limit: u32, offset: u64) -> HistoryQuery {
    HistoryQuery {
        finished: true,
        offset,
        limit,
    }
}

/// A [`HistoryEntry`] without the less useful fields.
#[derive(Serialize, JsonSchema)]
struct Entry {
    id: i64,
    request: String,
    state: HistoryState,
    plugin: Option<String>,
    action: Option<String>,
    input: Option<Map<String, Value>>,
    /// Only given by `get`, as it can be long.
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    error: Option<String>,
    /// Unix time in milliseconds.
    created_at: i64,
}

impl From<HistoryEntry> for Entry {
    fn from(entry: HistoryEntry) -> Self {
        Self {
            id: entry.id,
            request: entry.request,
            state: entry.state,
            plugin: entry.plugin,
            action: entry.action,
            input: entry.input,
            result: entry.result,
            error: entry.error,
            created_at: entry.created_at,
        }
    }
}

fn without_results(page: Page<HistoryEntry>) -> Page<Entry> {
    let entries = page.items.into_iter().map(|entry| Entry {
        result: None,
        ..entry.into()
    });
    Page {
        items: entries.collect(),
        total: page.total,
        offset: page.offset,
        limit: page.limit,
    }
}

fn action<I: JsonSchema, O: JsonSchema>(
    name: &str,
    description: &str,
    phrases: &[&str],
) -> PluginAction {
    PluginAction::taking::<I>(name, description)
        .read_only()
        .returning::<O>()
        .phrases(phrases)
        .created_at(CREATED_AT)
}

#[async_trait]
impl Plugin for HistoryPlugin {
    fn get_config(&self) -> PluginConfig {
        PluginConfig {
            name: Self::NAME.into(),
            actions: vec![
                action::<Get, Option<Entry>>(
                    "get",
                    "Get an earlier request to this app and its result by its number, or null \
                     if there is none",
                    &["what came of request 12"],
                ),
                action::<List, Page<Entry>>(
                    "list",
                    "List the earlier requests to this app, newest first",
                    &["what did I ask you last", "show my history"],
                ),
                action::<Search, Page<Entry>>(
                    "search",
                    "Find earlier requests to this app by the words in them or in their results",
                    &["what did I ask about Bob", "search my history"],
                ),
            ],
        }
    }

    async fn exec(&self, _: &ExecContext, action: &str, input: Value) -> Result<Value> {
        let output = match action {
            "get" => {
                let Get { id } = parse_input(input)?;
                let unfinished = [HistoryState::Finding, HistoryState::Running];
                let entry = self.history.get(id).await?;
                let entry = entry.filter(|entry| !unfinished.contains(&entry.state));
                serde_json::to_value(entry.map(Entry::from))
            }
            "list" => {
                let List { limit, offset } = parse_input(input)?;
                let page = self.history.list(&query(limit, offset)).await?;
                serde_json::to_value(without_results(page))
            }
            "search" => {
                let Search { text, limit, offset } = parse_input(input)?;
                let page = self.history.search(&text, &query(limit, offset)).await?;
                serde_json::to_value(without_results(page))
            }
            _ => return Err(Error::NotFound(format!("action `{}/{action}`", Self::NAME))),
        };
        Ok(output?)
    }
}
