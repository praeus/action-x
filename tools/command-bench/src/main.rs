//! Runs sample requests through the planned flow (search prompts, search, choose,
//! fill) and reports how often a model gets each step right, and how long it takes.
//! No action is run.
//!
//! `cargo run --release -- <model.gguf>... [--new | --check | --reply | --answer | --answer-new | --long] [--old] [--old-search] [--app] [--gpu-layers N] [--threads N] [--limit N]`
//!
//! `--new` uses the requests that the program was not tuned to. `--check` uses those that
//! try the check of values against the request, `ground.rs`: half leave out something
//! required, and in the others a good value may use other words than the request.
//! With `--app` the results also say what the model answered before that check.
//! `--reply` uses replies to an earlier request, and needs `--app`. So does `--answer`, for
//! requests that the model should answer itself, and others that look like those (the prompts
//! were tuned to these, and not to `--answer-new`); and
//! `--long`, for replies to a long text, whose answers are for you to judge.
//! `--old` leaves out what
//! the first round did not have: the other search, the check of values against the
//! request, and the dates of the coming days. `--old-search` leaves out only the search.
//! `--app` runs what the app itself uses, `LocalCommandManager`, instead of the copy here
//! that the versions were tried out in; it reports only whole requests.
//! `--gpu-layers` needs the feature `vulkan` or `cuda`.

mod ground;
mod index;
mod llm;
mod schema;
mod words;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use acx_core::llm::TokenStream;
use acx_core::plugins::builtin;
use acx_core::{
    Action, ActionDef, ActionManager, ActionQuery, AllowedActions, AssistantSettings, CommandManager,
    DocManager, GenerateOptions, HistoryManager, HistoryUpdate, LLMManager, LocalCommandManager, LocalActionManager,
    LocalDocManager, LocalHistoryManager, LocalPluginManager, MatchWords, ModelStatus, Plugin, PluginManager, PluginSettings,
};
use acx_core::llm::{LlmConfig, LocalLLMManager};
use acx_core::ModelFile;
use llama_cpp_2::llama_backend::LlamaBackend;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use index::Index;
use llm::{Llm, Reply};

/// What the plan proposes to let the LLM use, and the made-up plugins of actions.json.
const ALLOWED: [&str; 14] = [
    "docs/*", "http/*", "browser/*", "forms/*", "env/get", "env/list", "history/*", "gmail/*", "calendar/*",
    "timer/*", "reddit/*", "facebook/*", "livejournal/*", "hello/*",
];
const CANDIDATES: usize = 5;
const TODAY: &str = "Monday 2026-12-28";
const NEXT_DAYS: &str = " Tomorrow is Tuesday 2026-12-29, then Wednesday 2026-12-30, \
    Thursday 2026-12-31, Friday 2027-01-01, Saturday 2027-01-02 and Sunday 2027-01-03.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    request: String,
    /// `plugin/action`, or null if none fits.
    action: Option<String>,
    /// The model should answer it itself. Only for those without an action.
    #[serde(default)]
    answer: bool,
    /// By JSON Pointer. A text need only be part of the value, in any case.
    #[serde(default)]
    input: BTreeMap<String, Value>,
    /// Required parameters that the request does not give.
    #[serde(default)]
    missing: Vec<String>,
    /// The history entry that the request is a reply to.
    #[serde(default)]
    earlier: Option<Earlier>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Earlier {
    request: String,
    /// `plugin/action`, or null if none was found.
    action: Option<String>,
    #[serde(default)]
    input: serde_json::Map<String, Value>,
    /// Null if it was not run.
    #[serde(default)]
    result: Value,
    /// A file of the repository whose text is the result.
    #[serde(default)]
    result_file: Option<PathBuf>,
    /// What the model answered, if there is no action.
    #[serde(default)]
    answer: Option<String>,
}

/// Put the entry that a case replies to into the history.
async fn add_earlier(history: &dyn HistoryManager, earlier: &Earlier) -> i64 {
    let id = history.create(&earlier.request, None).await.unwrap().id;
    let Some((plugin, action)) = earlier.action.as_ref().and_then(|a| a.split_once('/')) else {
        let update = match &earlier.answer {
            Some(text) => HistoryUpdate::Answered { text: text.clone() },
            None => HistoryUpdate::NoAction,
        };
        history.update(id, update).await.unwrap();
        return id;
    };
    let (plugin, action, input) = (plugin.to_owned(), action.to_owned(), earlier.input.clone());
    history.update(id, HistoryUpdate::Proposed { plugin, action, input }).await.unwrap();
    let result = match &earlier.result_file {
        Some(file) => std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(file)).unwrap().into(),
        None => earlier.result.clone(),
    };
    if !result.is_null() {
        history.update(id, HistoryUpdate::Done { result }).await.unwrap();
    }
    id
}

#[derive(Serialize)]
struct Outcome {
    request: String,
    expected: Option<String>,
    queries: Vec<String>,
    candidates: Vec<String>,
    /// Whether the user's words alone find the action.
    found_by_words: bool,
    found: bool,
    chosen: Option<String>,
    chosen_right: bool,
    /// The answer to filling the expected action, whatever was chosen.
    filled: Option<String>,
    /// The same after the check against the request.
    checked: Option<String>,
    valid: bool,
    filled_right: bool,
    all_right: bool,
    seconds: [f64; 3],
}

fn id(action: &Action) -> String {
    format!("{}/{}", action.namespace, action.name)
}

async fn registry(dir: &Path) -> (Arc<dyn ActionManager>, Arc<LocalPluginManager>) {
    let docs: Arc<dyn DocManager> =
        Arc::new(LocalDocManager::open(&dir.join("app.db")).await.unwrap());
    let actions: Arc<dyn ActionManager> =
        Arc::new(LocalActionManager::open(Vec::new()).await.unwrap());
    let manager = LocalPluginManager::new(actions.clone());
    let history = Arc::new(LocalHistoryManager::open(dir.join("app.db")).await.unwrap());
    let mut plugins = builtin(docs, actions.clone(), history);
    let more: [Arc<dyn Plugin>; 4] = [
        Arc::new(acx_http::HttpPlugin::new().unwrap()),
        Arc::new(acx_env::EnvPlugin::new(Arc::new(acx_env::EnvStore::new(dir.join("env.json"))))),
        Arc::new(acx_browser::BrowserPlugin::new(Arc::new(acx_browser::UnavailableBrowser))),
        Arc::new(acx_forms::FormsPlugin::new(Arc::new(acx_forms::UnavailableForms))),
    ];
    plugins.extend(more);
    for plugin in plugins {
        manager.load(plugin, PluginSettings::default()).await.unwrap();
    }
    let made_up: Vec<ActionDef> = serde_json::from_str(include_str!("../actions.json")).unwrap();
    actions.add(made_up).await.unwrap();
    let settings = AssistantSettings {
        allowed_actions: AllowedActions::parse(ALLOWED).unwrap(),
        ..AssistantSettings::default()
    };
    manager.set_assistant(settings).await.unwrap();
    (actions, Arc::new(manager))
}

/// The results of all queries, merged by rank (reciprocal rank fusion).
async fn search(actions: &dyn ActionManager, index: Option<&Index>, queries: &[&str]) -> Vec<Action> {
    let query = ActionQuery::new()
        .allowed(AllowedActions::parse(ALLOWED).unwrap())
        .match_words(MatchWords::Any)
        .page(0, 20);
    let mut found: Vec<(f64, Action)> = Vec::new();
    for text in queries.iter().filter(|q| !q.trim().is_empty()) {
        let hits: Vec<Action> = match index {
            Some(index) => index.search(text).await,
            None => {
                let page = actions.search(text, &query).await.unwrap();
                page.items.into_iter().map(|hit| hit.action).collect()
            }
        };
        for (rank, action) in hits.into_iter().enumerate() {
            let score = 1.0 / (60.0 + rank as f64);
            match found.iter_mut().find(|(_, a)| id(a) == id(&action)) {
                Some((total, _)) => *total += score,
                None => found.push((score, action)),
            }
        }
    }
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    found.into_iter().take(CANDIDATES).map(|(_, action)| action).collect()
}

fn ask_queries(llm: &mut Llm, request: &str) -> Reply {
    let system = "You turn a user's request into search queries for a list of app actions. \
        Reply with a JSON array of 2 to 4 short queries. Each names the kind of action, with \
        different words, and leaves out names and details.\n\
        Example: \"Tell Bob I'm sick\" -> [\"send message\", \"send email\", \"write to someone\"]";
    llm.ask(system, request, &schema::queries(), 80)
}

fn ask_choice(llm: &mut Llm, request: &str, candidates: &[Action]) -> Reply {
    let system = "You pick the action that does what the user asks. Reply with its number only, \
        or none if no action does it.";
    let mut user = String::from("Actions:\n");
    for (n, action) in candidates.iter().enumerate() {
        user += &format!("{}. {}: {}", n + 1, id(action), action.spec.description);
        if !action.spec.phrases.is_empty() {
            let phrases: Vec<_> = action.spec.phrases.iter().take(2).cloned().collect();
            user += &format!(" (e.g. {})", phrases.join("; "));
        }
        user.push('\n');
    }
    user += &format!("none. No action fits\n\nRequest: {request}");
    llm.ask(system, &user, &schema::choice(candidates.len()), 4)
}

fn ask_fill(llm: &mut Llm, request: &str, action: &Action, days: &str) -> Reply {
    let system = format!(
        "You fill in the parameters of an action from the user's request. Today is {TODAY}.{days}\n\
        Reply with {{\"input\": {{...}}}}, using only what the request says. Leave out optional \
        parameters that it does not mention. If it does not give a required parameter, reply \
        with {{\"missing\": [\"name\"]}} instead. Never make up a value."
    );
    let user = format!(
        "Action: {}: {}\nParameters (JSON Schema): {}\n\nRequest: {request}",
        id(action),
        action.spec.description,
        schema::for_prompt(&action.spec.input_schema)
    );
    llm.ask(&system, &user, &schema::fill(&action.spec.input_schema), 300)
}

fn matches(actual: Option<&Value>, want: &Value) -> bool {
    match (actual, want) {
        (Some(actual), Value::String(want)) => {
            let text = actual.as_str().map_or_else(|| actual.to_string(), str::to_owned);
            text.to_lowercase().contains(&want.to_lowercase())
        }
        (actual, want) => actual == Some(want),
    }
}

/// Whether the answer is valid input, or a list of missing parameters, and whether it
/// is the expected one.
fn check(case: &Case, action: &Action, answer: &str) -> (bool, bool) {
    let Ok(answer) = serde_json::from_str::<Value>(answer) else { return (false, false) };
    if let Some(missing) = answer.get("missing") {
        let mut missing: Vec<String> = serde_json::from_value(missing.clone()).unwrap_or_default();
        missing.sort();
        missing.dedup();
        return (true, !case.missing.is_empty() && missing == case.missing);
    }
    let input = &answer["input"];
    let valid = jsonschema::validator_for(&action.spec.input_schema).unwrap().is_valid(input);
    let right = case.input.iter().all(|(path, want)| matches(input.pointer(path), want));
    (valid, valid && right && case.missing.is_empty())
}

async fn run(llm: &mut Llm<'_>, actions: &dyn ActionManager, index: Option<&Index>, improved: bool, case: &Case, all: &mut Vec<Reply>) -> Outcome {
    let request = case.request.as_str();
    let mut ask = |reply: Reply| {
        let seconds = reply.time.as_secs_f64();
        let text = reply.text.clone();
        all.push(reply);
        (text, seconds)
    };
    let (text, query_seconds) = ask(ask_queries(llm, request));
    let queries: Vec<String> = serde_json::from_str(&text).unwrap_or_default();
    let mut texts = vec![request];
    texts.extend(queries.iter().map(String::as_str));
    let has = |found: &[Action]| found.iter().any(|a| Some(id(a)) == case.action);
    let found_by_words = has(&search(actions, index, &[request]).await);
    let candidates = search(actions, index, &texts).await;
    let (chosen, choice_seconds) = match candidates.is_empty() {
        true => (None, 0.0),
        false => {
            let (text, seconds) = ask(ask_choice(llm, request, &candidates));
            let number = text.trim().parse::<usize>().ok();
            (number.and_then(|n| candidates.get(n - 1)).map(id), seconds)
        }
    };
    let chosen_right = chosen == case.action;
    let (mut filled, mut checked, mut valid, mut filled_right, mut fill_seconds) = (None, None, true, true, 0.0);
    if let Some((namespace, name)) = case.action.as_ref().and_then(|a| a.split_once('/')) {
        let action = actions.get(namespace, name).await.unwrap().expect("the expected action exists");
        let days = if improved { NEXT_DAYS } else { "" };
        let (text, seconds) = ask(ask_fill(llm, request, &action, days));
        let answer = match (improved, serde_json::from_str(&text)) {
            (true, Ok(answer)) => ground::check(request, &action, &answer).to_string(),
            _ => text.clone(),
        };
        (valid, filled_right) = check(case, &action, &answer);
        checked = Some(answer);
        (filled, fill_seconds) = (Some(text), seconds);
    }
    Outcome {
        request: case.request.clone(),
        expected: case.action.clone(),
        found_by_words,
        found: has(&candidates),
        candidates: candidates.iter().map(id).collect(),
        queries,
        all_right: chosen_right && filled_right,
        chosen,
        chosen_right,
        filled,
        checked,
        valid,
        filled_right,
        seconds: [query_seconds, choice_seconds, fill_seconds],
    }
}

/// Keeps the answers of the model that it passes on.
struct Recorder {
    llm: LocalLLMManager,
    answers: Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl LLMManager for Recorder {
    async fn status(&self) -> ModelStatus {
        self.llm.status().await
    }

    async fn wait_ready(&self) -> acx_core::Result<()> {
        self.llm.wait_ready().await
    }

    async fn models(&self) -> acx_core::Result<acx_core::LlmModels> {
        self.llm.models().await
    }

    async fn start_of(&self, text: &str, tokens: u32) -> acx_core::Result<String> {
        self.llm.start_of(text, tokens).await
    }

    async fn prompt_stream(&self, prompt: &str, options: GenerateOptions) -> acx_core::Result<TokenStream> {
        self.llm.prompt_stream(prompt, options).await
    }

    async fn prompt(&self, prompt: &str, options: GenerateOptions) -> acx_core::Result<String> {
        let answer = self.llm.prompt(prompt, options).await?;
        self.answers.lock().unwrap().push(answer.clone());
        Ok(answer)
    }
}

/// Run the requests through the app's own code.
async fn run_app(path: &Path, cases: &[Case], actions: Arc<dyn ActionManager>, plugins: Arc<LocalPluginManager>, threads: i32, gpu_layers: u32) -> Value {
    let mut config = LlmConfig::new(path.parent().unwrap());
    config.model = Some(ModelFile::new("", path.file_name().unwrap().to_string_lossy()));
    config.threads = Some(threads);
    config.gpu_layers = Some(gpu_layers);
    let llm = Arc::new(Recorder { llm: LocalLLMManager::start(config), answers: Mutex::default() });
    llm.wait_ready().await.expect("the model loads");
    let context = llm.models().await.unwrap().context_size;
    let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 28).unwrap();
    let history = Arc::new(LocalHistoryManager::open_in_memory().await.unwrap());
    let commands = LocalCommandManager::new(actions, plugins, llm.clone(), history.clone()).with_today(today);
    let history: Arc<dyn HistoryManager> = history;
    let (mut right, mut unchecked_right, mut none, mut missing, mut errors) = ([0, 0], [0, 0], [0, 0], [0, 0], 0);
    let (mut answered, mut declined, mut talked) = ([0, 0], [0, 0], Vec::new());
    let (mut times, mut outcomes) = (Vec::new(), Vec::new());
    for (n, case) in cases.iter().enumerate() {
        let reply_to = match &case.earlier {
            Some(earlier) => Some(add_earlier(&*history, earlier).await),
            None => None,
        };
        let started = std::time::Instant::now();
        let result = commands.propose(&case.request, reply_to).await;
        times.push(started.elapsed().as_secs_f64());
        let text = result.as_ref().ok().and_then(|answer| answer.text.clone());
        let result = result.map(|answer| answer.proposal);
        // After the search queries and the choice: the parameters, once or more.
        let answers = std::mem::take(&mut *llm.answers.lock().unwrap());
        let steps = if text.is_some() { 0 } else { answers.len() };
        let filled: Vec<Value> = answers.iter().take(steps).skip(2).filter_map(|a| serde_json::from_str(a).ok()).collect();
        // Without the check, the first answer would count.
        let unchecked_ok = match (&result, filled.first()) {
            (Ok(Some(p)), Some(first)) => case.action == Some(id(&p.action)) && check(case, &p.action, &first.to_string()).1,
            _ => matches!(result, Ok(None)) && case.action.is_none(),
        };
        // What the check took out of the last answer.
        let removed: serde_json::Map<String, Value> = match (&result, filled.last().and_then(|f| f["input"].as_object())) {
            (Ok(Some(p)), Some(input)) => input.clone().into_iter().filter(|(k, _)| !p.input.contains_key(k)).collect(),
            _ => Default::default(),
        };
        let (ok, answer) = match &result {
            // Whether it answered or said none is counted apart, as older versions could not.
            Ok(None) => (case.action.is_none(), json!(text)),
            Ok(Some(p)) => {
                let answer = match p.missing.is_empty() {
                    true => json!({ "input": p.input }),
                    false => json!({ "missing": p.missing }),
                };
                let ok = case.action == Some(id(&p.action)) && check(case, &p.action, &answer.to_string()).1;
                (ok, json!({ "action": id(&p.action), "input": p.input, "missing": p.missing, "from result": p.from_result }))
            }
            Err(e) => {
                errors += 1;
                (false, json!({ "error": e.to_string() }))
            }
        };
        unchecked_right[0] += unchecked_ok as usize;
        unchecked_right[1] += 1;
        let count = |of: &mut [usize; 2]| {
            of[0] += ok as usize;
            of[1] += 1;
        };
        count(&mut right);
        if case.action.is_none() {
            count(&mut none);
            let of = if case.answer { &mut answered } else { &mut declined };
            of[0] += (ok && text.is_some() == case.answer) as usize;
            of[1] += 1;
        } else if text.is_some() {
            talked.push(case.request.clone());
        }
        if !case.missing.is_empty() {
            count(&mut missing);
        }
        eprintln!("{}/{} {} {} {answer}", n + 1, cases.len(), if ok { "ok" } else { "--" }, case.request);
        outcomes.push(json!({ "request": case.request, "expected": case.action, "right": ok, "answer": answer, "filled": filled, "removed": removed, "right without the check": unchecked_ok, "seconds": times[n] }));
    }
    let share = |of: [usize; 2]| format!("{}/{}", of[0], of[1]);
    json!({
        "all right, start to end": share(right), "all right without the check": share(unchecked_right), "picked no action, when none fits": share(none),
        "answered, when it should": share(answered), "said none, when it takes another action": share(declined),
        "answered instead of acting": talked,
        "noticed a missing value": share(missing), "errors": errors, "context size": context,
        "seconds": { "median": percentile(times.clone(), 0.5), "p90": percentile(times.clone(), 0.9), "most": percentile(times, 1.0) },
        "outcomes": outcomes,
    })
}

/// The value that a share `at` of the times stays under.
fn percentile(mut times: Vec<f64>, at: f64) -> f64 {
    if times.is_empty() {
        return 0.0;
    }
    times.sort_by(f64::total_cmp);
    times[((times.len() - 1) as f64 * at).round() as usize]
}

fn report(outcomes: &[Outcome], cases: &[Case], replies: &[Reply]) -> Value {
    let count = |of: &dyn Fn(&Outcome, &Case) -> bool, ok: &dyn Fn(&Outcome) -> bool| {
        let of: Vec<_> = outcomes.iter().zip(cases).filter(|(o, c)| of(o, c)).collect();
        format!("{}/{}", of.iter().filter(|(o, _)| ok(o)).count(), of.len())
    };
    let real = |_: &Outcome, c: &Case| c.action.is_some();
    let complete = |_: &Outcome, c: &Case| c.action.is_some() && c.missing.is_empty();
    let step = |n: usize| {
        let times: Vec<f64> = outcomes.iter().map(|o| o.seconds[n]).filter(|s| *s > 0.0).collect();
        json!({ "median": percentile(times.clone(), 0.5), "p90": percentile(times, 0.9) })
    };
    let total: Vec<f64> = outcomes.iter().map(|o| o.seconds.iter().sum()).collect();
    let sum = |f: &dyn Fn(&Reply) -> Duration| replies.iter().map(f).sum::<Duration>().as_secs_f64();
    let prompt_tokens: usize = replies.iter().map(|r| r.prompt_tokens).sum();
    let tokens: usize = replies.iter().map(|r| r.tokens).sum();
    json!({
        "found with the user's words alone": count(&real, &|o| o.found_by_words),
        "found with search prompts too": count(&real, &|o| o.found),
        "right choice, when it was found": count(&|o, c| c.action.is_some() && o.found, &|o| o.chosen_right),
        "said none, when nothing fits": count(&|_, c| c.action.is_none(), &|o| o.chosen_right),
        "right values, given the right action": count(&complete, &|o| o.filled_right),
        "valid input": count(&real, &|o| o.valid),
        "noticed a missing value": count(&|_, c| !c.missing.is_empty(), &|o| o.filled_right),
        "wrongly said a value is missing": count(&complete, &|o| o.checked.as_deref().is_some_and(|c| c.starts_with("{\"missing"))),
        "all right, start to end": count(&|_, _| true, &|o| o.all_right),
        "seconds": { "search prompts": step(0), "choose": step(1), "fill": step(2),
                     "total": { "median": percentile(total.clone(), 0.5), "p90": percentile(total, 0.9) } },
        "prompt tokens per second": prompt_tokens as f64 / sum(&|r| r.prompt_time),
        "output tokens per second": tokens as f64 / sum(&|r| r.time - r.prompt_time),
        "longest prompt": replies.iter().map(|r| r.prompt_tokens).max(),
        "cut off by the token limit": replies.iter().filter(|r| !r.finished).count(),
    })
}

#[tokio::main]
async fn main() {
    let (mut models, mut limit) = (Vec::<PathBuf>::new(), usize::MAX);
    // As the app does: half the logical CPUs, from 1 to 8.
    let cpus = std::thread::available_parallelism().map_or(8, |n| n.get());
    let mut threads = (cpus / 2).clamp(1, 8) as i32;
    let (mut set, mut old, mut old_search, mut gpu_layers) = ("first", false, false, 0);
    let mut app = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut number = || args.next().and_then(|n| n.parse::<usize>().ok()).expect("a number");
        match arg.as_str() {
            "--threads" => threads = number() as i32,
            "--new" => set = "new",
            "--check" => set = "check",
            "--reply" => set = "reply",
            "--answer" => set = "answer",
            "--answer-new" => set = "answer-new",
            "--long" => set = "long",
            "--old" => old = true,
            "--app" => app = true,
            "--old-search" => old_search = true,
            "--gpu-layers" => gpu_layers = number() as u32,
            "--limit" => limit = number(),
            _ => models.push(arg.into()),
        }
    }
    assert!(!models.is_empty(), "name one or more GGUF files");
    assert!(app || !matches!(set, "reply" | "answer" | "answer-new" | "long"), "--{set} needs --app");

    let cases: Vec<Case> = serde_json::from_str(match set {
        "new" => include_str!("../requests-new.json"),
        "check" => include_str!("../requests-check.json"),
        "reply" => include_str!("../requests-reply.json"),
        "answer" => include_str!("../requests-answer.json"),
        "answer-new" => include_str!("../requests-answer-new.json"),
        "long" => include_str!("../requests-long.json"),
        _ => include_str!("../requests.json"),
    })
    .unwrap();
    let cases = &cases[..cases.len().min(limit)];
    let dir = tempfile::tempdir().unwrap();
    let (actions, plugins) = registry(dir.path()).await;
    let index = match old || old_search {
        true => None,
        false => {
            let query = ActionQuery::new().allowed(AllowedActions::parse(ALLOWED).unwrap()).page(0, 200);
            Some(Index::new(actions.list(&query).await.unwrap().items).await)
        }
    };
    let results = Path::new(env!("CARGO_MANIFEST_DIR")).join("results");
    std::fs::create_dir_all(&results).unwrap();
    if app {
        for path in &models {
            let mut summary = run_app(path, cases, actions.clone(), plugins.clone(), threads, gpu_layers).await;
            let name = path.file_stem().unwrap().to_string_lossy();
            let name = format!("{name}.{set}-requests.app{}", if gpu_layers > 0 { "-gpu" } else { "" });
            std::fs::write(results.join(format!("{name}.json")), serde_json::to_vec_pretty(&summary).unwrap()).unwrap();
            summary.as_object_mut().unwrap().remove("outcomes");
            println!("{name}, {threads} threads\n{}", serde_json::to_string_pretty(&summary).unwrap());
        }
        return;
    }
    let mut backend = LlamaBackend::init().unwrap();
    backend.void_logs();

    for path in &models {
        let name = path.file_stem().unwrap().to_string_lossy();
        let version = match (old, old_search) {
            (true, _) => "old",
            (_, true) => "third-old-search",
            _ => "third",
        };
        let version = if gpu_layers > 0 { format!("{version}-gpu") } else { version.to_owned() };
        let name = format!("{name}.{set}-requests.{version}");
        let model = llm::load(&backend, path, gpu_layers);
        let mut llm = Llm::new(&backend, &model, threads);
        let (mut outcomes, mut replies) = (Vec::new(), Vec::new());
        for (n, case) in cases.iter().enumerate() {
            let outcome = run(&mut llm, &*actions, index.as_ref(), !old, case, &mut replies).await;
            eprintln!("{name} {}/{} {} {}", n + 1, cases.len(), if outcome.all_right { "ok" } else { "--" }, case.request);
            outcomes.push(outcome);
        }
        let summary = report(&outcomes, cases, &replies);
        println!("{name}, {threads} threads\n{}", serde_json::to_string_pretty(&summary).unwrap());
        let file = results.join(format!("{name}.json"));
        let all = json!({ "model": name, "threads": threads, "summary": summary, "outcomes": outcomes });
        std::fs::write(&file, serde_json::to_vec_pretty(&all).unwrap()).unwrap();
    }
}
