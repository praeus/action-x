# action-x

Turns spoken or written text into commands and runs them, on Android and
desktop (Tauri 2), using local models for transcription and tooling. Planned
integrations include Facebook, Gmail, Reddit and LiveJournal.

What exists so far is the base: a namespaced document store with search
(DocManager), a registry of actions (ActionManager), plugins that implement
actions (PluginManager), a local LLM (llama.cpp), speech-to-text
(sherpa-onnx + SenseVoice), and finding the action for a written request with
the LLM (CommandManager). Plugins are written in Rust and compiled in, or in
WASM and installed. Speech is not connected to commands yet.

The project started as a copy of
[template-app](https://github.com/praeus/template-app).

## Layout

```
crates/acx-surface/   the service surface: Manager, DocManager, HistoryManager, SettingsManager,
                      ActionManager, PluginManager, LLMManager, TranscriptionManager,
                      CommandManager traits, their types and Error
                      (no native deps; share this with UIs, clients, other crates)
crates/acx-core/      local implementations (no Tauri dependency); re-exports the surface
  src/manager.rs      LocalManager + ManagerConfig
  src/docs/           LocalDocManager (libSQL), field paths
  src/history/        LocalHistoryManager (libSQL)
  src/settings/       LocalSettingsManager (libSQL)
  src/actions/        LocalActionManager (in-memory libSQL)
  src/plugins/        LocalPluginManager, and the built-in DocPlugin,
                      ActionPlugin and HistoryPlugin; wasm/ loads, runs and installs WASM plugins
  src/config.rs       config.json
  src/llm/            LocalLLMManager (llama.cpp), and grammars from JSON Schemas
  src/commands/       LocalCommandManager
  src/transcription/  LocalTranscriptionManager (sherpa-onnx)
  src/models.rs       model download
  tests/              docs, history, settings, actions, plugins, wasm, llm,
                      transcription, commands and manager tests
assets/               the app icon as SVG; `bunx tauri icon assets/app-icon.json` makes
                      the icon files of each platform from it
wit/plugin.wit        the interfaces between the app and WASM plugins
plugins/hello/        a sample WASM plugin
crates/acx-*/         the others are plugins, a crate each (see "Plugin crates")
crates/acx-testing/   runs a plugin as the app would, for the tests of those crates
src-tauri/            the Tauri app: starts LocalManager, exposes it as commands
  gen/android/        generated Android project (`tauri android init`)
ui/                   the frontend (TypeScript and React, built with Vite): requests,
                      the history, the actions and the settings; src/api.ts has the commands
tools/command-bench/  measures how well a model turns requests into actions
```

## Services

The traits live in `acx-surface`, which depends only on serde, futures,
async-trait, thiserror and hound, so code outside the core (a UI crate, a
remote client, another service) can use them without pulling in libSQL,
llama.cpp or onnxruntime. `acx-core` implements them and re-exports the whole
surface, so `acx_core::DocManager` and `acx_surface::DocManager` are the same
trait.

Everything is reached through `Manager`, whose sub-managers are trait objects:
`docs()` → `DocManager`, `history()` → `HistoryManager`, `settings()` →
`SettingsManager`, `actions()` → `ActionManager`, `plugins()` → `PluginManager`, `llm()` → `LLMManager`, `transcription()` →
`TranscriptionManager`, `commands()` → `CommandManager`. All methods are async (tokio). `LocalManager` runs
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
  `global`, `both` (the default) or `all`, which covers every namespace. A name used
  in several places gives several results.

The namespace is trusted: DocManager does not check who is calling. The UI may
use any namespace. Actions of plugins reach only documents in their own namespace or
the global one, and cannot use `all`: see PluginManager.

Namespaces and names may contain only ASCII letters, digits, hyphens and
underscores, and are case-sensitive. Schemas are shared by all namespaces.

| | |
|---|---|
| Schemas | `put_schema`, `get_schema`, `delete_schema`, `list_schemas`, `validate`, `verify` (re-check a stored document) |
| Contents | `create`, `create_in` (generated name), `get`, `get_contents`, `set_contents`, `exists`, `delete` |
| Upsert | `merge_upsert`: create, or apply a JSON Merge Patch (RFC 7396) |
| Queries | `list` and `search`, both with a namespace and a `ListQuery`: scope, schema, field filters (`eq`, `ne`, `lt`, `lte`, `gt`, `gte`, `contains`, `starts_with`, `exists`), multi-key sort, offset/limit paging with a total count |

Field paths are JSON Pointers (`/address/city`, `/tags/0`) or the dotted
shorthand (`address.city`). `search` uses an FTS5 index over the name and every
string in the document, kept in sync by triggers; all words must match, the last as a
prefix, results ranked by bm25 with a highlighted snippet.

Nothing changes a single field by its path: a part of a document is changed with
`merge_upsert`, which runs in an immediate transaction on a single connection, so
concurrent calls never lose updates. A list is replaced as a whole.

### HistoryManager

The requests to CommandManager, which records them here, and what came of them. They are
kept in the table `history` of the same database file as documents, not encrypted, until
the user deletes them.

An entry has the `request`, the entry it is a `reply_to`, a `state` (`finding`,
`no_action`, `answered`, `proposed`, `running`, `done`, `failed` or `interrupted`), the `plugin` and
`action`, the `input`, and the `result` or `error`. A result over 64 KB is cut, and its
start kept as text. Entries that were `finding` or `running` when the app closed are
`interrupted` at the next start.

| | |
|---|---|
| Recording | `create`, `update` |
| Queries | `get`, `list` and `search`, newest first, with offset/limit paging and a total count |
| Deleting | `delete` (replies to it stay), `clear` |

The built-in plugin `history` has the actions `get`, `list` and `search`, for requests
such as "what did I ask about Bob". It leaves out unfinished entries, and has nothing that
changes the history. `plugins.json` files written before this plugin existed do not list
`history/*` under `assistant`, so the assistant cannot use it until that is added.

### SettingsManager

What the user can set in the app, in the table `setting` of `app.db`. Only settings that
are not the default are stored. No plugin can read or change them, so the assistant cannot
either.

| Setting | Default | |
|---|---|---|
| `llm.model` | `auto` | `qwen3.5-2b`, `qwen3.5-4b`, `qwen3.5-9b` (not on Android), or the `id` of a custom model |
| `llm.custom_models` | none | `{id, name, source, size}`, with a `source` of `{"url": …}` or `{"file": …}` |
| `llm.context_size` | by model | tokens of a prompt and its answer together: see LLMManager |
| `llm.threads` | half of the processor's, 8 at most | |
| `llm.gpu_layers` | all, if they fit | only for builds with `vulkan` |
| `transcription.language` | `auto` | `en`, `zh`, `ja`, `ko` or `yue` |

`update` takes a JSON Merge Patch such as `{"llm": {"threads": 4}}`, in which null restores
a default, and changes nothing if the result is not valid. `reset` restores all. The models
follow at once: see LLMManager. Where files and plugins are is set in
[config files](#folders-and-config-files) instead.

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
- **`read_only`**, for an action that only looks things up. The assistant may run it
  without asking the user. The default is false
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
to `any`, one is enough, so a whole spoken sentence can find its action, and other
forms of an English word match too (`emails` finds `email`).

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
| `exec_as_assistant(plugin, action, input, confirmed)` | runs an action that the assistant picked, with its limits |
| `assistant()`, `set_assistant(settings)` | what the assistant may use; setting it also saves it in `plugins.json` |

`exec` checks the input against the action's input schema before the plugin sees
it, and the result against the output schema. Plugins cannot be unloaded.

**Allowed actions.** A plugin can run actions of other plugins, but only those in
the `allowed_actions` it was loaded with. Entries are `plugin/action` or
`plugin/*`. The list is empty by default, which allows nothing, and a plugin that
runs its own actions this way must list those too. It also decides which actions
the plugin sees through `actions/get`, `actions/list` and `actions/search`. When
one plugin's action runs another's, each is held to its own plugin's list. The UI
is not limited.

**The assistant** is the LLM picking actions for the user. It is limited as if it were
a plugin, with its own `allowed_actions` and `allowed_hosts`, but it has no namespace:

- An action that is not `read_only` fails with `not_confirmed` until the user agrees to
  run it with that input.
- `docs` actions work on global documents, and on those of any plugin when the input has
  a `namespace`, which plugins may not give. `docs/list` and `docs/search` cover every
  namespace.
- It reads global variables, and no plugin's. It has no secrets: the actions of
  `secrets` fail for it even if it is allowed them.
- A plugin's action that it runs is still limited to what that plugin may use.

By default it may use `docs/*`, `http/*`, `browser/*`, `forms/*`, `history/*`,
`env/get` and `env/list`, and no hosts. No plugin can be named `assistant`.

**Documents.** A plugin reads and writes documents by running the actions of
`docs`. These act for whoever runs them, so `gmail/send_mail` reaches documents
in `gmail`, or global ones with `scope`, and cannot name another namespace. Run
from the UI, they use the namespace `docs`; the `doc_*` commands reach any.

Two plugins are always loaded, and surface a manager each:

| Plugin | Actions |
|---|---|
| `docs` | `create`, `get`, `set`, `merge_upsert`, `exists`, `delete`, `verify`, `list`, `search`, `get_schema`, `list_schemas`, `validate` |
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
  ],
  "assistant": { "allowed_actions": ["docs/*", "http/*", "gmail/*"], "allowed_hosts": ["example.com"] }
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
- `trust_read_only` believes a WASM plugin about which of its actions are `read_only`.
  Otherwise the assistant asks before running any of them. An `internal` plugin cannot
  have it, as it is always believed.
- `assistant` is what the assistant may use. What it leaves out, or all of it if it is not
  there, has the defaults given under PluginManager. If the file cannot be read, the
  assistant may use nothing. A new plugin has to be added here before the assistant can
  use it.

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
| `actions.json` | a list of actions: `name`, `wasm` (the binary), `target` (what the binary calls the action), `description`, `phrases`, `input_schema`, `output_schema`, `read_only`, `created_at`, `config`, `ephemeral` |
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
await invoke("plugin_install", { path: "C:/.../plugins/hello/dist/hello.zip", allowedActions: ["docs/create"], allowAssistant: true });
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
  the app closes. The UI uses the `env_*` commands. Those under `global` can be read by
  every plugin, with `"scope": "global"`, and by the assistant. Only the UI can set them.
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
system prompt, max tokens, temperature/top-k/top-p, seed, `raw` to skip the
chat template, and `json_schema` or `choices`. On start a tokio task downloads the model if needed
(on desktop Qwen3.5-4B Q4_K_M, ~2.7 GB, which needs about 4.5 GB of memory; on Android
Qwen3.5-2B Q4_K_M, ~1.3 GB, which needs about 2.7 GB of memory) and loads it, and then
serves queued requests one at a time. `status()` reports
pending/not_downloaded/downloading (with progress)/loading/ready/failed; requests made
before the model is ready wait for it. A download that breaks off goes on where it was, also
after a restart.

With `ask_before_download`, the default on Android, a missing model is not downloaded until
`download()` is called, and requests fail until then. The app's page shows the size and a
button. On Android the download goes on while the app is not on screen, with a
notification: as a [user-initiated data transfer](https://developer.android.com/develop/background-work/background-tasks/uidt)
on Android 14 and later, else as a foreground service (`src-tauri/src/downloads.rs`,
`Downloads.kt`). The transcription model works the same way.

Builds with the feature `vulkan` run the model on the graphics card if it fits in the
card's free memory, else on the processor. With about 7 GB free the default model is
Qwen3.5-9B Q4_K_M (~5.7 GB), which picks the right action more often. This is decided on
every start, so the app may download and keep both models. If the larger one cannot be downloaded or
does not run on the card, the app uses the other. The first start on a card can take half a
minute longer, while its driver compiles shaders. `LlmConfig` can set the model and the
number of layers on the card instead.

The context window holds a prompt and its answer, and larger models get a larger one: on
a graphics card 4096 tokens under 2 GB, 8192 under 5 GB, and 16,384 above that, or as much of
it as the card's free memory allows. On the processor it is 4096, as reading is slow there: a
4B model takes over two minutes for 8192 tokens.
`models()` says how large it is. `start_of(text, tokens)` cuts a text to so many tokens.

When the settings ask for another model, the current request is finished first, and later
ones wait for the new model. If that one cannot be downloaded or loaded, the one before is
loaded again, and `models()` says why under `problem`. `download()` then tries once more.

Once the chosen model works, the downloads of the others are deleted, and so are unfinished
ones. With `auto`, both models that it may use are kept. Android's copies of picked files
are deleted when another model takes over from them, or when they are taken off the list, as
a reset does. Until the new model works there has to be room for both. Files of the user's
elsewhere are never deleted. None of this happens if `LlmConfig` sets the model.

`find_models(link)` lists the models behind a link to a repository, folder or file on
Hugging Face, to be added to `llm.custom_models`. They have to be public, and one GGUF file
each. A downloaded one is kept as `added/<id>.gguf` in the models folder. A `file` is used
where it is; Android's are copied to `added` first, as apps cannot open picked files by their
path. `delete_model(id)` deletes one in the models folder that is not in use.

With `json_schema`, the answer is JSON that follows the schema. The schema becomes a GBNF
grammar, and only tokens that it allows are generated. Limits on numbers, formats other
than dates and times, and all but simple patterns are not enforced, so validate the
answer. With `choices` it is one of the given texts. Models that can think before they answer are told not to.

### CommandManager

`propose(request, reply_to)` finds the action for a request such as "email Bob that I'm
late". It returns the action with its input and the names of the required parameters that
the request does not give, or no proposal if no action fits. For a request that takes no
action, such as "what is the capital of France", it returns the model's own answer as
`text`. That comes from what the model knows, so it can be wrong, and the app says so. `propose` runs nothing: once the user
has filled in what is missing and has confirmed, `run(entry, input, confirmed)` runs the
action, with the limits of `PluginManager::exec_as_assistant`. `entry` is the request in
HistoryManager, which `propose` returns. Both record there what came of it.

1. The LLM writes two to four search queries.
2. ActionManager searches for those and for the request itself, among the actions that
   the assistant may use. The results are merged by rank, and the best five kept.
3. The LLM picks one of them, or to answer the request itself, or none. After none, or if
   nothing was found, it is asked once more whether it can answer. If it answers, it is asked
   for that in plain text, and this is the end.
4. The LLM fills in the parameters, following the action's input schema. If it says that
   required ones are missing, it is asked for those that it can fill in. Input that does not satisfy the schema is asked for once more.
5. Values that share no word with the request were made up. Optional ones are dropped,
   and required ones count as missing.

A request stands on its own, unless it is a reply to a history entry. Then the model also
sees that entry: its request, action and input, and its result. While it looks for an
action that is the first 1,500 bytes of the result. To write an answer it is as much as the
context window holds, some 12,000 characters of English in 4096 tokens and 60,000 in 16,384,
and to fill in parameters a quarter of the window. It does not see what that entry was a reply to. The earlier action is always among
those it picks from, and values may come from the earlier entry. A result can be text that
somebody else wrote, so `from_result` names the parameters with words that are not from the
user. Show those to the user before running even a `read_only` action.

One request gives one action. The check in the last step knows English only.
`tools/command-bench` measures all this with sample requests; run it after changing the
prompts, the search or the model:

```
cd tools/command-bench
cargo run --release -- path/to/model.gguf --app        # and once more with --new, --check, --reply, --answer and --answer-new
```

### TranscriptionManager

`transcribe(AudioClip)` and `transcribe_wav(bytes)` return text, language and
tokens. `AudioClip` is mono f32 at any sample rate (resampled internally);
WAV decoding mixes channels down. Same background task design as the LLM,
with SenseVoice int8 (~240 MB, zh/en/ja/ko/yue). SenseVoice is an offline
model, so there is no streaming; sherpa-onnx's VAD could chunk live audio
into clips if that is needed later.

The app's page records with the microphone of the web view (`ui/src/recorder.ts`) and puts
the text into the request box, to be checked before it runs. Android asks for the permission
on first use. On Linux the web view may have no access to the microphone.

Models are downloaded to the models folder and loaded from it: see
[Folders and config files](#folders-and-config-files).

## Tauri commands

`schema_put/get/delete/list`, `doc_create/get/set/merge_upsert/exists/delete/verify/list/search`,
`action_get/list/search`, `plugin_list`, `plugin_exec`, `plugin_install`,
`command_propose`, `command_run`, `history_list/search/delete/clear`, `assistant_get/set`,
`settings_get/update/reset`, `env_list/set/delete`, `secret_set/exists/delete`, `models_download`, `llm_status`,
`llm_models`, `llm_find_models`, `llm_pick_model`, `llm_delete_model`, `llm_prompt`, `llm_prompt_stream` (streams `{event: "token" | "done" |
"error"}` over a `Channel`), `transcription_status`, `transcribe` (samples +
sample rate), `transcribe_pcm` (the same as Base64 of 16-bit samples), `transcribe_wav`. The `doc_*`
commands take a `namespace` and an optional `scope` (default `namespace`);
`doc_list` and `doc_search` take the scope in `query`. `action_list` and
`action_search` take an optional `namespace` filter in `query`. `plugin_exec`
runs any action, and `command_run` one that the assistant proposed, with its limits.
Errors are `{kind, message, details}`. The page turns them into sentences
(`ui/src/messages.ts`). For `host_not_allowed`, `details` has the `caller` and the `host`, and
the page offers to add the host to the `allowed_hosts` of the assistant.

The Actions page (`ui/src/ActionsPage.tsx`) lists every action and runs one by hand with
`plugin_exec`: for the action's own plugin, without the limits of the assistant, and without
adding it to the history.

The Docs page (`ui/src/DocumentsPage.tsx`) lists the documents of every namespace and edits one
by its fields (`ui/src/documents.ts`), which come from its schema and its contents. Lists and
nested fields are JSON in CodeMirror, which is in a shadow root because the content security
policy blocks the styles it would add to the page. Saving replaces the whole contents with
`doc_set`, after checking that nothing else changed the document meanwhile. Changes that are
not saved are kept until the app closes. New Doc and Upload Doc share `NewDocument.tsx`; an
uploaded Markdown or text file becomes a document whose contents are one string.

The schema `Markdown` is always there, for documents that are one text in Markdown, and
uploaded Markdown files get it. A text whose schema has the `contentMediaType` `text/markdown`
is edited with [Tiptap](https://tiptap.dev) (`ui/src/MarkdownEditor.tsx`), which writes the
whole text anew once something is changed. So a text with parts that Tiptap would lose, such as
HTML, footnotes or settings at the start, is shown as it is written instead. Preview
(`ui/src/Preview.tsx`) shows such a document as it is read, without HTML that could act in the
page. Its links open in the browser, and images from the web are shown as links, since the
content security policy does not load them.

```js
import { Channel, invoke } from "@tauri-apps/api/core";

await invoke("doc_merge_upsert", { namespace: "notes", name: "n1", patch: { title: "Hi" } });
const page = await invoke("doc_search", { namespace: "notes", text: "hi", query: { limit: 20 } });
const hits = await invoke("action_search", { text: "send an email to Bob", query: { match: "any" } });
const doc = await invoke("plugin_exec", { plugin: "docs", action: "create", input: { contents: { title: "Hi" } } });
const found = await invoke("command_propose", { request: "save a note that says hi" });
// { entry, proposal: { action, input, missing, from_result } }, or proposal: null.
// Show it to the user, and then:
await invoke("command_run", { entry: found.entry, input: found.proposal.input, confirmed: true });
const onEvent = new Channel();
onEvent.onmessage = (m) => m.event === "token" && console.log(m.data);
await invoke("llm_prompt_stream", { prompt: "Hello", onEvent });
```

## Building

Prerequisites: Rust with the Android targets, [Bun](https://bun.sh), CMake, LLVM
(`LIBCLANG_PATH`), Visual Studio Build Tools on Windows, and for Android the
SDK + NDK with `ANDROID_HOME` and `NDK_HOME` set.

```
bun install
bun run tauri dev                                    # desktop
bun run tauri build                                  # desktop installer
bun run tauri android build --target aarch64 --apk     # Android
```

To run the LLM on a graphics card (NVIDIA, AMD or Intel), install the
[Vulkan SDK](https://vulkan.lunarg.com/) and add the feature `vulkan`:

```
bun run tauri build --features vulkan
```

The resulting app needs a graphics driver with Vulkan to start. On Windows, also install
Ninja and set two variables first, as the build fails with Visual Studio's own generator
and with paths over 260 characters:

```
$env:CMAKE_GENERATOR = "Ninja"
$env:CARGO_TARGET_DIR = "C:\axv"
```

On 64-bit ARM Android, llama.cpp is built for processors with `dotprod` and `i8mm`
(`GGML_CPU_ARM_ARCH` in `.cargo/config.toml`). Phones with ARMv9 processors, which came
out from 2022 on, have both; many cheaper ones do not. There the app runs, but the LLM
reports that the processor is too old.

## Tests

```
bun test                                     # the frontend
bun run typecheck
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
