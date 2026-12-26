# action-x

Turns spoken or written text into commands and runs them, on Android and
desktop (Tauri 2), using local models for transcription and tooling. Planned
integrations include Facebook, Gmail, Reddit and LiveJournal.

What exists so far is the base: a namespaced document store with search
(DocManager), a registry of actions (ActionManager), plugins that implement
actions (PluginManager), a local LLM (llama.cpp) and speech-to-text
(sherpa-onnx + SenseVoice). Plugins are written in Rust and compiled in, or in
WASM and installed. Choosing actions from commands comes later.

The project started as a copy of
[template-app](https://github.com/praeus/template-app).

## Layout

```
crates/acx-surface/   the service surface: Manager, DocManager, ActionManager,
                      PluginManager, LLMManager, TranscriptionManager traits, their types and Error
                      (no native deps; share this with UIs, clients, other crates)
crates/acx-core/      local implementations (no Tauri dependency); re-exports the surface
  src/manager.rs      LocalManager + ManagerConfig
  src/docs/           LocalDocManager (libSQL), field paths
  src/actions/        LocalActionManager (in-memory libSQL)
  src/plugins/        LocalPluginManager, and the built-in DocPlugin and
                      ActionPlugin; wasm/ loads, runs and installs WASM plugins
  src/config.rs       config.json
  src/llm/            LocalLLMManager (llama.cpp)
  src/transcription/  LocalTranscriptionManager (sherpa-onnx)
  src/models.rs       model download
  tests/              docs, actions, plugins, wasm, llm, transcription and
                      manager tests
wit/plugin.wit        the interfaces between the app and WASM plugins
plugins/hello/        a sample WASM plugin
crates/acx-*/         the others are plugins, a crate each (see "Plugin crates")
crates/acx-testing/   runs a plugin as the app would, for the tests of those crates
src-tauri/            the Tauri app: starts LocalManager, exposes it as commands
  gen/android/        generated Android project (`tauri android init`)
ui/                   placeholder frontend (static HTML)
```

## Services

The traits live in `acx-surface`, which depends only on serde, futures,
async-trait, thiserror and hound, so code outside the core (a UI crate, a
remote client, another service) can use them without pulling in libSQL,
llama.cpp or onnxruntime. `acx-core` implements them and re-exports the whole
surface, so `acx_core::DocManager` and `acx_surface::DocManager` are the same
trait.

Everything is reached through `Manager`, whose sub-managers are trait objects:
`docs()` → `DocManager`, `actions()` → `ActionManager`, `plugins()` →
`PluginManager`, `llm()` → `LLMManager`, `transcription()` →
`TranscriptionManager`. All methods are async (tokio). `LocalManager` runs
them in-process; `LocalManager::from_parts` accepts any implementations, so a
client for a remote service can replace a local one later.

### DocManager

Two tables: `schema` (named JSON Schemas) and `document` (`namespace`, `name`,
optional `schema`, JSON `contents`, timestamps). A document with a schema is
validated on every write, and a write that fails validation changes nothing.

**Namespaces** segment which documents a caller sees. Every document lives in
one namespace, and the same name can be used in several. Documents shared by all
callers live in the reserved `global` namespace.

Document operations take the caller's namespace, which may not be `global`, and
a scope that says where to act:

- Operations on one document take a `Scope`: `namespace` or `global`. There is
  no fallback from one to the other.
- `list` and `search` take a `ListScope` in their `ListQuery`: `namespace`,
  `global` or `both` (the default). With `both`, a name used in both places
  gives two results.

The namespace is trusted: DocManager does not check who is calling. The UI may
use any namespace. Actions of plugins reach only documents in their own namespace or
the global one: see PluginManager.

Namespaces and names may contain only ASCII letters, digits, hyphens and
underscores, and are case-sensitive. Schemas are shared by all namespaces.

| | |
|---|---|
| Schemas | `put_schema`, `get_schema`, `delete_schema`, `list_schemas`, `validate`, `verify` (re-check a stored document) |
| Contents | `create`, `create_in` (generated name), `get`, `get_contents`, `set_contents`, `exists`, `delete` |
| Fields | `get_field`, `set_field` (creates missing objects; `-` appends to arrays), `remove_field` |
| Upsert | `merge_upsert`: create, or apply a JSON Merge Patch (RFC 7396) |
| Queries | `list` and `search`, both with a namespace and a `ListQuery`: scope, schema, field filters (`eq`, `ne`, `lt`, `lte`, `gt`, `gte`, `contains`, `starts_with`, `exists`), multi-key sort, offset/limit paging with a total count |

Field paths are JSON Pointers (`/address/city`, `/tags/0`) or the dotted
shorthand (`address.city`). `search` uses an FTS5 index over every string in
the document, kept in sync by triggers; all words must match, the last as a
prefix, results ranked by bm25 with a highlighted snippet.

Read-modify-write methods run in an immediate transaction on a single
connection, so concurrent `set_field`/`merge_upsert` calls never lose updates.

### ActionManager

Actions are functions with described parameters. ActionManager holds what is
known about them; PluginManager runs them. An action has:

- a **namespace** and **name**, with the same naming rules as documents; the
  namespace may not be `global`
- a **description** and sample **phrases** that ask for it
- an **input schema**, a JSON Schema of type `object`, and an optional **output
  schema**
- an optional **created date** (`created_at`, Unix milliseconds), given by
  whoever supplies the action; it can be sorted by, and actions without one come
  last
- a **config**, a JSON object internal to the action, which only `get_config`
  returns

The schemas belong to the action and are not in the `schema` table. They must
be self-contained: a `$ref` can only point inside the same schema.

| | |
|---|---|
| Registering | `add` (one or more actions, all or none) |
| Schemas and metadata | `get` |
| Config | `get_config` |
| Queries | `list` and `search`, both with an `ActionQuery`: namespace, allowed actions, sort, offset/limit paging with a total count |

Unlike documents, actions are not hidden by namespace. `list` and `search` cover
every namespace, and `namespace` in the query is only a filter. So is `allowed`,
which PluginManager uses to show a plugin only the actions it may run.
ActionManager does not check who is asking. Once registered, an action cannot be changed.

`search` covers names, descriptions and phrases, and ranks matches in phrases
highest. By default every word must match, as for documents. With `match` set
to `any`, one is enough, so a whole spoken sentence can find its action.

Everything is in memory. Plugins register their actions on every start.

### PluginManager

A plugin is a set of actions and the code that runs them. Its name is the
namespace of its actions, so the action `get` of the plugin `docs` is `docs/get`.

| | |
|---|---|
| `load(plugin, settings)` | registers the plugin's actions with ActionManager, all or none |
| `list()` | names of the loaded plugins |
| `load_folder(folder, settings)` | loads a WASM plugin from a folder |
| `install(source, settings)` | copies a WASM plugin from a zip file or folder into the plugins folder, lists it in `plugins.json`, and loads it |
| `exec(plugin, action, input)` | runs any action for the UI or other trusted code |

`exec` checks the input against the action's input schema before the plugin sees
it, and the result against the output schema. Plugins cannot be unloaded.

**Allowed actions.** A plugin can run actions of other plugins, but only those in
the `allowed_actions` it was loaded with. Entries are `plugin/action` or
`plugin/*`. The list is empty by default, which allows nothing, and a plugin that
runs its own actions this way must list those too. It also decides which actions
the plugin sees through `actions/get`, `actions/list` and `actions/search`. When
one plugin's action runs another's, each is held to its own plugin's list. The UI
is not limited.

**Documents.** A plugin reads and writes documents by running the actions of
`docs`. These act for whoever runs them, so `gmail/send_mail` reaches documents
in `gmail`, or global ones with `scope`, and cannot name another namespace. Run
from the UI, they use the namespace `docs`; the `doc_*` commands reach any.

Two plugins are always loaded, and surface a manager each:

| Plugin | Actions |
|---|---|
| `docs` | `create`, `get`, `set`, `get_field`, `set_field`, `remove_field`, `merge_upsert`, `exists`, `delete`, `verify`, `list`, `search`, `get_schema`, `list_schemas`, `validate` |
| `actions` | `get`, `list`, `search` |

To write a plugin, implement `Plugin`: `get_config` returns its name and actions,
and `exec` runs one by name. With the `schemars` feature of `acx-surface`,
`input_schema` and `output_schema` generate an action's schemas from Rust types.

```rust
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SendMail { to: String, template: String }

#[async_trait]
impl Plugin for Gmail {
    fn get_config(&self) -> PluginConfig {
        let spec = ActionSpec::new("Send an email", input_schema::<SendMail>())
            .phrase("send an email");
        PluginConfig { name: "gmail".into(), actions: vec![PluginAction::new("send_mail", spec)] }
    }

    async fn exec(&self, ctx: &ExecContext, action: &str, input: Value) -> Result<Value> {
        match action {
            "send_mail" => {
                let p: SendMail = parse_input(input)?;
                let template = ctx.exec("docs", "get", json!({ "name": p.template })).await?;
                // ... send it ...
                Ok(Value::Null)
            }
            _ => Err(Error::NotFound(action.into())),
        }
    }
}

let allowed = AllowedActions::parse(["docs/get"])?;
manager.plugins().load(Arc::new(Gmail), PluginSettings::new(allowed)).await?;
```

To have `plugins.json` decide whether such a plugin loads, pass it to
`LocalManager::start_with` instead.

### Folders and config files

The app writes these files on its first start if they are missing. After that it only
reads them, except that `install` adds to `plugins.json`.
Relative paths start from the folder of the file they are in.

`config.json` in the app data folder is optional, as are its keys. These are the
defaults:

```json
{ "data_dir": ".", "models_dir": "models", "plugins_dir": "plugins" }
```

The data folder holds `app.db` and `logs/plugins/<plugin>.log`. The models folder
holds the LLM and transcription models. If `models_dir` is left out, it is `models` in
the data folder; the file that the Tauri app writes sets it, so there the models stay in
place when only `data_dir` changes. After moving the models folder, move the model files
too, or they are downloaded again.

`plugins.json` in the plugins folder lists what to load at startup:

```json
{
  "plugins": [
    { "path": "hello", "allowed_actions": ["docs/create"], "config": { "greeting": "Hi" } },
    {
      "path": "C:/dev/gmail",
      "allowed_actions": ["docs/*", "http/*"],
      "allowed_hosts": ["gmail.googleapis.com"],
      "timeout_seconds": 300,
      "max_memory_mb": 128
    },
    { "internal": "my_rust_plugin" }
  ]
}
```

- `path` is the folder of a WASM plugin. `internal` is the name of one compiled in
  and passed to `LocalManager::start_with`: see "Plugin crates". `docs` and `actions` load even when not
  listed.
- `allowed_hosts` are those the plugin can reach with the `http` actions it is allowed,
  also when redirected. `example.com` is that host alone, `*.example.com` those under it,
  and `*` all, each on ports 80 and 443. `localhost:8080` allows another port. The default
  is none. The UI is not limited.
- `config` is merged into the config of each of the plugin's actions, and wins.
- `timeout_seconds` limits each call, including the actions it runs. WASM plugins
  have 120 by default, and those in Rust no limit.
- `max_memory_mb` limits the memory of a WASM plugin. The default is 256, or 64 on
  Android. It applies to each running instance, so calls that run at the same time can
  each use that much. An `internal` plugin cannot have it.

An entry that cannot be loaded is logged and skipped.

The Tauri app lists all of its compiled-in plugins in the file it writes, so they are on
by default. Remove an entry to turn a plugin off. It stays off, because an existing file
is never changed; for the same reason, plugins that a later version adds must be listed
by hand, and the log names those that are not. An app built on `LocalManager` alone
writes no files and loads only what is listed. Call `Folders::init` for the same defaults.

### WASM plugins

A plugin is a folder of these files. See `plugins/hello` for an example.

| | |
|---|---|
| `plugin.json` | `name`, and optionally `requested_actions` and `config` for all actions |
| `metadata.json` | `version`, `description`, `author`, `created_at`, all optional |
| `actions.json` | a list of actions: `name`, `wasm` (the binary), `target` (what the binary calls the action), `description`, `phrases`, `input_schema`, `output_schema`, `created_at`, `config`, `ephemeral` |
| `*.wasm` | WASM components that implement the world in `wit/plugin.wit` |

A binary exports `exec(target, input)`. The app gives it `exec` to run other
actions, `get-config`, and `log`. JSON crosses as text.

- **Permissions.** `requested_actions` only says what the plugin would like. What it
  gets is `allowed_actions` in `plugins.json`. `load_folder` and `install` return
  those it asked for and did not get.
- **Limits.** A plugin has no files, network or environment variables, and limited
  memory: see `max_memory_mb`. If it crashes, takes too long or needs more memory, that
  call fails, and its log says why.
- **Memory.** Each call gets a fresh instance, so calls can run at the same time and
  nothing is remembered; keep state in documents. Actions with `"ephemeral": true`
  instead share an instance, with its memory, with the other ephemeral actions of
  their plugin. It lasts until the app closes, or one of them crashes or takes too
  long. A plugin runs one ephemeral action at a time: another started meanwhile
  fails with `busy`, even if the first one started it. Its other actions are not
  affected. Memory cannot be shared between binaries, so ephemeral actions with
  different `wasm` files each have their own.
- **Logs.** `log` messages, whatever the plugin prints, and crashes go to its log
  file. At 5 MB it becomes `<plugin>.old.log`.

Plugins cannot be updated or removed from the app yet. To do so, close it and change
the plugins folder and `plugins.json`.

To package the sample, or your own plugin with the same layout, and install it:

```
rustup target add wasm32-wasip2
cargo run -p acx-core --no-default-features --features wasm --example package_plugin -- plugins/hello
```

```js
await invoke("plugin_install", { path: "C:/.../plugins/hello/dist/hello.zip", allowedActions: ["docs/create"] });
await invoke("plugin_exec", { plugin: "hello", action: "greet", input: { name: "Bob" } }); // "Hello, Bob!"
```

### Plugin crates

A plugin can live in its own crate, which needs only `acx-surface` (with
`schemars`). To add one to the app, return it from `internal` in
`src-tauri/src/plugins.rs`. It loads if `plugins.json` lists
it, as in `{ "internal": "http" }`. Add it to `STANDARD` there too, for new
installations to list it. The app has these, all on by default:

| Crate | Plugin | Actions |
|---|---|---|
| `acx-http` | `http` | `get`, `head`, `post`, `put`, `patch`, `delete` |
| `acx-env` | `env` | `get`, `set`, `delete`, `list` |
| `acx-secrets` | `secrets` | `get`, `set`, `exists`, `delete` |
| `acx-llm` | `llm` | `prompt`, `status` |
| `acx-transcription` | `transcription` | `transcribe_wav`, `status` |
| `acx-browser` | `browser` | `open`, `read`, `click`, `fill`, `close` |
| `acx-forms` | `forms` | `show` |

- **`http`** returns the status, headers and body of any response, errors such as
  404 included. It keeps no cookies. Its config sets `timeout_seconds` (30) and
  `max_response_bytes` (10 MB). A plugin reaches only its
  `allowed_hosts`; see "Folders and config files".
- **`env`** holds virtual environment variables for each plugin. `set` keeps a value until
  the app closes, or with `"persist": true` saves it to `env.json` in the data folder:
  `{ "<plugin>": { "<name>": "<value>" } }`. An unsaved value overrides a saved one until
  the app closes. The UI uses the `env_*` commands.
- **`secrets`** uses the credential store of the OS, through the `keyring` crate:
  Credential Manager, Keychain, the Secret Service or the Android Keystore. Windows
  holds at most 2560 bytes per secret. Secrets cannot be listed.
- **`browser`** and **`forms`** fail with `unavailable` until the UI implements
  their traits, `BrowserHost` and `FormHost`, and `internal` passes those in.

**Keeping secrets apart.** The `secrets` actions take only a name. The owner is
always the plugin that runs them, as PluginManager reports it, so a plugin has no way
to ask for another's. In the credential store each plugin has its own service name,
`<app identifier>/<plugin>`, with capitals escaped because Windows ignores case.
Errors never include stored values. The UI can set, check and delete any plugin's
secrets with the `secret_*` commands, but not read them.

A plugin from a folder cannot take the name of one compiled into the app, even one that
`plugins.json` does not list. Otherwise it could pose as `secrets` and be handed what
others store.

See [SECURITY.md](SECURITY.md) for the known gaps.

### LLMManager

`prompt(text, options) -> String` and `prompt_stream(text, options) ->
Stream<String>` (dropping the stream stops generation). `GenerateOptions` has
system prompt, max tokens, temperature/top-k/top-p, seed, and `raw` to skip the
chat template. On start a tokio task downloads the model if needed
(Qwen2.5-0.5B-Instruct Q4_K_M, ~490 MB), loads it on the blocking pool, then
serves queued requests one at a time. `status()` reports
pending/downloading (with progress)/loading/ready/failed; requests made
before the model is ready wait for it.

### TranscriptionManager

`transcribe(AudioClip)` and `transcribe_wav(bytes)` return text, language and
tokens. `AudioClip` is mono f32 at any sample rate (resampled internally);
WAV decoding mixes channels down. Same background task design as the LLM,
with SenseVoice int8 (~240 MB, zh/en/ja/ko/yue). SenseVoice is an offline
model, so there is no streaming; sherpa-onnx's VAD could chunk live audio
into clips if that is needed later.

Models are downloaded to the models folder and loaded from it: see
[Folders and config files](#folders-and-config-files).

## Tauri commands

`schema_put/get/delete/list`, `doc_create/get/set/get_field/set_field/
remove_field/merge_upsert/exists/delete/verify/list/search`,
`action_get/list/search`, `plugin_list`, `plugin_exec`, `plugin_install`,
`env_list/set/delete`, `secret_set/exists/delete`, `llm_status`,
`llm_prompt`, `llm_prompt_stream` (streams `{event: "token" | "done" |
"error"}` over a `Channel`), `transcription_status`, `transcribe` (samples +
sample rate), `transcribe_wav`. The `doc_*`
commands take a `namespace` and an optional `scope` (default `namespace`);
`doc_list` and `doc_search` take the scope in `query`. `action_list` and
`action_search` take an optional `namespace` filter in `query`. `plugin_exec`
runs any action. Errors are
`{kind, message, details}`.

```js
const { invoke, Channel } = window.__TAURI__.core;
await invoke("doc_merge_upsert", { namespace: "notes", name: "n1", patch: { title: "Hi" } });
const page = await invoke("doc_search", { namespace: "notes", text: "hi", query: { limit: 20 } });
const hits = await invoke("action_search", { text: "send an email to Bob", query: { match: "any" } });
const doc = await invoke("plugin_exec", { plugin: "docs", action: "create", input: { contents: { title: "Hi" } } });
const onEvent = new Channel();
onEvent.onmessage = (m) => m.event === "token" && console.log(m.data);
await invoke("llm_prompt_stream", { prompt: "Hello", onEvent });
```

## Building

Prerequisites: Rust with the Android targets, Node, CMake, LLVM
(`LIBCLANG_PATH`), Visual Studio Build Tools on Windows, and for Android the
SDK + NDK with `ANDROID_HOME` and `NDK_HOME` set.

```
npm install
npm run tauri dev                                    # desktop
npm run tauri build                                  # desktop installer
npm run tauri android build -- --target aarch64 --apk  # Android
```

## Tests

```
cargo test -p acx-core                       # fast tests (no model downloads)
cargo test -p acx-core -- --include-ignored  # also the model tests
cargo test -p acx-http                       # likewise for the other plugin crates
cargo test -p acx-secrets -- --ignored       # writes to the real credential store
cargo test -p acx-core --no-default-features # documents, actions and plugins only, no native ML deps
cargo test -p acx-core --no-default-features --features wasm # also WASM plugins
```

The WASM tests build two plugins, which needs `rustup target add wasm32-wasip2`.

The model tests download ~730 MB into `target/test-models` once (override
with `ACX_CORE_MODEL_DIR`).
