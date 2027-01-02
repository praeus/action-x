//! Tauri commands: a thin layer over the [`acx_core::Manager`] traits.
//!
//! Arguments arrive camelCased from JavaScript (`invoke("doc_get_field",
//! { namespace, name, path })`); errors are `{ kind, message, details }` objects.

use std::path::PathBuf;

use acx_env::Variables;
use acx_core::{
    Action, ActionHit, ActionQuery, AllowedAction, AllowedActions, AllowedHosts, Answer,
    AssistantSettings, AudioClip, Document, FoundModel, GenerateOptions, HistoryEntry, HistoryQuery, ListQuery, LlmModels,
    ModelStatus, Page, PluginInfo, PluginSettings, Scope, SearchHit, Settings, Transcript,
};
use base64::prelude::{Engine as _, BASE64_STANDARD};
use futures::StreamExt;
use serde::Serialize;
use serde_json::{json, Map, Value};
use tauri::ipc::Channel;
use tauri::State;

use crate::downloads::Model;
use crate::model_files::PickedModel;
use crate::{AppState, Env, Secrets};

type Result<T> = std::result::Result<T, acx_core::Error>;

// ----- schemas -----------------------------------------------------------

#[tauri::command]
pub async fn schema_put(state: State<'_, AppState>, name: String, schema: Value) -> Result<()> {
    state.0.docs().put_schema(&name, schema).await
}

#[tauri::command]
pub async fn schema_get(state: State<'_, AppState>, name: String) -> Result<Option<Value>> {
    state.0.docs().get_schema(&name).await
}

#[tauri::command]
pub async fn schema_delete(state: State<'_, AppState>, name: String) -> Result<bool> {
    state.0.docs().delete_schema(&name).await
}

#[tauri::command]
pub async fn schema_list(state: State<'_, AppState>) -> Result<Vec<String>> {
    state.0.docs().list_schemas().await
}

// ----- documents ----------------------------------------------------------
//
// `namespace` is the one to act for. `scope` is "namespace" (the default) or
// "global", to act on the shared documents instead. `doc_list` and `doc_search`
// take theirs in the query: "namespace", "global" or "both" (the default).

/// Create a document. With no `name`, one is generated.
#[tauri::command]
pub async fn doc_create(
    state: State<'_, AppState>,
    namespace: String,
    scope: Option<Scope>,
    name: Option<String>,
    schema: Option<String>,
    contents: Value,
) -> Result<Document> {
    let docs = state.0.docs();
    let scope = scope.unwrap_or_default();
    let schema = schema.as_deref();
    match name {
        Some(name) => {
            docs.create(&namespace, scope, &name, schema, contents)
                .await
        }
        None => docs.create_in(&namespace, scope, schema, contents).await,
    }
}

#[tauri::command]
pub async fn doc_get(
    state: State<'_, AppState>,
    namespace: String,
    scope: Option<Scope>,
    name: String,
) -> Result<Option<Document>> {
    state
        .0
        .docs()
        .get(&namespace, scope.unwrap_or_default(), &name)
        .await
}

#[tauri::command]
pub async fn doc_set(
    state: State<'_, AppState>,
    namespace: String,
    scope: Option<Scope>,
    name: String,
    contents: Value,
) -> Result<Document> {
    state
        .0
        .docs()
        .set_contents(&namespace, scope.unwrap_or_default(), &name, contents)
        .await
}

#[tauri::command]
pub async fn doc_get_field(
    state: State<'_, AppState>,
    namespace: String,
    scope: Option<Scope>,
    name: String,
    path: String,
) -> Result<Option<Value>> {
    state
        .0
        .docs()
        .get_field(&namespace, scope.unwrap_or_default(), &name, &path)
        .await
}

#[tauri::command]
pub async fn doc_set_field(
    state: State<'_, AppState>,
    namespace: String,
    scope: Option<Scope>,
    name: String,
    path: String,
    value: Value,
) -> Result<Document> {
    state
        .0
        .docs()
        .set_field(&namespace, scope.unwrap_or_default(), &name, &path, value)
        .await
}

#[tauri::command]
pub async fn doc_remove_field(
    state: State<'_, AppState>,
    namespace: String,
    scope: Option<Scope>,
    name: String,
    path: String,
) -> Result<Document> {
    state
        .0
        .docs()
        .remove_field(&namespace, scope.unwrap_or_default(), &name, &path)
        .await
}

#[tauri::command]
pub async fn doc_merge_upsert(
    state: State<'_, AppState>,
    namespace: String,
    scope: Option<Scope>,
    name: String,
    schema: Option<String>,
    patch: Value,
) -> Result<Document> {
    state
        .0
        .docs()
        .merge_upsert(
            &namespace,
            scope.unwrap_or_default(),
            &name,
            schema.as_deref(),
            patch,
        )
        .await
}

#[tauri::command]
pub async fn doc_exists(
    state: State<'_, AppState>,
    namespace: String,
    scope: Option<Scope>,
    name: String,
) -> Result<bool> {
    state
        .0
        .docs()
        .exists(&namespace, scope.unwrap_or_default(), &name)
        .await
}

#[tauri::command]
pub async fn doc_delete(
    state: State<'_, AppState>,
    namespace: String,
    scope: Option<Scope>,
    name: String,
) -> Result<bool> {
    state
        .0
        .docs()
        .delete(&namespace, scope.unwrap_or_default(), &name)
        .await
}

#[tauri::command]
pub async fn doc_verify(
    state: State<'_, AppState>,
    namespace: String,
    scope: Option<Scope>,
    name: String,
) -> Result<()> {
    state
        .0
        .docs()
        .verify(&namespace, scope.unwrap_or_default(), &name)
        .await
}

#[tauri::command]
pub async fn doc_list(
    state: State<'_, AppState>,
    namespace: String,
    query: Option<ListQuery>,
) -> Result<Page<Document>> {
    state
        .0
        .docs()
        .list(&namespace, &query.unwrap_or_default())
        .await
}

#[tauri::command]
pub async fn doc_search(
    state: State<'_, AppState>,
    namespace: String,
    text: String,
    query: Option<ListQuery>,
) -> Result<Page<SearchHit>> {
    state
        .0
        .docs()
        .search(&namespace, &text, &query.unwrap_or_default())
        .await
}

// ----- actions -----------------------------------------------------------
//
// Actions of every namespace are visible; a query can filter by one. Config is
// not available here.

#[tauri::command]
pub async fn action_get(
    state: State<'_, AppState>,
    namespace: String,
    name: String,
) -> Result<Option<Action>> {
    state.0.actions().get(&namespace, &name).await
}

#[tauri::command]
pub async fn action_list(
    state: State<'_, AppState>,
    query: Option<ActionQuery>,
) -> Result<Page<Action>> {
    state.0.actions().list(&query.unwrap_or_default()).await
}

#[tauri::command]
pub async fn action_search(
    state: State<'_, AppState>,
    text: String,
    query: Option<ActionQuery>,
) -> Result<Page<ActionHit>> {
    state
        .0
        .actions()
        .search(&text, &query.unwrap_or_default())
        .await
}

// ----- plugins -----------------------------------------------------------

#[tauri::command]
pub async fn plugin_list(state: State<'_, AppState>) -> Result<Vec<String>> {
    state.0.plugins().list().await
}

/// Run any action. `docs` actions run this way use the namespace `docs`; the
/// `doc_*` commands reach any. `input` defaults to no parameters.
#[tauri::command]
pub async fn plugin_exec(
    state: State<'_, AppState>,
    plugin: String,
    action: String,
    input: Option<Value>,
) -> Result<Value> {
    let input = input.unwrap_or_else(|| json!({}));
    state.0.plugins().exec(&plugin, &action, input).await
}

/// Install a plugin from a zip file or a folder, and load it. It may run only the
/// `allowed_actions` it is given; the result tells which it asked for in vain. With
/// the actions of `http`, it reaches only the `allowed_hosts`.
///
/// With `allow_assistant`, the assistant may use all of its actions. With
/// `trust_read_only`, it does so without confirmation for those that the plugin says are
/// read-only.
#[tauri::command]
pub async fn plugin_install(
    state: State<'_, AppState>,
    path: PathBuf,
    allowed_actions: Option<AllowedActions>,
    allowed_hosts: Option<AllowedHosts>,
    allow_assistant: Option<bool>,
    trust_read_only: Option<bool>,
) -> Result<PluginInfo> {
    let settings = PluginSettings {
        allowed_actions: allowed_actions.unwrap_or_default(),
        allowed_hosts: allowed_hosts.unwrap_or_default(),
        trust_read_only: trust_read_only.unwrap_or_default(),
        ..PluginSettings::default()
    };
    let plugins = state.0.plugins();
    let info = plugins.install(&path, settings).await?;
    if allow_assistant.unwrap_or_default() {
        let mut assistant = plugins.assistant().await?;
        let plugin = info.name.clone();
        assistant.allowed_actions.allow(AllowedAction::AllOf { plugin });
        plugins.set_assistant(assistant).await?;
    }
    Ok(info)
}

// ----- commands in natural language --------------------------------------

/// The action for a request such as "email Bob that I'm late", with a null `proposal` if
/// none fits. Runs nothing. For a reply to an earlier request, `reply_to` is its `id`.
#[tauri::command]
pub async fn command_propose(
    state: State<'_, AppState>,
    request: String,
    reply_to: Option<i64>,
) -> Result<Answer> {
    state.0.commands().propose(&request, reply_to).await
}

/// Run the action proposed for the history entry `entry`, with the limits of the
/// assistant. One that is not `read_only` fails with `not_confirmed` unless the user has
/// `confirmed` it.
#[tauri::command]
pub async fn command_run(
    state: State<'_, AppState>,
    entry: i64,
    input: Option<Map<String, Value>>,
    confirmed: Option<bool>,
) -> Result<Value> {
    let confirmed = confirmed.unwrap_or_default();
    let commands = state.0.commands();
    commands.run(entry, input.unwrap_or_default(), confirmed).await
}

/// What the assistant may use.
#[tauri::command]
pub async fn assistant_get(state: State<'_, AppState>) -> Result<AssistantSettings> {
    state.0.plugins().assistant().await
}

/// Replace what the assistant may use, and save it in `plugins.json`. What `settings`
/// leaves out gets the default.
#[tauri::command]
pub async fn assistant_set(
    state: State<'_, AppState>,
    settings: AssistantSettings,
) -> Result<()> {
    state.0.plugins().set_assistant(settings).await
}

// ----- history -----------------------------------------------------------
//
// `command_propose` and `command_run` add to it.

/// Newest first.
#[tauri::command]
pub async fn history_list(
    state: State<'_, AppState>,
    query: Option<HistoryQuery>,
) -> Result<Page<HistoryEntry>> {
    state.0.history().list(&query.unwrap_or_default()).await
}

#[tauri::command]
pub async fn history_search(
    state: State<'_, AppState>,
    text: String,
    query: Option<HistoryQuery>,
) -> Result<Page<HistoryEntry>> {
    let query = query.unwrap_or_default();
    state.0.history().search(&text, &query).await
}

/// Returns whether there was one.
#[tauri::command]
pub async fn history_delete(state: State<'_, AppState>, id: i64) -> Result<bool> {
    state.0.history().delete(id).await
}

/// Delete all of it. Returns how many entries there were.
#[tauri::command]
pub async fn history_clear(state: State<'_, AppState>) -> Result<u64> {
    state.0.history().clear().await
}

// ----- settings ----------------------------------------------------------
//
// Only here: no plugin can read or change them.

#[tauri::command]
pub async fn settings_get(state: State<'_, AppState>) -> Result<Settings> {
    state.0.settings().get().await
}

/// Change the settings that `patch` has, such as `{"llm": {"threads": 4}}`. Null restores a
/// default. Returns all of them.
#[tauri::command]
pub async fn settings_update(state: State<'_, AppState>, patch: Value) -> Result<Settings> {
    state.0.settings().update(patch).await
}

/// Restore all defaults.
#[tauri::command]
pub async fn settings_reset(state: State<'_, AppState>) -> Result<Settings> {
    state.0.settings().reset().await
}

// ----- env ---------------------------------------------------------------
//
// `plugin` is the one that owns the variables, or `global` for those that every plugin
// and the assistant can read.

/// All of a plugin's variables, by name.
#[tauri::command]
pub async fn env_list(env: State<'_, Env>, plugin: String) -> Result<Variables> {
    env.0.list(&plugin).await
}

/// Set a variable until the app closes, or for good with `persist`.
#[tauri::command]
pub async fn env_set(
    env: State<'_, Env>,
    plugin: String,
    name: String,
    value: String,
    persist: Option<bool>,
) -> Result<()> {
    let persist = persist.unwrap_or_default();
    env.0.set(&plugin, &name, &value, persist).await
}

/// Remove a variable for good. Returns whether it was set.
#[tauri::command]
pub async fn env_delete(env: State<'_, Env>, plugin: String, name: String) -> Result<bool> {
    env.0.delete(&plugin, &name).await
}

// ----- secrets -----------------------------------------------------------
//
// `plugin` is the one that owns the secret. There is no command to read one.

#[tauri::command]
pub async fn secret_set(
    secrets: State<'_, Secrets>,
    plugin: String,
    name: String,
    value: String,
) -> Result<()> {
    secrets.0.set(&plugin, &name, &value).await
}

#[tauri::command]
pub async fn secret_exists(
    secrets: State<'_, Secrets>,
    plugin: String,
    name: String,
) -> Result<bool> {
    Ok(secrets.0.get(&plugin, &name).await?.is_some())
}

/// Returns whether there was one.
#[tauri::command]
pub async fn secret_delete(
    secrets: State<'_, Secrets>,
    plugin: String,
    name: String,
) -> Result<bool> {
    secrets.0.delete(&plugin, &name).await
}

// ----- models ------------------------------------------------------------

/// Download a model whose status is `not_downloaded`, or try again if it is `failed`:
/// `llm` or `transcription`, or both if left out. The user has to have agreed.
#[tauri::command]
pub async fn models_download(app: tauri::AppHandle, model: Option<Model>) -> Result<()> {
    crate::downloads::start(&app, model).await
}

// ----- llm ---------------------------------------------------------------

#[tauri::command]
pub async fn llm_status(state: State<'_, AppState>) -> Result<ModelStatus> {
    Ok(state.0.llm().status().await)
}

/// The models that the settings can name.
#[tauri::command]
pub async fn llm_models(state: State<'_, AppState>) -> Result<LlmModels> {
    state.0.llm().models().await
}

/// The models behind a link to Hugging Face, to add to the settings.
#[tauri::command]
pub async fn llm_find_models(
    state: State<'_, AppState>,
    link: String,
) -> Result<Vec<FoundModel>> {
    state.0.llm().find_models(&link).await
}

/// Have the user pick a GGUF file to add to the settings. Returns null if they pick none.
#[tauri::command]
pub async fn llm_pick_model(app: tauri::AppHandle) -> Result<Option<PickedModel>> {
    crate::model_files::pick(app).await
}

/// Delete the downloaded file of a model that is not in use. Returns whether there was one.
#[tauri::command]
pub async fn llm_delete_model(state: State<'_, AppState>, id: String) -> Result<bool> {
    state.0.llm().delete_model(&id).await
}

#[tauri::command]
pub async fn llm_prompt(
    state: State<'_, AppState>,
    prompt: String,
    options: Option<GenerateOptions>,
) -> Result<String> {
    state
        .0
        .llm()
        .prompt(&prompt, options.unwrap_or_default())
        .await
}

#[derive(Serialize)]
#[serde(tag = "event", content = "data", rename_all = "snake_case")]
pub enum StreamEvent {
    Token(String),
    Error(acx_core::Error),
    Done,
}

/// Stream a response to `on_event` as `{event: "token", data}` messages,
/// ending with `{event: "done"}` or `{event: "error", data}`.
#[tauri::command]
pub async fn llm_prompt_stream(
    state: State<'_, AppState>,
    prompt: String,
    options: Option<GenerateOptions>,
    on_event: Channel<StreamEvent>,
) -> Result<()> {
    let mut stream = state
        .0
        .llm()
        .prompt_stream(&prompt, options.unwrap_or_default())
        .await?;
    while let Some(piece) = stream.next().await {
        let event = match piece {
            Ok(token) => StreamEvent::Token(token),
            Err(e) => StreamEvent::Error(e),
        };
        let failed = matches!(event, StreamEvent::Error(_));
        if on_event.send(event).is_err() {
            return Ok(()); // the webview went away; dropping the stream stops generation
        }
        if failed {
            return Ok(());
        }
    }
    let _ = on_event.send(StreamEvent::Done);
    Ok(())
}

// ----- transcription -----------------------------------------------------

#[tauri::command]
pub async fn transcription_status(state: State<'_, AppState>) -> Result<ModelStatus> {
    Ok(state.0.transcription().status().await)
}

/// Transcribe mono float samples (for example from the Web Audio API).
#[tauri::command]
pub async fn transcribe(
    state: State<'_, AppState>,
    samples: Vec<f32>,
    sample_rate: u32,
) -> Result<Transcript> {
    state
        .0
        .transcription()
        .transcribe(AudioClip::new(samples, sample_rate))
        .await
}

/// Transcribe the 16-bit little-endian samples of one channel, as Base64. Android passes no
/// plain bytes to commands, and lists of numbers are slow there.
#[tauri::command]
pub async fn transcribe_pcm(
    state: State<'_, AppState>,
    audio: String,
    sample_rate: u32,
) -> Result<Transcript> {
    let clip = pcm_clip(&audio, sample_rate)?;
    state.0.transcription().transcribe(clip).await
}

fn pcm_clip(audio: &str, sample_rate: u32) -> Result<AudioClip> {
    let bytes = BASE64_STANDARD
        .decode(audio)
        .map_err(|e| acx_core::Error::Audio(e.to_string()))?;
    let samples: Vec<i16> = bytes
        .chunks_exact(2)
        .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    Ok(AudioClip::from_i16(&samples, sample_rate))
}

/// Transcribe the bytes of a WAV file.
#[tauri::command]
pub async fn transcribe_wav(state: State<'_, AppState>, wav: Vec<u8>) -> Result<Transcript> {
    state.0.transcription().transcribe_wav(wav).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_are_read_as_the_page_writes_them() {
        // See `recorder.test.ts`.
        let clip = pcm_clip("AAD/fwGA", 16_000).unwrap();
        assert_eq!(clip.samples, [0.0, 32767.0 / 32768.0, -32767.0 / 32768.0]);
        assert!(pcm_clip("?", 16_000).is_err());
    }
}
