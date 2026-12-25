//! WASM plugins, run for real: the sample `plugins/hello`, and `probe-plugin`,
//! which tries out what plugins can and cannot do. Building them needs
//! `rustup target add wasm32-wasip2`.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use app_core::plugins::{builtin, load_listed, PluginFolders};
use app_core::{
    ActionManager, DocManager, Error, LocalActionManager, LocalDocManager, LocalPluginManager,
    PluginManager, PluginSettings, Result, Scope,
};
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
/// these targets.
fn write_probe(folder: &Path, name: &str, ephemeral: bool, targets: &[&str]) {
    fs::create_dir_all(folder).unwrap();
    let action = |target: &&str| {
        json!({
            "name": target, "wasm": "code.wasm", "target": target, "description": "Try it",
            "input_schema": {"type": "object"}, "output_schema": {}
        })
    };
    let actions: Vec<_> = targets.iter().map(action).collect();
    write_json(
        &folder.join("plugin.json"),
        json!({"name": name, "ephemeral": ephemeral}),
    );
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
        let builtin = builtin(docs.clone(), actions.clone());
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
    async fn probe(&self, name: &str, ephemeral: bool, targets: &[&str], with: Value) {
        write_probe(
            &self.path(&format!("plugins/{name}")),
            name,
            ephemeral,
            targets,
        );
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
    write_probe(&folder, "probe", false, &["config"]);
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
    app.probe(
        "probe",
        false,
        &["file", "network", "environment"],
        json!({}),
    )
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
    app.probe("probe", false, &targets, json!({})).await;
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
async fn an_endless_action_is_stopped_and_does_not_hold_up_others() {
    // On one thread, so this fails unless the action gives way.
    let app = App::new().await;
    app.probe(
        "probe",
        false,
        &["spin", "count"],
        json!({"timeout_seconds": 1}),
    )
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
async fn only_ephemeral_plugins_keep_their_memory() {
    let app = App::new().await;
    app.probe("fresh", false, &["count"], json!({})).await;
    app.probe(
        "kept",
        true,
        &["count", "panic", "spin"],
        json!({"timeout_seconds": 1}),
    )
    .await;
    for expected in 1..=3 {
        assert_eq!(app.exec("fresh/count", json!({})).await.unwrap(), 1);
        assert_eq!(app.exec("kept/count", json!({})).await.unwrap(), expected);
    }
    // Its memory is lost when it crashes or is stopped, and it can be used again.
    app.exec("kept/panic", json!({})).await.unwrap_err();
    assert_eq!(app.exec("kept/count", json!({})).await.unwrap(), 1);
    app.exec("kept/spin", json!({})).await.unwrap_err();
    assert_eq!(app.exec("kept/count", json!({})).await.unwrap(), 1);
}

#[tokio::test]
async fn an_ephemeral_plugin_takes_one_call_at_a_time() {
    let app = App::new().await;
    let allowed = json!({"allowed_actions": ["kept/*", "other/*"], "timeout_seconds": 1});
    app.probe("kept", true, &["count", "run", "spin"], allowed.clone())
        .await;
    app.probe("other", false, &["run", "count"], allowed).await;

    // It cannot call itself, directly or through another plugin.
    let itself = app.exec("kept/run", run("kept/count", json!({}))).await;
    assert!(matches!(itself, Err(Error::Busy(_))), "{itself:?}");
    let around = run("other/run", run("kept/count", json!({})));
    let around = app.exec("kept/run", around).await;
    assert!(matches!(around, Err(Error::Busy(_))), "{around:?}");
    // Others it can.
    let other = app.exec("kept/run", run("other/count", json!({}))).await;
    assert_eq!(other.unwrap(), 1);

    // Nor can anyone else while it runs.
    let meanwhile = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        app.exec("kept/count", json!({})).await
    };
    let (_, meanwhile) = tokio::join!(app.exec("kept/spin", json!({})), meanwhile);
    assert!(matches!(meanwhile, Err(Error::Busy(_))), "{meanwhile:?}");
    app.exec("kept/count", json!({})).await.unwrap();
}

#[tokio::test]
async fn wasm_actions_that_loop_are_stopped() {
    let app = App::new().await;
    app.probe(
        "probe",
        false,
        &["run"],
        json!({"allowed_actions": ["probe/*"]}),
    )
    .await;
    let endless = (0..40).fold(json!({}), |input, _| run("probe/run", input));
    assert_plugin_error(app.exec("probe/run", endless).await, "actions deep");
}

#[tokio::test]
async fn a_dropped_manager_is_freed() {
    let app = App::new().await;
    app.probe("kept", true, &["count"], json!({})).await;
    app.exec("kept/count", json!({})).await.unwrap();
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
        write_probe(&folder, "probe", false, &["count"]);
        write_json(&folder.join(file), contents);
        let error = load().await.unwrap_err().to_string();
        assert!(error.contains(problem), "{problem:?} not in {error:?}");
    }
    for file in ["plugin.json", "metadata.json", "actions.json", "code.wasm"] {
        write_probe(&folder, "probe", false, &["count"]);
        fs::remove_file(folder.join(file)).unwrap();
        let error = load().await.unwrap_err().to_string();
        assert!(error.contains(file), "{error}");
    }
    assert_eq!(app.plugins.list().await.unwrap(), ["actions", "docs"]);

    write_probe(&folder, "probe", false, &["count"]);
    load().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn links_that_leave_the_folder_are_refused() {
    let app = App::new().await;
    let folder = app.path("plugins/probe");
    write_probe(&folder, "probe", false, &["count"]);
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

        let with = settings(json!({"config": {"greeting": "Hi"}, "timeout_seconds": 9}));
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
                {"path": "hello", "allowed_actions": [], "config": {"greeting": "Hi"}, "timeout_seconds": 9}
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

    write_probe(&source, "probe", false, &["count"]);
    fs::remove_file(source.join("code.wasm")).unwrap();
    install(source.clone()).await.unwrap_err();

    // Fails last, when the action is registered.
    write_probe(&source, "probe", false, &["count", "count"]);
    install(source.clone()).await.unwrap_err();

    write_probe(&source, "docs", false, &["count"]);
    let taken = install(source.clone()).await;
    assert!(matches!(taken, Err(Error::AlreadyExists(_))), "{taken:?}");

    fs::write(app.path("not.zip"), "text").unwrap();
    install(app.path("not.zip")).await.unwrap_err();
    install(app.path("missing.zip")).await.unwrap_err();
    // It contains the plugins folder.
    write_probe(app.dir.path(), "probe", false, &["count"]);
    let inside = install(app.dir.path().to_owned()).await;
    assert!(inside
        .unwrap_err()
        .to_string()
        .contains("contains the plugins"));
    assert!(app.installed().is_empty(), "{:?}", app.installed());

    // An unreadable list is not overwritten.
    fs::write(app.path("plugins/plugins.json"), "not json").unwrap();
    write_probe(&source, "probe", false, &["count"]);
    install(source.clone()).await.unwrap_err();
    assert_eq!(app.installed(), ["plugins.json"]);
    let list = fs::read_to_string(app.path("plugins/plugins.json")).unwrap();
    assert_eq!(list, "not json");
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
