//! Running WASM plugins.

use std::collections::HashMap;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use serde_json::Value;
use tokio::sync::{Mutex, MutexGuard};
use wasmtime::component::{Component, HasSelf, Linker, ResourceTable};
use wasmtime::{Config, Engine, ResourceLimiter, Store};
use wasmtime_wasi::cli::{IsTerminal, StdoutStream};
use wasmtime_wasi::p2::{OutputStream, Pollable, StreamResult};
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};

use self::bindings::action_x::plugin::{host, types};
use super::folder::PluginFolder;
use super::log::PluginLog;
use crate::plugins::{
    ExecContext, Plugin, PluginAction, PluginConfig, DEFAULT_MAX_MEMORY_MB,
};
use crate::{Error, Result};

mod bindings {
    wasmtime::component::bindgen!({
        path: "../../wit",
        world: "plugin",
        imports: { default: async },
        exports: { default: async },
    });
}

/// How often running code hands control back, so that it can be stopped and
/// others get a turn.
const TICK: Duration = Duration::from_millis(10);

/// What all WASM plugins share.
pub struct Runtime {
    engine: Engine,
    linker: Linker<State>,
}

impl Runtime {
    pub fn new() -> Result<Self> {
        let start = || -> wasmtime::Result<Self> {
            let mut config = Config::new();
            config.epoch_interruption(true);
            let engine = Engine::new(&config)?;
            let mut linker = Linker::new(&engine);
            // The standard library of most languages needs WASI. What it gives
            // access to depends on the `WasiCtx`: see `State::new`.
            wasmtime_wasi::p2::add_to_linker_async(&mut linker)?;
            bindings::Plugin::add_to_linker::<_, HasSelf<State>>(&mut linker, |state| state)?;
            Ok(Self { engine, linker })
        };
        let runtime = start().map_err(|e| Error::Plugin(format!("cannot start WASM: {e:#}")))?;

        let engine = runtime.engine.weak();
        std::thread::Builder::new()
            .name("wasm-ticks".into())
            .spawn(move || {
                while let Some(engine) = engine.upgrade() {
                    engine.increment_epoch();
                    drop(engine);
                    std::thread::sleep(TICK);
                }
            })?;
        Ok(runtime)
    }

    fn compile(&self, path: &Path) -> Result<bindings::PluginPre<State>> {
        let compile = || -> wasmtime::Result<_> {
            let component = Component::new(&self.engine, std::fs::read(path)?)?;
            bindings::PluginPre::new(self.linker.instantiate_pre(&component)?)
        };
        compile().map_err(|e| Error::Plugin(format!("{} is not a plugin: {e:#}", path.display())))
    }
}

/// A plugin whose actions are in WASM binaries.
pub struct WasmPlugin {
    engine: Engine,
    config: PluginConfig,
    log: Arc<PluginLog>,
    /// For each instance, in bytes.
    max_memory: u64,
    /// By name.
    actions: HashMap<String, Target>,
    /// By path.
    binaries: HashMap<PathBuf, bindings::PluginPre<State>>,
    /// The instances that ephemeral actions share, one for each binary they have
    /// used, by path. Locked while an ephemeral action runs.
    kept: Mutex<HashMap<PathBuf, Instance>>,
}

struct Target {
    wasm: PathBuf,
    target: String,
    ephemeral: bool,
}

struct Instance {
    store: Store<State>,
    plugin: bindings::Plugin,
}

impl WasmPlugin {
    /// Compile the code of a plugin. This takes a while and blocks the thread.
    pub fn compile(runtime: &Runtime, folder: &PluginFolder, logs: &Path) -> Result<Self> {
        let mut binaries = HashMap::new();
        for action in &folder.actions {
            if !binaries.contains_key(&action.wasm) {
                binaries.insert(action.wasm.clone(), runtime.compile(&action.wasm)?);
            }
        }
        let target = |action: &super::folder::FolderAction| {
            let target = Target {
                wasm: action.wasm.clone(),
                target: action.target.clone(),
                ephemeral: action.ephemeral,
            };
            (action.action.name.clone(), target)
        };
        let actions: Vec<PluginAction> = folder.actions.iter().map(|a| a.action.clone()).collect();
        Ok(Self {
            engine: runtime.engine.clone(),
            config: PluginConfig {
                name: folder.name.clone(),
                actions,
            },
            log: Arc::new(PluginLog::new(logs.into(), &folder.name)),
            max_memory: DEFAULT_MAX_MEMORY_MB.get() << 20,
            actions: folder.actions.iter().map(target).collect(),
            binaries,
            kept: Mutex::default(),
        })
    }

    /// Change the most memory that each instance may use.
    pub fn limit_memory(&mut self, mb: NonZeroU64) {
        self.max_memory = mb.get().saturating_mul(1 << 20);
    }

    /// `binary` is a key of `binaries`.
    async fn instantiate(&self, binary: &Path) -> wasmtime::Result<Instance> {
        let mut store = Store::new(&self.engine, State::new(self.log.clone(), self.max_memory));
        store.limiter(|state| state);
        store.epoch_deadline_async_yield_and_update(1);
        store.set_epoch_deadline(1);
        let plugin = self.binaries[binary].instantiate_async(&mut store).await?;
        Ok(Instance { store, plugin })
    }

    /// Run `target`, on the kept instance if it is ephemeral. It is kept again only
    /// if this finishes: after a crash its memory cannot be trusted, and if this
    /// is stopped halfway it cannot be used.
    async fn call(
        &self,
        kept: Option<&mut HashMap<PathBuf, Instance>>,
        call: Call,
        target: &Target,
        input: &types::Json,
    ) -> wasmtime::Result<Result<String, types::Error>> {
        let Some(kept) = kept else {
            let mut instance = self.instantiate(&target.wasm).await?;
            return instance.exec(call, &target.target, input).await;
        };
        let mut instance = match kept.remove(&target.wasm) {
            Some(instance) => instance,
            None => self.instantiate(&target.wasm).await?,
        };
        let output = instance.exec(call, &target.target, input).await?;
        kept.insert(target.wasm.clone(), instance);
        Ok(output)
    }
}

impl Instance {
    async fn exec(
        &mut self,
        call: Call,
        target: &str,
        input: &types::Json,
    ) -> wasmtime::Result<Result<String, types::Error>> {
        self.store.data_mut().call = Some(call);
        self.store.set_epoch_deadline(1);
        let guest = self.plugin.action_x_plugin_guest();
        let output = guest.call_exec(&mut self.store, target, input).await;
        // Let go of the context, which leads back to the plugin manager: a kept
        // instance would keep the two alive forever.
        self.store.data_mut().call = None;
        output
    }
}

impl WasmPlugin {
    /// Do not believe the plugin about which of its actions are read-only: count none of
    /// them as such, so that the assistant asks the user before running any.
    pub fn distrust_read_only(&mut self) {
        for action in &mut self.config.actions {
            action.spec.read_only = false;
        }
    }
}

#[async_trait]
impl Plugin for WasmPlugin {
    fn get_config(&self) -> PluginConfig {
        self.config.clone()
    }

    async fn exec(&self, ctx: &ExecContext, action: &str, input: Value) -> Result<Value> {
        let name = format!("{}/{action}", self.config.name);
        let target = self
            .actions
            .get(action)
            .ok_or_else(|| Error::NotFound(format!("action `{name}`")))?;
        let mut kept: Option<MutexGuard<_>> = None;
        if target.ephemeral {
            kept = Some(self.kept.try_lock().map_err(|_| {
                Error::Busy(format!(
                    "plugin `{}` is already running an ephemeral action",
                    self.config.name
                ))
            })?);
        }

        let mut unfinished = LogIfStopped {
            log: &self.log,
            action: Some(action),
        };
        let call = Call {
            ctx: ctx.clone(),
            action: action.to_owned(),
        };
        let result = self
            .call(kept.as_deref_mut(), call, target, &input.to_string())
            .await;
        unfinished.action = None;

        let output = result
            .map_err(|e| {
                self.log.write("error", action, &format!("crashed: {e:?}"));
                Error::Plugin(format!("`{name}` crashed: {}", e.root_cause()))
            })?
            .map_err(app_error)?;
        serde_json::from_str(&output)
            .map_err(|e| Error::Plugin(format!("bad result from `{name}`: {e}")))
    }
}

/// Logs that an action was stopped, unless cleared first. A call that takes too
/// long is dropped, and no code after it runs.
struct LogIfStopped<'a> {
    log: &'a PluginLog,
    action: Option<&'a str>,
}

impl Drop for LogIfStopped<'_> {
    fn drop(&mut self) {
        if let Some(action) = self.action {
            let message = "stopped before it finished, likely for taking too long";
            self.log.write("error", action, message);
        }
    }
}

/// The host's side of an instance.
struct State {
    /// `None` while no action is running.
    call: Option<Call>,
    log: Arc<PluginLog>,
    memory: Memory,
    wasi: WasiCtx,
    resources: ResourceTable,
}

struct Call {
    ctx: ExecContext,
    action: String,
}

impl State {
    fn new(log: Arc<PluginLog>, max_memory: u64) -> Self {
        // No files, network, environment or arguments: WASI gives none unless told
        // to. What the plugin prints goes to its log.
        let wasi = WasiCtx::builder()
            .stdout(Printed {
                log: log.clone(),
                stream: "stdout",
            })
            .stderr(Printed {
                log: log.clone(),
                stream: "stderr",
            })
            .build();
        Self {
            call: None,
            log,
            memory: Memory {
                used: 0,
                max: max_memory,
            },
            wasi,
            resources: ResourceTable::new(),
        }
    }

    /// The running action, for the log.
    fn action(&self) -> &str {
        self.call.as_ref().map_or("(starting)", |call| &call.action)
    }
}

impl WasiView for State {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.resources,
        }
    }
}

impl types::Host for State {}

impl host::Host for State {
    async fn exec(
        &mut self,
        plugin: String,
        action: String,
        input: String,
    ) -> Result<String, types::Error> {
        // Code that runs as the binary is instantiated has no call to act for.
        let Some(call) = &self.call else {
            return Err(guest_error(Error::NotAllowed(
                "no action is running".into(),
            )));
        };
        let result = match serde_json::from_str(&input) {
            Ok(input) => call.ctx.exec(&plugin, &action, input).await,
            Err(e) => Err(Error::InvalidArgument(format!("input is not JSON: {e}"))),
        };
        result.map(|output| output.to_string()).map_err(guest_error)
    }

    async fn get_config(&mut self) -> String {
        match &self.call {
            Some(call) => call.ctx.config().to_string(),
            None => "{}".into(),
        }
    }

    async fn log(&mut self, level: host::Level, message: String) {
        let level = match level {
            host::Level::Trace => "trace",
            host::Level::Debug => "debug",
            host::Level::Info => "info",
            host::Level::Warn => "warn",
            host::Level::Error => "error",
        };
        self.log.write(level, self.action(), &message);
    }
}

fn guest_error(error: Error) -> types::Error {
    types::Error {
        kind: error.kind().into(),
        message: error.to_string(),
    }
}

/// The error a plugin returned, which may be one it got from the host.
fn app_error(error: types::Error) -> Error {
    let kind: fn(String) -> Error = match error.kind.as_str() {
        "not_found" => Error::NotFound,
        "already_exists" => Error::AlreadyExists,
        "invalid_argument" => Error::InvalidArgument,
        "validation" => |message| Error::Validation(vec![message]),
        "not_allowed" | "host_not_allowed" => Error::NotAllowed,
        "busy" => Error::Busy,
        "http" => Error::Http,
        "secrets" => Error::Secrets,
        "unavailable" => Error::Unavailable,
        _ => Error::Plugin,
    };
    // One that came from the host starts with its kind already.
    let prefix = kind(String::new()).to_string();
    let message = error.message.strip_prefix(&prefix);
    kind(message.unwrap_or(&error.message).to_owned())
}

/// The memory of an instance, its tables included, in bytes.
struct Memory {
    used: u64,
    max: u64,
}

impl State {
    fn grow(&mut self, bytes: usize) -> bool {
        let used = self.memory.used.saturating_add(bytes as u64);
        let fits = used <= self.memory.max;
        if fits {
            self.memory.used = used;
        } else {
            // Most plugins crash without saying why when they get no more.
            let max = self.memory.max >> 20;
            let message = format!("refused more memory than its `max_memory_mb`, {max}");
            self.log.write("error", self.action(), &message);
        }
        fits
    }
}

impl ResourceLimiter for State {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        Ok(self.grow(desired.saturating_sub(current)))
    }

    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        let entries = desired.saturating_sub(current);
        Ok(self.grow(entries.saturating_mul(size_of::<usize>())))
    }
}

/// Sends what a plugin prints to its log.
#[derive(Clone)]
struct Printed {
    log: Arc<PluginLog>,
    stream: &'static str,
}

impl IsTerminal for Printed {
    fn is_terminal(&self) -> bool {
        false
    }
}

impl StdoutStream for Printed {
    /// Only for newer versions of WASI than the one plugins are given.
    fn async_stream(&self) -> Box<dyn tokio::io::AsyncWrite + Send + Sync> {
        Box::new(tokio::io::sink())
    }

    fn p2_stream(&self) -> Box<dyn OutputStream> {
        Box::new(self.clone())
    }
}

#[async_trait]
impl Pollable for Printed {
    async fn ready(&mut self) {}
}

impl OutputStream for Printed {
    fn write(&mut self, bytes: Bytes) -> StreamResult<()> {
        let text = String::from_utf8_lossy(&bytes);
        if !text.trim().is_empty() {
            self.log.write("print", self.stream, &text);
        }
        Ok(())
    }

    fn flush(&mut self) -> StreamResult<()> {
        Ok(())
    }

    fn check_write(&mut self) -> StreamResult<usize> {
        Ok(64 << 10)
    }
}
