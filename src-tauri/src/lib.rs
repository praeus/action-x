//! Tauri shell: starts the [`LocalManager`] and exposes it to the webview as
//! commands (see `commands.rs`).

mod commands;

use std::sync::Arc;

use app_core::{LocalManager, Manager, ManagerConfig};
use tauri::Manager as _;

/// Shared with every command.
pub struct AppState(pub Arc<dyn Manager>);

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .try_init();

    tauri::Builder::default()
        .setup(|app| {
            let app_dir = app.path().app_data_dir()?;
            tracing::info!("app data directory: {}", app_dir.display());
            let config = ManagerConfig::load(app_dir)?;
            // Opens the database; the models download and load in the background.
            let manager = tauri::async_runtime::block_on(LocalManager::start(config))?;
            app.manage(AppState(Arc::new(manager)));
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
            commands::llm_status,
            commands::llm_prompt,
            commands::llm_prompt_stream,
            commands::transcription_status,
            commands::transcribe,
            commands::transcribe_wav,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
