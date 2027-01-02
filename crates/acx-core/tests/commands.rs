//! LocalCommandManager with a language model that gives prepared answers.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use acx_core::llm::TokenStream;
use acx_core::plugins::load_builtin;
use acx_core::{
    ActionManager, ActionSpec, AllowedActions, AssistantSettings, CommandManager, DocManager,
    Error, ExecContext, GenerateOptions, LLMManager, LocalActionManager, LocalCommandManager,
    LocalDocManager, LocalHistoryManager, HistoryManager, HistoryState, LocalPluginManager, ModelStatus, Plugin, PluginAction, PluginConfig,
    PluginManager, PluginSettings, Proposal, Result,
};
use async_trait::async_trait;
use serde_json::{json, Value};

/// Gives these answers in turn, and keeps what it was asked.
#[derive(Default)]
struct Script {
    answers: Mutex<VecDeque<Result<String>>>,
    asked: Mutex<Vec<(String, GenerateOptions)>>,
}

#[async_trait]
impl LLMManager for Script {
    async fn status(&self) -> ModelStatus {
        ModelStatus::Ready
    }

    async fn wait_ready(&self) -> Result<()> {
        Ok(())
    }

    async fn prompt_stream(&self, prompt: &str, options: GenerateOptions) -> Result<TokenStream> {
        self.asked.lock().unwrap().push((prompt.to_owned(), options));
        let answer = self.answers.lock().unwrap().pop_front();
        let answer = answer.expect("no more is asked")?;
        Ok(Box::pin(futures::stream::iter([Ok(answer)])))
    }
}

/// Never run here.
struct Gmail;

#[async_trait]
impl Plugin for Gmail {
    fn get_config(&self) -> PluginConfig {
        let text = json!({"type": "string"});
        let mail = json!({
            "type": "object", "additionalProperties": false,
            "properties": {
                "to": text, "subject": text, "body": text,
                "copies": {"type": "integer", "maximum": 5}
            },
            "required": ["to", "body"]
        });
        let send = ActionSpec::new("Send an email", mail).phrase("write to someone");
        let count = ActionSpec::new("Count the unread messages", json!({"type": "object"}));
        PluginConfig {
            name: "gmail".into(),
            actions: vec![
                PluginAction::new("send_mail", send),
                PluginAction::new("count", count).read_only(),
            ],
        }
    }

    async fn exec(&self, _: &ExecContext, _: &str, _: Value) -> Result<Value> {
        unreachable!("only documents and the history are used")
    }
}

async fn commands(allowed: &[&str], answers: &[Value]) -> (LocalCommandManager, Arc<Script>) {
    let (commands, llm, _) = with_history(allowed, answers).await;
    (commands, llm)
}

async fn with_history(
    allowed: &[&str],
    answers: &[Value],
) -> (LocalCommandManager, Arc<Script>, Arc<LocalHistoryManager>) {
    let history = Arc::new(LocalHistoryManager::open_in_memory().await.unwrap());
    let docs: Arc<dyn DocManager> = Arc::new(LocalDocManager::open_in_memory().await.unwrap());
    let actions: Arc<dyn ActionManager> =
        Arc::new(LocalActionManager::open(Vec::new()).await.unwrap());
    let plugins = Arc::new(LocalPluginManager::new(actions.clone()));
    load_builtin(&*plugins, docs, actions.clone(), history.clone()).await.unwrap();
    plugins.load(Arc::new(Gmail), PluginSettings::default()).await.unwrap();
    let settings = AssistantSettings {
        allowed_actions: AllowedActions::parse(allowed).unwrap(),
        ..AssistantSettings::default()
    };
    plugins.set_assistant(settings).await.unwrap();
    let llm = Arc::new(Script::default());
    // Texts are for answers that are no JSON.
    let answers = answers.iter().map(|answer| {
        Ok(answer.as_str().map_or_else(|| answer.to_string(), str::to_owned))
    });
    llm.answers.lock().unwrap().extend(answers);
    let commands = LocalCommandManager::new(actions, plugins, llm.clone(), history.clone());
    (commands, llm, history)
}

fn name(proposal: &Proposal) -> String {
    format!("{}/{}", proposal.action.namespace, proposal.action.name)
}

fn queries() -> Value {
    json!(["send an email", "write to someone"])
}

#[tokio::test]
async fn a_request_becomes_an_action_with_its_input() {
    let input = json!({"to": "Karen", "body": "The package arrived"});
    let answers = [queries(), json!(1), json!({"input": input})];
    let (commands, llm) = commands(&["docs/*", "gmail/*"], &answers).await;
    let request = "Email Karen that the package arrived";
    let proposal = commands.propose(request, None).await.unwrap().proposal.unwrap();
    assert_eq!(name(&proposal), "gmail/send_mail");
    assert!(!proposal.action.spec.read_only);
    assert_eq!(json!(proposal.input), input);
    assert!(proposal.missing.is_empty());

    let asked = llm.asked.lock().unwrap();
    assert_eq!(asked.len(), 3);
    for (prompt, options) in &*asked {
        assert!(prompt.contains(request), "{prompt}");
        assert_eq!(options.temperature, 0.0);
        assert!(options.json_schema.is_some() || !options.choices.is_empty());
    }
    assert!(asked[1].0.contains("1. gmail/send_mail: Send an email"), "{}", asked[1].0);
}

#[tokio::test]
async fn only_actions_that_the_assistant_may_run_are_offered() {
    let (commands, llm) = commands(&["docs/*"], &[queries(), json!("none"), json!("none")]).await;
    let proposal = commands.propose("Email Karen that I'm late", None).await.unwrap().proposal;
    assert_eq!(proposal, None);
    for (prompt, _) in &*llm.asked.lock().unwrap() {
        assert!(!prompt.contains("gmail"), "{prompt}");
    }
}

#[tokio::test]
async fn without_any_action_the_model_can_only_answer_or_not() {
    let (commands, llm) = commands(&[], &[queries(), json!("none")]).await;
    let answer = commands.propose("Email Karen", None).await.unwrap();
    assert_eq!((answer.proposal, answer.text), (None, None));
    let asked = llm.asked.lock().unwrap();
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[1].1.choices, ["answer", "none"]);
}

#[tokio::test]
async fn a_request_that_takes_no_action_is_answered() {
    let answers = [queries(), json!("answer"), json!(" Paris.\n")];
    let (commands, llm, history) = with_history(&["docs/*", "gmail/*"], &answers).await;
    let answer = commands.propose("What is the capital of France?", None).await.unwrap();
    assert_eq!((answer.proposal, answer.text.as_deref()), (None, Some("Paris.")));
    let entry = history.get(answer.entry).await.unwrap().unwrap();
    assert_eq!((entry.state, entry.result), (HistoryState::Answered, Some(json!("Paris."))));
    // There is nothing to run.
    let run = commands.run(answer.entry, object(json!({})), true).await;
    assert!(matches!(run, Err(Error::InvalidArgument(_))));
    {
        let asked = llm.asked.lock().unwrap();
        // The actions found are still offered.
        assert!(asked[1].0.contains("1. gmail/send_mail"), "{}", asked[1].0);
        let options = &asked[2].1;
        assert!(options.json_schema.is_none() && options.choices.is_empty());
    }

    // It can also say so when asked again.
    llm.answers.lock().unwrap().extend(
        [queries().to_string(), "none".into(), "answer".into(), "Madrid.".into()].map(Ok),
    );
    let second = commands.propose("And of Spain?", None).await.unwrap();
    assert_eq!(second.text.as_deref(), Some("Madrid."));
    llm.asked.lock().unwrap().truncate(3);

    // A reply to it brings the answer, whose words are not the user's.
    let input = json!({"to": "Karen", "body": "Paris"});
    llm.answers.lock().unwrap().extend([
        Ok(queries().to_string()),
        Ok("1".into()),
        Ok(json!({"input": input}).to_string()),
    ]);
    let reply = commands.propose("Email that to Karen", Some(answer.entry)).await.unwrap();
    let proposal = reply.proposal.unwrap();
    assert_eq!((json!(proposal.input), proposal.from_result), (input, vec!["body".to_owned()]));
    let prompt = llm.asked.lock().unwrap()[3].0.clone();
    assert!(prompt.contains("Your answer: Paris."), "{prompt}");

    // And an answer to a reply is given what the reply is to.
    llm.answers.lock().unwrap().extend(
        [queries().to_string(), "answer".into(), "  ".into()].map(Ok),
    );
    let reply = commands.propose("Why?", Some(answer.entry)).await.unwrap();
    // It has nothing to say.
    assert_eq!((reply.proposal, reply.text), (None, None));
    let prompt = llm.asked.lock().unwrap().last().unwrap().0.clone();
    assert!(prompt.contains("Your answer: Paris.") && prompt.contains("Why?"), "{prompt}");
}

#[tokio::test]
async fn common_words_find_nothing() {
    let answers = [json!(["to them", "the"]), json!("none")];
    let (commands, llm) = commands(&["docs/*", "gmail/*"], &answers).await;
    // "to" is in a phrase of `gmail/send_mail`, "a" in many descriptions.
    assert_eq!(commands.propose("give it to a zebra", None).await.unwrap().proposal, None);
    assert_eq!(llm.asked.lock().unwrap()[1].1.choices, ["answer", "none"]);
}

#[tokio::test]
async fn missing_parameters_are_named_and_the_others_kept() {
    let request = "Email Karen";
    // The model says so itself, and is asked for what it can fill in.
    let answers = [
        queries(),
        json!(1),
        json!({"missing": ["to", "body"]}),
        json!({"input": {"to": "Karen"}}),
    ];
    let (with_missing, llm) = commands(&["gmail/*"], &answers).await;
    let proposal = with_missing.propose(request, None).await.unwrap().proposal.unwrap();
    assert_eq!(json!(proposal.input), json!({"to": "Karen"}));
    assert_eq!(proposal.missing, ["body"]);
    let schema = llm.asked.lock().unwrap()[3].1.json_schema.clone().unwrap();
    assert_eq!(schema["oneOf"].as_array().unwrap().len(), 1, "{schema}");

    // The model makes something up.
    let made_up = json!({"input": {"to": "Karen", "body": "Hope you are well!"}});
    let (made_up, _) = commands(&["gmail/*"], &[queries(), json!(1), made_up]).await;
    let proposal = made_up.propose(request, None).await.unwrap().proposal.unwrap();
    assert_eq!(json!(proposal.input), json!({"to": "Karen"}));
    assert_eq!(proposal.missing, ["body"]);
}

#[tokio::test]
async fn input_that_breaks_the_schema_is_asked_for_once_more() {
    let wrong = json!({"input": {"to": "Karen", "body": "9 copies", "copies": 9}});
    let right = json!({"input": {"to": "Karen", "body": "9 copies"}});
    let request = "Email Karen 9 copies";
    let answers = [queries(), json!(1), wrong.clone(), right.clone()];
    let (retried, llm) = commands(&["gmail/*"], &answers).await;
    let proposal = retried.propose(request, None).await.unwrap().proposal.unwrap();
    assert_eq!(json!(proposal.input), right["input"]);
    let again = &llm.asked.lock().unwrap()[3].0;
    assert!(again.contains("wrong") && again.contains("copies"), "{again}");

    let (failed, _) = commands(&["gmail/*"], &[queries(), json!(1), wrong.clone(), wrong]).await;
    let error = failed.propose(request, None).await.unwrap_err();
    assert!(matches!(error, Error::Validation(_)), "{error}");
}

#[tokio::test]
async fn an_action_whose_schema_has_no_grammar_is_still_filled_in() {
    let (commands, llm) = commands(&["gmail/*"], &[queries(), json!(1)]).await;
    let input = json!({"to": "Karen", "body": "the package arrived"});
    llm.answers.lock().unwrap().extend([
        Err(Error::InvalidSchema("no grammar".into())),
        Ok(json!({"input": input}).to_string()),
    ]);
    let request = "Email Karen that the package arrived";
    let proposal = commands.propose(request, None).await.unwrap().proposal.unwrap();
    assert_eq!(json!(proposal.input), input);
}

#[tokio::test]
async fn an_empty_request_or_an_odd_one_is_no_panic() {
    let (blank, _) = commands(&["gmail/*"], &[]).await;
    assert!(matches!(blank.propose("  ", None).await, Err(Error::InvalidArgument(_))));
    let (odd, _) = commands(&["gmail/*"], &[json!(["???", "email"]), json!("none"), json!("none")]).await;
    assert_eq!(odd.propose("?!", None).await.unwrap().proposal, None);
}

fn object(value: Value) -> serde_json::Map<String, Value> {
    value.as_object().unwrap().clone()
}

/// Answers that propose `docs/create` or `docs/list`, whichever number that has.
fn answers_for(input: Value) -> [Value; 3] {
    [json!(["documents", "create a document"]), json!(1), json!({"input": input})]
}

#[tokio::test]
async fn requests_and_what_came_of_them_go_into_the_history() {
    let input = json!({"name": "trip", "contents": {"text": "pack"}});
    let (commands, llm, history) = with_history(&["docs/create"], &answers_for(input)).await;
    let answer = commands.propose(" Create trip: pack ", None).await.unwrap();
    let entry = history.get(answer.entry).await.unwrap().unwrap();
    assert_eq!((entry.request.as_str(), entry.state), ("Create trip: pack", HistoryState::Proposed));
    assert_eq!(entry.action.as_deref(), Some("create"));
    assert_eq!(entry.input, Some(answer.proposal.unwrap().input));

    // It needs to be confirmed, and can then be run with other input, once.
    let input = object(json!({"name": "trip-2", "contents": {"text": "pack"}}));
    let error = commands.run(answer.entry, input.clone(), false).await.unwrap_err();
    assert!(matches!(error, Error::NotConfirmed(_)), "{error}");
    let state = history.get(answer.entry).await.unwrap().unwrap().state;
    assert_eq!(state, HistoryState::Proposed);
    let result = commands.run(answer.entry, input.clone(), true).await.unwrap();
    assert_eq!(result["name"], "trip-2");
    let entry = history.get(answer.entry).await.unwrap().unwrap();
    assert_eq!(entry.state, HistoryState::Done);
    assert_eq!((entry.input, entry.result), (Some(input.clone()), Some(result)));
    let again = commands.run(answer.entry, input.clone(), true).await;
    assert!(matches!(again, Err(Error::InvalidArgument(_))));

    // The name is taken. Another one can be tried.
    llm.answers.lock().unwrap().extend(
        answers_for(json!({"name": "trip-2", "contents": {}})).map(|a| Ok(a.to_string())),
    );
    let answer = commands.propose("Create trip-2 again", None).await.unwrap();
    commands.run(answer.entry, input.clone(), true).await.unwrap_err();
    let entry = history.get(answer.entry).await.unwrap().unwrap();
    assert_eq!(entry.state, HistoryState::Failed);
    assert!(entry.error.unwrap().contains("trip-2"));
    let input = object(json!({"name": "trip-3", "contents": {}}));
    commands.run(answer.entry, input, true).await.unwrap();

    // No action, and no model.
    llm.answers.lock().unwrap().extend([Ok("[\"zebra\"]".into()), Ok("none".into()), Err(Error::Llm("broken".into()))]);
    let answer = commands.propose("zebra", None).await.unwrap();
    let state = history.get(answer.entry).await.unwrap().unwrap().state;
    assert_eq!(state, HistoryState::NoAction);
    commands.propose("giraffe", None).await.unwrap_err();
    let latest = history.list(&Default::default()).await.unwrap().items.remove(0);
    assert_eq!((latest.request.as_str(), latest.state), ("giraffe", HistoryState::Failed));
}

#[tokio::test]
async fn a_reply_brings_only_the_entry_it_is_to() {
    let (commands, llm, history) = with_history(&["docs/*"], &[]).await;
    let first = history.create("the very first request", None).await.unwrap().id;
    let second = history.create("show my documents", Some(first)).await.unwrap().id;
    let proposed = acx_core::HistoryUpdate::Proposed {
        plugin: "docs".into(),
        action: "list".into(),
        input: object(json!({})),
    };
    history.update(second, proposed).await.unwrap();
    let result = json!({"items": [{"name": "ideas"}, {"name": "trip-plan"}]});
    history.update(second, acx_core::HistoryUpdate::Done { result }).await.unwrap();

    // Nothing in the request or the queries finds an action, but the earlier one is offered.
    llm.answers.lock().unwrap().extend([
        Ok(json!(["zebra", "giraffe"]).to_string()),
        Ok("1".into()),
        Ok(json!({"input": {}}).to_string()),
    ]);
    let answer = commands.propose("again please", Some(second)).await.unwrap();
    assert_eq!(name(answer.proposal.as_ref().unwrap()), "docs/list");
    assert!(answer.proposal.unwrap().from_result.is_empty());
    let entry = history.get(answer.entry).await.unwrap().unwrap();
    assert_eq!(entry.reply_to, Some(second));
    for (prompt, _) in llm.asked.lock().unwrap().drain(..) {
        assert!(prompt.contains("again please"), "{prompt}");
        assert!(prompt.contains("show my documents") && prompt.contains("trip-plan"), "{prompt}");
        assert!(!prompt.contains("the very first request"), "{prompt}");
    }

    // A name that only the result has is kept, and pointed out.
    let (commands, _, history2) = with_history(
        &["docs/get"],
        &[json!(["get a document"]), json!(1), json!({"input": {"name": "trip-plan"}})],
    )
    .await;
    let earlier = history2.create("show my documents", None).await.unwrap().id;
    let result = json!([{"name": "trip-plan"}]);
    history2.update(earlier, acx_core::HistoryUpdate::Done { result }).await.unwrap();
    let proposal = commands.propose("get the last one", Some(earlier)).await.unwrap().proposal.unwrap();
    assert_eq!(json!(proposal.input), json!({"name": "trip-plan"}));
    assert_eq!(proposal.from_result, ["name"]);

    let error = commands.propose("and this?", Some(99)).await.unwrap_err();
    assert!(matches!(error, Error::NotFound(_)), "{error}");
    assert_eq!(history2.list(&Default::default()).await.unwrap().total, 2);
}

#[tokio::test]
async fn more_of_a_long_result_is_used_where_it_matters() {
    let (commands, llm, history) = with_history(&["gmail/*"], &[]).await;
    let page = history.create("open the page", None).await.unwrap().id;
    let result = json!("word ".repeat(10_000));
    history.update(page, acx_core::HistoryUpdate::Done { result }).await.unwrap();
    let mut words = Vec::new();
    for (choice, last) in [
        ("answer", "Words.".to_owned()),
        ("1", json!({"input": {"to": "that", "body": "that"}}).to_string()),
    ] {
        llm.answers.lock().unwrap().extend([queries().to_string(), choice.into(), last].map(Ok));
        commands.propose("Email or summarize that", Some(page)).await.unwrap();
        let asked: Vec<_> = llm.asked.lock().unwrap().drain(..).collect();
        words.push(asked.iter().map(|(p, _)| p.matches("word ").count()).collect::<Vec<_>>());
        assert!(asked[2].0.contains(" …"));
    }
    // 1500 bytes to find the action. Then almost all of the context, here of 4096 tokens with
    // two bytes each, or a quarter of it.
    assert_eq!((&words[0][..2], &words[1][..2]), (&[300, 300][..], &[300, 300][..]));
    assert!((1000..1300).contains(&words[0][2]), "{words:?}");
    assert!((400..420).contains(&words[1][2]), "{words:?}");
}
