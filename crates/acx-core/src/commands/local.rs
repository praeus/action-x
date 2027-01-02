//! [`CommandManager`] on the other managers.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{Local, NaiveDate};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::prompts::{self, Asked, Question};
use super::reply::{result_of, Earlier, BRIEF};
use super::words::meaningful;
use super::{ground, Answer, CommandManager, Proposal};
use crate::llm::cut;
use crate::schema::{compile, validate_with};
use crate::{
    Action, ActionManager, ActionQuery, AllowedActions, Error, HistoryManager, HistoryUpdate,
    HistoryEntry, LLMManager, MatchWords, PluginManager, Result,
};

/// How many of the actions found the model picks from.
const CANDIDATES: usize = 5;

/// How an action is written in `allowed_actions`, prompts and messages.
pub(super) fn id(action: &Action) -> String {
    format!("{}/{}", action.namespace, action.name)
}

/// Asks the model for search queries, searches the actions with those and with the
/// request itself, has the model pick one of the best, and then has it fill in the
/// parameters. The model can also pick to answer the request itself, and is asked about that
/// once more if it picks nothing.
pub struct LocalCommandManager {
    actions: Arc<dyn ActionManager>,
    plugins: Arc<dyn PluginManager>,
    llm: Arc<dyn LLMManager>,
    history: Arc<dyn HistoryManager>,
    /// `None` for the real one.
    today: Option<NaiveDate>,
}

/// What the model picked for a request.
enum Choice {
    Action(Action),
    /// To answer it itself.
    Answer,
    Nothing,
}

/// What came of a request.
enum Found {
    Proposal(Proposal),
    Text(String),
    Nothing,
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
        history: Arc<dyn HistoryManager>,
    ) -> Self {
        Self {
            actions,
            plugins,
            llm,
            history,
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

    async fn choose(
        &self,
        asked: Asked<'_>,
        mut from: Vec<Action>,
        today: NaiveDate,
    ) -> Result<Choice> {
        if !from.is_empty() {
            let (prompt, options) = prompts::choice(asked, &from);
            let answer = self.llm.prompt(&prompt, options).await?;
            let answer = answer.trim();
            if answer == prompts::ANSWER {
                return Ok(Choice::Answer);
            }
            let number = answer.parse::<usize>().ok();
            if let Some(n) = number.filter(|n| (1..=from.len()).contains(n)) {
                return Ok(Choice::Action(from.swap_remove(n - 1)));
            }
        }
        let (prompt, options) = prompts::can_answer(asked, today);
        let answer = self.llm.prompt(&prompt, options).await?;
        Ok(match answer.trim() == prompts::ANSWER {
            true => Choice::Answer,
            false => Choice::Nothing,
        })
    }

    /// Fill in the parameters of an action.
    async fn fill(&self, asked: Asked<'_>, action: Action, today: NaiveDate) -> Result<Proposal> {
        let schema = &action.spec.input_schema;
        let mut input = match self.input(asked, &action, schema, today).await? {
            Filled::Input(input) => input,
            // Models also say this when only some are missing, or none. So have it fill in
            // what it can: what it makes up is found below.
            Filled::Missing(_) => {
                let optional = prompts::all_optional(schema);
                match self.input(asked, &action, &optional, today).await? {
                    Filled::Input(input) => input,
                    Filled::Missing(_) => Map::new(),
                }
            }
        };
        let (given, from_result) = match asked.earlier {
            None => (asked.request.to_owned(), Vec::new()),
            Some(earlier) => (
                format!("{} {}", asked.request, earlier.text),
                earlier.from_result(asked.request, &input),
            ),
        };
        ground::remove_made_up(&given, &action, &mut input);
        let required = schema["required"].as_array().into_iter().flatten();
        let missing = required
            .filter_map(Value::as_str)
            .filter(|name| !input.contains_key(*name))
            .map(str::to_owned)
            .collect();
        let from_result = from_result.into_iter();
        Ok(Proposal {
            from_result: from_result.filter(|name| input.contains_key(name)).collect(),
            action,
            input,
            missing,
        })
    }

    /// Have the model fill in parameters until they satisfy `schema`, twice at most: the
    /// grammar does not enforce all of it.
    async fn input(
        &self,
        asked: Asked<'_>,
        action: &Action,
        schema: &Value,
        today: NaiveDate,
    ) -> Result<Filled> {
        let validator = compile(schema)?;
        let mut problem: Option<Error> = None;
        for _ in 0..2 {
            let before = problem.as_ref().map(Error::to_string);
            let question = prompts::input(asked, action, schema, today, before.as_deref());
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

    /// What was replied to, with as much of its result as the model has room for: for an
    /// answer in words almost all of its context, and for the parameters of an action, which
    /// rarely need it, a quarter, as reading takes time.
    async fn in_full(&self, request: &str, entry: &HistoryEntry, for_answer: bool) -> Result<Earlier> {
        let Some(result) = result_of(entry) else {
            return Ok(Earlier::new(entry, None));
        };
        let context = self.llm.models().await?.context_size.unwrap_or(4096);
        let tokens = if for_answer {
            // The rest of the prompt has some 300 tokens beside these texts, which have at
            // most one for two bytes.
            let others = request.len() + Earlier::new(entry, None).text.len();
            let used = prompts::MAX_ANSWER + 400 + (others / 2) as u32;
            context.saturating_sub(used).max(context / 8)
        } else {
            context / 4
        };
        Ok(Earlier::new(entry, Some(self.llm.start_of(&result, tokens).await?)))
    }

    async fn find(&self, request: &str, reply_to: Option<&HistoryEntry>) -> Result<Found> {
        let brief = reply_to.map(|entry| {
            let result = result_of(entry).map(|text| cut(&text, BRIEF));
            Earlier::new(entry, result)
        });
        let asked = Asked {
            request,
            earlier: brief.as_ref(),
        };
        let allowed = self.plugins.assistant().await?.allowed_actions;
        let mut texts: Vec<String> = self.ask(prompts::queries(asked)).await?;
        texts.insert(0, asked.request.to_owned());
        let mut candidates = self.search(allowed.clone(), &texts).await?;
        // "The same for Bob" does not say what to search for.
        if let Some((plugin, name)) = asked.earlier.and_then(|e| e.action.as_ref()) {
            let again = self.actions.get(plugin, name).await?;
            let again = again.filter(|_| allowed.allows(plugin, name));
            if let Some(again) = again.filter(|a| candidates.iter().all(|c| id(c) != id(a))) {
                candidates.truncate(CANDIDATES - 1);
                candidates.push(again);
            }
        }
        tracing::debug!(
            "searched for {texts:?}, found {:?}",
            candidates.iter().map(id).collect::<Vec<_>>()
        );
        let today = self.today.unwrap_or_else(|| Local::now().date_naive());
        let choice = self.choose(asked, candidates, today).await?;
        let full = match (&choice, reply_to) {
            (Choice::Nothing, _) | (_, None) => None,
            (choice, Some(entry)) => {
                let for_answer = matches!(choice, Choice::Answer);
                Some(self.in_full(request, entry, for_answer).await?)
            }
        };
        let asked = Asked {
            request,
            earlier: full.as_ref(),
        };
        match choice {
            Choice::Action(action) => {
                self.fill(asked, action, today).await.map(Found::Proposal)
            }
            Choice::Answer => {
                let (prompt, options) = prompts::answer(asked, today);
                let text = self.llm.prompt(&prompt, options).await?;
                Ok(match text.trim() {
                    "" => Found::Nothing,
                    text => Found::Text(text.to_owned()),
                })
            }
            Choice::Nothing => Ok(Found::Nothing),
        }
    }

    /// Update an entry. What came of its request matters more than the history, which the
    /// user may have cleared by now, so a failure is only logged.
    async fn record(&self, entry: i64, update: HistoryUpdate) {
        if let Err(e) = self.history.update(entry, update).await {
            tracing::warn!("the history is not up to date: {e}");
        }
    }
}

#[async_trait]
impl CommandManager for LocalCommandManager {
    async fn propose(&self, request: &str, reply_to: Option<i64>) -> Result<Answer> {
        let request = request.trim();
        if request.is_empty() {
            return Err(Error::InvalidArgument("the request is empty".into()));
        }
        let earlier = match reply_to {
            Some(id) => {
                let entry = self.history.get(id).await?;
                let missing = || Error::NotFound(format!("history entry {id}"));
                Some(entry.ok_or_else(missing)?)
            }
            None => None,
        };
        let entry = self.history.create(request, reply_to).await?.id;
        let found = self.find(request, earlier.as_ref()).await;
        let update = match &found {
            Ok(Found::Proposal(proposal)) => HistoryUpdate::Proposed {
                plugin: proposal.action.namespace.clone(),
                action: proposal.action.name.clone(),
                input: proposal.input.clone(),
            },
            Ok(Found::Text(text)) => HistoryUpdate::Answered { text: text.clone() },
            Ok(Found::Nothing) => HistoryUpdate::NoAction,
            Err(e) => HistoryUpdate::Failed {
                error: e.to_string(),
            },
        };
        self.record(entry, update).await;
        let (proposal, text) = match found? {
            Found::Proposal(proposal) => (Some(proposal), None),
            Found::Text(text) => (None, Some(text)),
            Found::Nothing => (None, None),
        };
        Ok(Answer {
            entry,
            proposal,
            text,
        })
    }

    async fn run(&self, entry: i64, input: Map<String, Value>, confirmed: bool) -> Result<Value> {
        let update = HistoryUpdate::Running {
            input: input.clone(),
        };
        let started = self.history.update(entry, update).await?;
        let (Some(plugin), Some(action)) = (started.plugin, started.action) else {
            return Err(Error::InvalidArgument(format!("history entry {entry} has no action")));
        };
        let run = self
            .plugins
            .exec_as_assistant(&plugin, &action, input.clone().into(), confirmed);
        let result = run.await;
        let update = match &result {
            Ok(result) => HistoryUpdate::Done {
                result: result.clone(),
            },
            // It has not been run.
            Err(Error::NotConfirmed(_)) => HistoryUpdate::Proposed {
                plugin,
                action,
                input,
            },
            Err(e) => HistoryUpdate::Failed {
                error: e.to_string(),
            },
        };
        self.record(entry, update).await;
        result
    }
}
