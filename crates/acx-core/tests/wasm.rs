//! WASM plugins, run for real: the sample `plugins/hello`, and `probe-plugin`,
//! which tries out what plugins can and cannot do. Building them needs
//! `rustup target add wasm32-wasip2`.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use acx_core::plugins::{assistant_settings, builtin, load_listed, PluginFolders};
use acx_core::{
    ActionManager, AssistantSettings, DocManager, Error, ExecContext, LocalActionManager, LocalDocManager, LocalHistoryManager,
    LocalManager, LocalPluginManager, Manager, ManagerConfig, Plugin, PluginConfig, PluginManager,
    PluginSettings, Result, Scope,
};
use async_trait::async_trait;
use serde_json::{json, Value};
use tempfile::TempDir;
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

/// Build a plugin of this repository once, and return its binary.
fn build(folder: &str, name: &str) -> PathBuf {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join(folder);
    // Not the plugin's own `target`, which `package_plugin` may be using.
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-plugins");
    let status = Command::new(env!("CARGO"))
        .args(["build", "--release", "--target", "wasm32-wasip2"])
        .arg("--manifest-path")
        .arg(folder.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(&target)
        .status()
        .unwrap();
    assert!(
        status.success(),
        "{name} does not build; is the target there? `rustup target add wasm32-wasip2`"
    );
    target.join(format!("wasm32-wasip2/release/{name}.wasm"))
}

fn hello_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| build("../../plugins/hello", "hello"))
}

fn probe_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| build("tests/probe-plugin", "probe_plugin"))
}

/// Write the folder of the plugin `hello`, as it is packaged.
fn write_hello(folder: &Path) {
    fs::create_dir_all(folder).unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/hello");
    for file in ["plugin.json", "metadata.json", "actions.json"] {
        fs::copy(source.join(file), folder.join(file)).unwrap();
    }
    fs::copy(hello_wasm(), folder.join("hello.wasm")).unwrap();
}

/// Write the folder of a plugin made of `probe-plugin`, with an action for each of
/// these targets. One named `kept_<target>` is ephemeral.
fn write_probe(folder: &Path, name: &str, actions: &[&str]) {
    fs::create_dir_all(folder).unwrap();
    let action = |name: &&str| {
        let target = name.strip_prefix("kept_");
        json!({
            "name": name, "wasm": "code.wasm", "target": target.unwrap_or(name),
            "ephemeral": target.is_some(), "description": "Try it",
            "input_schema": {"type": "object"}, "output_schema": {}
        })
    };
    let actions: Vec<_> = actions.iter().map(action).collect();
    write_json(&folder.join("plugin.json"), json!({"name": name}));
    write_json(&folder.join("metadata.json"), json!({}));
    write_json(&folder.join("actions.json"), json!(actions));
    fs::copy(probe_wasm(), folder.join("code.wasm")).unwrap();
}

fn write_json(path: &Path, value: Value) {
    fs::write(path, value.to_string()).unwrap();
}

/// Zip the files of a folder, with `prefix` before their names.
fn zip_folder(folder: &Path, prefix: &str, to: &Path) {
    let mut zip = ZipWriter::new(File::create(to).unwrap());
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap();
        zip.start_file(format!("{prefix}{name}"), SimpleFileOptions::default())
            .unwrap();
        zip.write_all(&fs::read(&path).unwrap()).unwrap();
    }
    zip.finish().unwrap();
}

fn settings(value: Value) -> PluginSettings {
    serde_json::from_value(value).unwrap()
}

struct App {
    dir: TempDir,
    docs: Arc<dyn DocManager>,
    actions: Arc<dyn ActionManager>,
    plugins: Arc<LocalPluginManager>,
}

impl App {
    async fn new() -> Self {
        Self::start(tempfile::tempdir().unwrap()).await
    }

    /// Start with the plugins that `dir` lists.
    async fn start(dir: TempDir) -> Self {
        let docs: Arc<dyn DocManager> = Arc::new(LocalDocManager::open_in_memory().await.unwrap());
        let actions: Arc<dyn ActionManager> =
            Arc::new(LocalActionManager::open(Vec::new()).await.unwrap());
        let folders = PluginFolders {
            plugins: dir.path().join("plugins"),
            logs: dir.path().join("logs"),
        };
        let plugins = LocalPluginManager::with_folders(actions.clone(), folders.clone());
        let history = Arc::new(LocalHistoryManager::open_in_memory().await.unwrap());
        let builtin = builtin(docs.clone(), actions.clone(), history);
        load_listed(&plugins, &folders.plugins, builtin, Vec::new())
            .await
            .unwrap();
        Self {
            dir,
            docs,
            actions,
            plugins: Arc::new(plugins),
        }
    }

    fn path(&self, path: &str) -> PathBuf {
        self.dir.path().join(path)
    }

    fn log(&self, plugin: &str) -> String {
        fs::read_to_string(self.path(&format!("logs/{plugin}.log"))).unwrap_or_default()
    }

    /// Load `probe-plugin` with these targets, as the plugin `name`.
    async fn probe(&self, name: &str, actions: &[&str], with: Value) {
        write_probe(&self.path(&format!("plugins/{name}")), name, actions);
        self.plugins
            .load_folder(Path::new(name), settings(with))
            .await
            .unwrap();
    }

    async fn exec(&self, action: &str, input: Value) -> Result<Value> {
        let (plugin, action) = action.split_once('/').unwrap();
        self.plugins.exec(plugin, action, input).await
    }

    /// What is in the plugins folder.
    fn installed(&self) -> Vec<String> {
        let Ok(entries) = fs::read_dir(self.path("plugins")) else {
            return Vec::new();
        };
        let mut names: Vec<_> = entries
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

/// The input that makes `run` run `plugin/action`.
fn run(action: &str, input: Value) -> Value {
    let (plugin, action) = action.split_once('/').unwrap();
    json!({"plugin": plugin, "action": action, "input": input})
}

#[track_caller]
fn assert_plugin_error(result: Result<Value>, text: &str) {
    match result {
        Err(Error::Plugin(message)) if message.contains(text) => {}
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn the_sample_plugin_greets_and_saves() {
    let app = App::new().await;
    write_hello(&app.path("plugins/hello"));
    let info = app
        .plugins
        .load_folder(
            Path::new("hello"),
            settings(json!({"allowed_actions": ["docs/create"]})),
        )
        .await
        .unwrap();
    assert_eq!(info.name, "hello");
    assert_eq!(info.metadata.version.as_deref(), Some("0.1.0"));
    assert!(info.not_granted.is_empty());
    let action = app.actions.get("hello", "greet").await.unwrap().unwrap();
    assert_eq!(action.spec.phrases[0], "say hello to Bob");

    let greeting = app.exec("hello/greet", json!({"name": "Chad"})).await;
    assert_eq!(greeting.unwrap(), "Hello, Chad!");
    assert!(app.log("hello").contains("info  greet: greeting Chad"));

    let name = app
        .exec("hello/save_greeting", json!({"name": "Bob"}))
        .await;
    let name = name.unwrap();
    let saved = app
        .docs
        .get("hello", Scope::Namespace, name.as_str().unwrap())
        .await;
    assert_eq!(saved.unwrap().unwrap().contents["text"], "Hello, Bob!");

    // Checked before the plugin sees it.
    let bad = app.exec("hello/greet", json!({"nme": "Chad"})).await;
    assert!(matches!(bad, Err(Error::Validation(_))), "{bad:?}");
}

#[tokio::test]
async fn a_plugin_gets_only_the_actions_it_is_granted() {
    let app = App::new().await;
    write_hello(&app.path("elsewhere"));
    // An absolute path this time.
    let info = app
        .plugins
        .load_folder(&app.path("elsewhere"), PluginSettings::default())
        .await
        .unwrap();
    assert_eq!(info.not_granted, ["docs/create".parse().unwrap()]);
    let refused = app
        .exec("hello/save_greeting", json!({"name": "Bob"}))
        .await;
    match refused {
        // The error passed through the plugin without gaining a second prefix.
        Err(Error::NotAllowed(message)) => assert!(message.starts_with("plugin `hello`")),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn config_comes_from_the_plugin_the_action_and_the_settings() {
    let app = App::new().await;
    let folder = app.path("plugins/probe");
    write_probe(&folder, "probe", &["config"]);
    write_json(
        &folder.join("plugin.json"),
        json!({"name": "probe", "config": {"a": "plugin", "b": "plugin", "c": "plugin"}}),
    );
    let mut actions: Value =
        serde_json::from_slice(&fs::read(folder.join("actions.json")).unwrap()).unwrap();
    actions[0]["config"] = json!({"b": "action", "c": "action"});
    write_json(&folder.join("actions.json"), actions);
    let with = settings(json!({"config": {"c": "settings"}}));
    app.plugins
        .load_folder(Path::new("probe"), with)
        .await
        .unwrap();
    assert_eq!(
        app.exec("probe/config", json!({})).await.unwrap(),
        json!({"a": "plugin", "b": "action", "c": "settings"})
    );
}

#[tokio::test]
async fn plugins_have_no_files_network_or_environment() {
    let app = App::new().await;
    app.probe("probe", &["file", "network", "environment"], json!({}))
        .await;
    assert_eq!(app.exec("probe/file", json!({})).await.unwrap(), false);
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = json!({"address": server.local_addr().unwrap().to_string()});
    assert_eq!(app.exec("probe/network", address).await.unwrap(), false);
    assert_eq!(app.exec("probe/environment", json!({})).await.unwrap(), 0);
}

#[tokio::test]
async fn misbehaving_plugins_fail_alone_and_are_logged() {
    let app = App::new().await;
    let targets = [
        "panic",
        "fill_memory",
        "not_json",
        "unknown_kind",
        "print",
        "count",
    ];
    app.probe("probe", &targets, json!({})).await;
    assert_plugin_error(app.exec("probe/panic", json!({})).await, "crashed");
    assert_plugin_error(app.exec("probe/fill_memory", json!({})).await, "crashed");
    assert_plugin_error(app.exec("probe/not_json", json!({})).await, "bad result");
    assert_plugin_error(
        app.exec("probe/unknown_kind", json!({})).await,
        "something odd",
    );
    app.exec("probe/print", json!({})).await.unwrap();
    assert_eq!(app.exec("probe/count", json!({})).await.unwrap(), 1);

    let log = app.log("probe");
    for expected in ["error panic: crashed", "on purpose", "stdout: printed"] {
        assert!(log.contains(expected), "no {expected:?} in {log}");
    }
}

#[tokio::test]
async fn memory_is_limited_as_the_settings_say() {
    let app = App::new().await;
    fs::create_dir(app.path("plugins")).unwrap();
    for name in ["default", "small", "large", "tiny"] {
        write_probe(&app.path(&format!("plugins/{name}")), name, &["use_memory"]);
    }
    write_json(
        &app.path("plugins/plugins.json"),
        json!({"plugins": [
            {"path": "default"},
            {"path": "small", "max_memory_mb": 32},
            {"path": "large", "max_memory_mb": 400},
            {"path": "tiny", "max_memory_mb": 1},
        ]}),
    );
    let app = App::start(app.dir).await;
    // The binary needs a little itself. The default is that of desktops.
    for (plugin, mb, fits) in [
        ("default", 240, true),
        ("default", 256, false),
        ("small", 20, true),
        ("small", 32, false),
        ("large", 300, true),
        ("large", 400, false),
        // Not even enough to start.
        ("tiny", 0, false),
    ] {
        let used = app
            .exec(&format!("{plugin}/use_memory"), json!({"mb": mb}))
            .await;
        if fits {
            assert_eq!(used.unwrap(), mb, "{plugin}");
            continue;
        }
        assert_plugin_error(used, "crashed");
    }
    let log = app.log("small");
    let expected = "error use_memory: refused more memory than its `max_memory_mb`, 32";
    assert!(log.contains(expected), "{log}");
}

#[tokio::test]
async fn an_endless_action_is_stopped_and_does_not_hold_up_others() {
    // On one thread, so this fails unless the action gives way.
    let app = App::new().await;
    app.probe("probe", &["spin", "count"], json!({"timeout_seconds": 1}))
        .await;
    let started = Instant::now();
    let others = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        app.exec("probe/count", json!({})).await.unwrap();
        started.elapsed()
    };
    let (stopped, others) = tokio::join!(app.exec("probe/spin", json!({})), others);
    assert_plugin_error(stopped, "1 seconds");
    assert!(others < Duration::from_millis(900), "{others:?}");
    assert!(app.log("probe").contains("error spin: stopped"));
}

#[tokio::test]
async fn ephemeral_actions_share_memory_and_others_get_their_own() {
    let app = App::new().await;
    let folder = app.path("plugins/probe");
    let names = [
        "count",
        "kept_count",
        "kept_again",
        "kept_elsewhere",
        "kept_panic",
        "kept_spin",
    ];
    write_probe(&folder, "probe", &names);
    let mut actions: Value =
        serde_json::from_slice(&fs::read(folder.join("actions.json")).unwrap()).unwrap();
    actions[2]["target"] = json!("count");
    actions[3]["target"] = json!("count");
    actions[3]["wasm"] = json!("copy.wasm");
    write_json(&folder.join("actions.json"), actions);
    fs::copy(probe_wasm(), folder.join("copy.wasm")).unwrap();
    let with = settings(json!({"timeout_seconds": 1}));
    app.plugins
        .load_folder(Path::new("probe"), with)
        .await
        .unwrap();

    for (action, expected) in [
        ("count", 1),
        ("kept_count", 1),
        ("kept_again", 2),
        ("count", 1),
        ("kept_count", 3),
        // From another binary, which has memory of its own.
        ("kept_elsewhere", 1),
        ("kept_elsewhere", 2),
        ("kept_again", 4),
    ] {
        let count = app.exec(&format!("probe/{action}"), json!({})).await;
        assert_eq!(count.unwrap(), expected, "{action}");
    }
    // The memory is lost when an action crashes or is stopped, and starts afresh.
    for failing in ["probe/kept_panic", "probe/kept_spin"] {
        app.exec(failing, json!({})).await.unwrap_err();
        assert_eq!(app.exec("probe/kept_count", json!({})).await.unwrap(), 1);
    }
}

#[tokio::test]
async fn a_plugin_runs_one_ephemeral_action_at_a_time() {
    let app = App::new().await;
    let allowed = json!({"allowed_actions": ["probe/*", "other/*"], "timeout_seconds": 1});
    let names = ["count", "kept_count", "kept_run", "kept_spin"];
    app.probe("probe", &names, allowed.clone()).await;
    app.probe("other", &["run", "kept_count"], allowed).await;

    // One cannot run another of its plugin, directly or through another plugin.
    let direct = app
        .exec("probe/kept_run", run("probe/kept_count", json!({})))
        .await;
    assert!(matches!(direct, Err(Error::Busy(_))), "{direct:?}");
    let around = run("other/run", run("probe/kept_count", json!({})));
    let around = app.exec("probe/kept_run", around).await;
    assert!(matches!(around, Err(Error::Busy(_))), "{around:?}");
    // It can run the plugin's other actions, and ephemeral ones of other plugins.
    for free in ["probe/count", "other/kept_count"] {
        let count = app.exec("probe/kept_run", run(free, json!({}))).await;
        assert_eq!(count.unwrap(), 1, "{free}");
    }

    // The same goes for anyone else while one runs.
    let meanwhile = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let kept = app.exec("probe/kept_count", json!({})).await;
        assert!(matches!(kept, Err(Error::Busy(_))), "{kept:?}");
        assert_eq!(app.exec("probe/count", json!({})).await.unwrap(), 1);
    };
    let (stopped, ()) = tokio::join!(app.exec("probe/kept_spin", json!({})), meanwhile);
    assert_plugin_error(stopped, "1 seconds");
    app.exec("probe/kept_count", json!({})).await.unwrap();
}

#[tokio::test]
async fn wasm_actions_that_loop_are_stopped() {
    let app = App::new().await;
    app.probe("probe", &["run"], json!({"allowed_actions": ["probe/*"]}))
        .await;
    let endless = (0..40).fold(json!({}), |input, _| run("probe/run", input));
    assert_plugin_error(app.exec("probe/run", endless).await, "actions deep");
}

#[tokio::test]
async fn a_dropped_manager_is_freed() {
    let app = App::new().await;
    app.probe("probe", &["kept_count"], json!({})).await;
    app.exec("probe/kept_count", json!({})).await.unwrap();
    // The managers are held by the app and by the loaded `actions` plugin.
    let App {
        actions, plugins, ..
    } = app;
    let weak = Arc::downgrade(&actions);
    drop((plugins, actions));
    assert!(
        weak.upgrade().is_none(),
        "a kept instance holds the manager"
    );
}

#[tokio::test]
async fn broken_folders_are_refused() {
    let app = App::new().await;
    let folder = app.path("plugins/probe");
    let outside = app.path("plugins/outside.wasm");
    fs::create_dir_all(app.path("plugins")).unwrap();
    fs::copy(probe_wasm(), &outside).unwrap();
    let load = || {
        app.plugins
            .load_folder(Path::new("probe"), PluginSettings::default())
    };

    assert!(matches!(load().await, Err(Error::NotFound(_))));
    let action = |wasm: &str| {
        json!([{"name": "a", "wasm": wasm, "target": "count", "description": "d",
                "input_schema": {"type": "object"}, "output_schema": {}}])
    };
    let outside = outside.to_str().unwrap().to_owned();
    for (file, contents, problem) in [
        ("plugin.json", json!({"name": "a b"}), "a b"),
        ("plugin.json", json!({"name": "probe", "typo": 1}), "typo"),
        ("actions.json", action("missing.wasm"), "cannot be opened"),
        ("actions.json", action("../outside.wasm"), "not inside"),
        ("actions.json", action(&outside), "not inside"),
        ("actions.json", action("plugin.json"), "not a plugin"),
        ("actions.json", json!([{"name": "a"}]), "actions.json"),
    ] {
        write_probe(&folder, "probe", &["count"]);
        write_json(&folder.join(file), contents);
        let error = load().await.unwrap_err().to_string();
        assert!(error.contains(problem), "{problem:?} not in {error:?}");
    }
    for file in ["plugin.json", "metadata.json", "actions.json", "code.wasm"] {
        write_probe(&folder, "probe", &["count"]);
        fs::remove_file(folder.join(file)).unwrap();
        let error = load().await.unwrap_err().to_string();
        assert!(error.contains(file), "{error}");
    }
    assert_eq!(app.plugins.list().await.unwrap(), ["actions", "docs", "history"]);

    write_probe(&folder, "probe", &["count"]);
    load().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn links_that_leave_the_folder_are_refused() {
    let app = App::new().await;
    let folder = app.path("plugins/probe");
    write_probe(&folder, "probe", &["count"]);
    fs::remove_file(folder.join("code.wasm")).unwrap();
    std::os::unix::fs::symlink(probe_wasm(), folder.join("code.wasm")).unwrap();
    let loaded = app
        .plugins
        .load_folder(&folder, PluginSettings::default())
        .await;
    assert!(loaded.unwrap_err().to_string().contains("not inside"));
    let installed = app
        .plugins
        .install(&folder, PluginSettings::default())
        .await;
    assert!(installed.unwrap_err().to_string().contains("is a link"));
}

#[tokio::test]
async fn an_installed_plugin_loads_now_and_on_the_next_start() {
    for from in ["folder", "flat.zip", "nested.zip"] {
        let app = App::new().await;
        write_hello(&app.path("folder"));
        zip_folder(&app.path("folder"), "", &app.path("flat.zip"));
        zip_folder(&app.path("folder"), "hello-0.1/", &app.path("nested.zip"));
        fs::create_dir(app.path("plugins")).unwrap();
        write_json(
            &app.path("plugins/plugins.json"),
            json!({"plugins": [{"odd": 1}]}),
        );

        let with = settings(json!({"config": {"greeting": "Hi"}, "timeout_seconds": 9, "max_memory_mb": 48}));
        let info = app.plugins.install(&app.path(from), with).await.unwrap();
        assert_eq!(info.not_granted.len(), 1);
        assert_eq!(app.installed(), ["hello", "plugins.json"], "{from}");
        let greeting = app.exec("hello/greet", json!({"name": "Bob"})).await;
        assert_eq!(greeting.unwrap(), "Hi, Bob!");

        let list = fs::read(app.path("plugins/plugins.json")).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&list).unwrap(),
            json!({"plugins": [
                {"odd": 1},
                {"path": "hello", "allowed_actions": [], "config": {"greeting": "Hi"}, "timeout_seconds": 9, "max_memory_mb": 48}
            ]})
        );
        let again = app
            .plugins
            .install(&app.path(from), PluginSettings::default())
            .await;
        assert!(matches!(again, Err(Error::AlreadyExists(_))), "{again:?}");

        let app = App::start(app.dir).await;
        let greeting = app.exec("hello/greet", json!({"name": "Bob"})).await;
        assert_eq!(greeting.unwrap(), "Hi, Bob!");
        // Refused even when it is installed but not loaded.
        let App { dir, .. } = app;
        fs::remove_file(dir.path().join("plugins/plugins.json")).unwrap();
        let app = App::start(dir).await;
        let again = app
            .plugins
            .install(&app.path(from), PluginSettings::default())
            .await;
        assert!(matches!(again, Err(Error::AlreadyExists(_))), "{again:?}");
        assert_eq!(app.installed(), ["hello"]);
    }
}

#[tokio::test]
async fn a_failed_install_leaves_nothing_behind() {
    let app = App::new().await;
    let source = app.path("source");
    let install = |from: PathBuf| {
        let plugins = app.plugins.clone();
        async move { plugins.install(&from, PluginSettings::default()).await }
    };

    write_probe(&source, "probe", &["count"]);
    fs::remove_file(source.join("code.wasm")).unwrap();
    install(source.clone()).await.unwrap_err();

    // Fails last, when the action is registered.
    write_probe(&source, "probe", &["count", "count"]);
    install(source.clone()).await.unwrap_err();

    write_probe(&source, "docs", &["count"]);
    let taken = install(source.clone()).await;
    assert!(matches!(taken, Err(Error::AlreadyExists(_))), "{taken:?}");

    fs::write(app.path("not.zip"), "text").unwrap();
    install(app.path("not.zip")).await.unwrap_err();
    install(app.path("missing.zip")).await.unwrap_err();
    // It contains the plugins folder.
    write_probe(app.dir.path(), "probe", &["count"]);
    let inside = install(app.dir.path().to_owned()).await;
    assert!(inside
        .unwrap_err()
        .to_string()
        .contains("contains the plugins"));
    assert!(app.installed().is_empty(), "{:?}", app.installed());

    // An unreadable list is not overwritten.
    fs::write(app.path("plugins/plugins.json"), "not json").unwrap();
    write_probe(&source, "probe", &["count"]);
    install(source.clone()).await.unwrap_err();
    assert_eq!(app.installed(), ["plugins.json"]);
    let list = fs::read_to_string(app.path("plugins/plugins.json")).unwrap();
    assert_eq!(list, "not json");
}

/// A plugin compiled into the app.
struct Vault;

#[async_trait]
impl Plugin for Vault {
    fn get_config(&self) -> PluginConfig {
        PluginConfig {
            name: "vault".into(),
            actions: Vec::new(),
        }
    }

    async fn exec(&self, _: &ExecContext, _: &str, _: Value) -> Result<Value> {
        unreachable!()
    }
}

#[tokio::test]
async fn a_plugin_cannot_pose_as_one_compiled_into_the_app() {
    let dir = tempfile::tempdir().unwrap();
    // The one it imitates is not listed, so it is not loaded.
    write_probe(&dir.path().join("plugins/listed"), "vault", &["count"]);
    write_json(
        &dir.path().join("plugins/plugins.json"),
        json!({"plugins": [{"path": "listed"}]}),
    );
    #[cfg_attr(
        not(any(feature = "llm", feature = "transcription")),
        allow(unused_mut)
    )]
    let mut config = ManagerConfig::new(dir.path());
    #[cfg(feature = "llm")]
    {
        config.llm = None;
    }
    #[cfg(feature = "transcription")]
    {
        config.transcription = None;
    }
    let manager = LocalManager::start_with(config, |_| vec![Arc::new(Vault)])
        .await
        .unwrap();
    let plugins = manager.plugins();
    assert_eq!(plugins.list().await.unwrap(), ["actions", "docs", "history"]);

    let source = dir.path().join("source");
    for name in ["vault", "Vault"] {
        write_probe(&source, name, &["count"]);
        let refused = plugins.install(&source, PluginSettings::default()).await;
        assert!(matches!(refused, Err(Error::AlreadyExists(_))), "{refused:?}");
    }
}

#[tokio::test]
async fn a_zip_cannot_write_outside_its_folder() {
    let app = App::new().await;
    write_hello(&app.path("folder"));
    zip_folder(&app.path("folder"), "../../escaped/", &app.path("bad.zip"));
    let result = app
        .plugins
        .install(&app.path("bad.zip"), PluginSettings::default())
        .await;
    assert!(result.unwrap_err().to_string().contains("leads out"));
    assert!(!app.path("escaped").exists());
    assert!(app.installed().is_empty());
}

#[tokio::test]
async fn read_only_is_believed_only_of_trusted_plugins() {
    let app = App::new().await;
    for (name, trusted) in [("careful", false), ("trusted", true)] {
        let folder = app.dir.path().join("plugins").join(name);
        write_probe(&folder, name, &["echo"]);
        let actions = fs::read_to_string(folder.join("actions.json")).unwrap();
        let mut actions: Value = serde_json::from_str(&actions).unwrap();
        actions[0]["read_only"] = json!(true);
        write_json(&folder.join("actions.json"), actions);
        let settings = settings(json!({"trust_read_only": trusted}));
        app.plugins.load_folder(Path::new(name), settings).await.unwrap();
        let action = app.actions.get(name, "echo").await.unwrap().unwrap();
        assert_eq!(action.spec.read_only, trusted, "{name}");
    }
}

#[tokio::test]
async fn what_the_assistant_may_use_is_saved_and_kept_by_an_install() {
    let app = App::new().await;
    let plugins_dir = app.dir.path().join("plugins");
    let mut assistant = app.plugins.assistant().await.unwrap();
    assert_eq!(assistant, AssistantSettings::default());
    assistant.allowed_actions.allow("hello/*".parse().unwrap());
    app.plugins.set_assistant(assistant.clone()).await.unwrap();
    let source = app.dir.path().join("source");
    write_hello(&source);
    app.plugins.install(&source, PluginSettings::default()).await.unwrap();
    assert_eq!(assistant_settings(&plugins_dir), assistant);

    // Nothing is allowed if the file is wrong.
    write_json(
        &plugins_dir.join("plugins.json"),
        json!({"plugins": [], "assistant": {"allowed_actions": ["docs"]}}),
    );
    assert_eq!(assistant_settings(&plugins_dir), AssistantSettings::nothing());
}
