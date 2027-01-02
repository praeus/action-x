//! Tauri shell: starts the [`LocalManager`] and exposes it to the webview as
//! commands (see `commands.rs`).

mod commands;
mod downloads;
mod model_files;
mod plugins;

use std::sync::Arc;

use acx_env::EnvStore;
use acx_secrets::{KeyringStore, SecretStore};
use acx_core::{Folders, LocalManager, Manager, ManagerConfig};
use tauri::{Manager as _, WebviewWindowBuilder};

/// Shared with every command.
pub struct AppState(pub Arc<dyn Manager>);

/// The variables of every plugin.
pub struct Env(pub Arc<EnvStore>);

/// The secrets of every plugin.
pub struct Secrets(pub Arc<dyn SecretStore>);

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .try_init();

    tauri::Builder::default()
        .plugin(downloads::plugin())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .setup(|app| {
            let app_dir = app.path().app_data_dir()?;
            tracing::info!("app data directory: {}", app_dir.display());
            let folders = Folders::init(app_dir, &plugins::STANDARD)?;
            let env = Arc::new(EnvStore::new(folders.data.join(acx_env::ENV_FILE)));
            let config = ManagerConfig::in_folders(&folders);
            // Opens the database; the models download and load in the background.
            let secrets: Arc<dyn SecretStore> =
                Arc::new(KeyringStore::new(app.config().identifier.clone()));
            let start = LocalManager::start_with(config, |manager| {
                plugins::internal(manager, env.clone(), secrets.clone())
            });
            let manager = tauri::async_runtime::block_on(start)?;
            app.manage(AppState(Arc::new(manager)));
            app.manage(Env(env));
            app.manage(model_files::ModelsFolder(folders.models));
            app.manage(Secrets(secrets));
            // Not created by Tauri itself (`create` in tauri.conf.json), which would do so
            // before this: commands of the page fail until the states above are there.
            for window in &app.config().app.windows {
                WebviewWindowBuilder::from_config(app.handle(), window)?.build()?;
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::schema_put,
            commands::schema_get,
            commands::schema_delete,
            commands::schema_list,
            commands::doc_create,
            commands::doc_get,
            commands::doc_set,
            commands::doc_get_field,
            commands::doc_set_field,
            commands::doc_remove_field,
            commands::doc_merge_upsert,
            commands::doc_exists,
            commands::doc_delete,
            commands::doc_verify,
            commands::doc_list,
            commands::doc_search,
            commands::action_get,
            commands::action_list,
            commands::action_search,
            commands::plugin_list,
            commands::plugin_exec,
            commands::plugin_install,
            commands::command_propose,
            commands::command_run,
            commands::assistant_get,
            commands::assistant_set,
            commands::history_list,
            commands::history_search,
            commands::history_delete,
            commands::history_clear,
            commands::settings_get,
            commands::settings_update,
            commands::settings_reset,
            commands::env_list,
            commands::env_set,
            commands::env_delete,
            commands::secret_set,
            commands::secret_exists,
            commands::secret_delete,
            commands::models_download,
            commands::llm_status,
            commands::llm_models,
            commands::llm_find_models,
            commands::llm_pick_model,
            commands::llm_delete_model,
            commands::llm_prompt,
            commands::llm_prompt_stream,
            commands::transcription_status,
            commands::transcribe,
            commands::transcribe_pcm,
            commands::transcribe_wav,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
