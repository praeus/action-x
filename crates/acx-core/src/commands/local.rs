//! [`CommandManager`] on the other managers.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{Local, NaiveDate};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::prompts::{self, Question};
use super::words::meaningful;
use super::{ground, CommandManager, Proposal};
use crate::schema::{compile, validate_with};
use crate::{
    Action, ActionManager, ActionQuery, AllowedActions, Error, LLMManager, MatchWords,
    PluginManager, Result,
};

/// How many of the actions found the model picks from.
const CANDIDATES: usize = 5;

/// How an action is written in `allowed_actions`, prompts and messages.
pub(super) fn id(action: &Action) -> String {
    format!("{}/{}", action.namespace, action.name)
}

/// Asks the model for search queries, searches the actions with those and with the
/// request itself, has the model pick one of the best, and then has it fill in the
/// parameters.
pub struct LocalCommandManager {
    actions: Arc<dyn ActionManager>,
    plugins: Arc<dyn PluginManager>,
    llm: Arc<dyn LLMManager>,
    /// `None` for the real one.
    today: Option<NaiveDate>,
}

/// See [`prompts::input`].
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Filled {
    Input(Map<String, Value>),
    #[allow(dead_code)] // the names
    Missing(Vec<String>),
}

impl LocalCommandManager {
    pub fn new(
        actions: Arc<dyn ActionManager>,
        plugins: Arc<dyn PluginManager>,
        llm: Arc<dyn LLMManager>,
    ) -> Self {
        Self {
            actions,
            plugins,
            llm,
            today: None,
        }
    }

    /// Take this to be the date, whatever the clock says. For tests.
    pub fn with_today(mut self, today: NaiveDate) -> Self {
        self.today = Some(today);
        self
    }

    async fn ask<T: DeserializeOwned>(&self, (prompt, options): Question) -> Result<T> {
        let answer = self.llm.prompt(&prompt, options).await?;
        serde_json::from_str(&answer)
            .map_err(|e| Error::Llm(format!("unexpected answer {answer:?}: {e}")))
    }

    /// The best results of several searches together, by reciprocal rank fusion: an
    /// action scores for each search that finds it, and more the higher it ranks there.
    /// Common words are left out, as they would find actions that have nothing to do
    /// with the request.
    async fn search(&self, allowed: AllowedActions, texts: &[String]) -> Result<Vec<Action>> {
        let query = ActionQuery::new()
            .allowed(allowed)
            .match_words(MatchWords::Any)
            .page(0, 20);
        let mut found: Vec<(f64, Action)> = Vec::new();
        for text in texts {
            let words = meaningful(text).join(" ");
            if words.is_empty() {
                continue;
            }
            let hits = self.actions.search(&words, &query).await?.items;
            for (rank, hit) in hits.into_iter().enumerate() {
                let score = 1.0 / (60.0 + rank as f64);
                match found.iter_mut().find(|(_, a)| id(a) == id(&hit.action)) {
                    Some((total, _)) => *total += score,
                    None => found.push((score, hit.action)),
                }
            }
        }
        found.sort_by(|a, b| b.0.total_cmp(&a.0));
        found.truncate(CANDIDATES);
        Ok(found.into_iter().map(|(_, action)| action).collect())
    }

    async fn choose(&self, request: &str, mut from: Vec<Action>) -> Result<Option<Action>> {
        if from.is_empty() {
            return Ok(None);
        }
        let (prompt, options) = prompts::choice(request, &from);
        let answer = self.llm.prompt(&prompt, options).await?;
        let number: Option<usize> = answer.trim().parse().ok();
        Ok(number
            .filter(|n| (1..=from.len()).contains(n))
            .map(|n| from.swap_remove(n - 1)))
    }

    /// Fill in the parameters of an action.
    async fn fill(&self, request: &str, action: Action, today: NaiveDate) -> Result<Proposal> {
        let schema = &action.spec.input_schema;
        let mut input = match self.input(request, &action, schema, today).await? {
            Filled::Input(input) => input,
            // Models also say this when only some are missing, or none. So have it fill in
            // what it can: what it makes up is found below.
            Filled::Missing(_) => {
                let optional = prompts::all_optional(schema);
                match self.input(request, &action, &optional, today).await? {
                    Filled::Input(input) => input,
                    Filled::Missing(_) => Map::new(),
                }
            }
        };
        ground::remove_made_up(request, &action, &mut input);
        let required = schema["required"].as_array().into_iter().flatten();
        let missing = required
            .filter_map(Value::as_str)
            .filter(|name| !input.contains_key(*name))
            .map(str::to_owned)
            .collect();
        Ok(Proposal {
            action,
            input,
            missing,
        })
    }

    /// Have the model fill in parameters until they satisfy `schema`, twice at most: the
    /// grammar does not enforce all of it.
    async fn input(
        &self,
        request: &str,
        action: &Action,
        schema: &Value,
        today: NaiveDate,
    ) -> Result<Filled> {
        let validator = compile(schema)?;
        let mut problem: Option<Error> = None;
        for _ in 0..2 {
            let before = problem.as_ref().map(Error::to_string);
            let question = prompts::input(request, action, schema, today, before.as_deref());
            let answer = match self.ask(question.clone()).await {
                // llama.cpp cannot make a grammar of every schema. What it answers is
                // checked below in any case.
                Err(Error::InvalidSchema(e)) => {
                    tracing::warn!("no grammar for the input of `{}`: {e}", id(action));
                    let (prompt, options) = question;
                    self.ask((prompt, options.json_schema(json!({ "type": "object" }))))
                        .await?
                }
                answer => answer?,
            };
            let Filled::Input(input) = answer else {
                return Ok(answer);
            };
            let value = Value::Object(input);
            match (validate_with(&validator, &value), value) {
                (Ok(()), Value::Object(input)) => return Ok(Filled::Input(input)),
                (Err(e), _) => problem = Some(e),
                _ => unreachable!("it is an object"),
            }
        }
        Err(problem.expect("the last answer was wrong"))
    }
}

#[async_trait]
impl CommandManager for LocalCommandManager {
    async fn propose(&self, request: &str) -> Result<Option<Proposal>> {
        let request = request.trim();
        if request.is_empty() {
            return Err(Error::InvalidArgument("the request is empty".into()));
        }
        let allowed = self.plugins.assistant().await?.allowed_actions;
        let mut texts: Vec<String> = self.ask(prompts::queries(request)).await?;
        texts.insert(0, request.to_owned());
        let candidates = self.search(allowed, &texts).await?;
        tracing::debug!(
            "searched for {texts:?}, found {:?}",
            candidates.iter().map(id).collect::<Vec<_>>()
        );
        match self.choose(request, candidates).await? {
            Some(action) => {
                let today = self.today.unwrap_or_else(|| Local::now().date_naive());
                self.fill(request, action, today).await.map(Some)
            }
            None => Ok(None),
        }
    }
}
