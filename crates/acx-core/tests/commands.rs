//! LocalCommandManager with a language model that gives prepared answers.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use acx_core::llm::TokenStream;
use acx_core::plugins::load_builtin;
use acx_core::{
    ActionManager, ActionSpec, AllowedActions, AssistantSettings, CommandManager, DocManager,
    Error, ExecContext, GenerateOptions, LLMManager, LocalActionManager, LocalCommandManager,
    LocalDocManager, LocalPluginManager, ModelStatus, Plugin, PluginAction, PluginConfig,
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
        unreachable!("proposing runs nothing")
    }
}

async fn commands(allowed: &[&str], answers: &[Value]) -> (LocalCommandManager, Arc<Script>) {
    let docs: Arc<dyn DocManager> = Arc::new(LocalDocManager::open_in_memory().await.unwrap());
    let actions: Arc<dyn ActionManager> =
        Arc::new(LocalActionManager::open(Vec::new()).await.unwrap());
    let plugins = Arc::new(LocalPluginManager::new(actions.clone()));
    load_builtin(&*plugins, docs, actions.clone()).await.unwrap();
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
    (LocalCommandManager::new(actions, plugins, llm.clone()), llm)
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
    let proposal = commands.propose(request).await.unwrap().unwrap();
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
    let (commands, llm) = commands(&["docs/*"], &[queries(), json!("none")]).await;
    let proposal = commands.propose("Email Karen that I'm late").await.unwrap();
    assert_eq!(proposal, None);
    for (prompt, _) in &*llm.asked.lock().unwrap() {
        assert!(!prompt.contains("gmail"), "{prompt}");
    }
}

#[tokio::test]
async fn nothing_is_chosen_when_nothing_is_found() {
    let (commands, llm) = commands(&[], &[queries()]).await;
    assert_eq!(commands.propose("Email Karen").await.unwrap(), None);
    assert_eq!(llm.asked.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn common_words_find_nothing() {
    let answers = [json!(["to them", "the"])];
    let (commands, llm) = commands(&["docs/*", "gmail/*"], &answers).await;
    // "to" is in a phrase of `gmail/send_mail`, "a" in many descriptions.
    assert_eq!(commands.propose("give it to a zebra").await.unwrap(), None);
    assert_eq!(llm.asked.lock().unwrap().len(), 1);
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
    let proposal = with_missing.propose(request).await.unwrap().unwrap();
    assert_eq!(json!(proposal.input), json!({"to": "Karen"}));
    assert_eq!(proposal.missing, ["body"]);
    let schema = llm.asked.lock().unwrap()[3].1.json_schema.clone().unwrap();
    assert_eq!(schema["oneOf"].as_array().unwrap().len(), 1, "{schema}");

    // The model makes something up.
    let made_up = json!({"input": {"to": "Karen", "body": "Hope you are well!"}});
    let (made_up, _) = commands(&["gmail/*"], &[queries(), json!(1), made_up]).await;
    let proposal = made_up.propose(request).await.unwrap().unwrap();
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
    let proposal = retried.propose(request).await.unwrap().unwrap();
    assert_eq!(json!(proposal.input), right["input"]);
    let again = &llm.asked.lock().unwrap()[3].0;
    assert!(again.contains("wrong") && again.contains("copies"), "{again}");

    let (failed, _) = commands(&["gmail/*"], &[queries(), json!(1), wrong.clone(), wrong]).await;
    let error = failed.propose(request).await.unwrap_err();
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
    let proposal = commands.propose(request).await.unwrap().unwrap();
    assert_eq!(json!(proposal.input), input);
}

#[tokio::test]
async fn an_empty_request_or_an_odd_one_is_no_panic() {
    let (blank, _) = commands(&["gmail/*"], &[]).await;
    assert!(matches!(blank.propose("  ").await, Err(Error::InvalidArgument(_))));
    let (odd, _) = commands(&["gmail/*"], &[json!(["???", "email"]), json!("none")]).await;
    assert_eq!(odd.propose("?!").await.unwrap(), None);
}
