//! Downloading the models with the user's agreement, and on Android also while the app is
//! not on screen. `Downloads.kt` is the other half of that.

use serde::Deserialize;
use tauri::plugin::{Builder, TauriPlugin};
use tauri::{AppHandle, Manager as _, Wry};

use crate::AppState;

#[derive(Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Model {
    Llm,
    Transcription,
}

/// Start the download that waits for the user's agreement, or try again after a failure:
/// for one model, or for all.
pub async fn start(app: &AppHandle, model: Option<Model>) -> acx_core::Result<()> {
    let manager = app.state::<AppState>().0.clone();
    if model != Some(Model::Transcription) {
        manager.llm().download().await?;
    }
    if model != Some(Model::Llm) {
        manager.transcription().download().await?;
    }
    #[cfg(target_os = "android")]
    android::keep_alive(app, manager).await;
    Ok(())
}

/// Connects the app to `Downloads.kt`.
pub fn plugin() -> TauriPlugin<Wry> {
    Builder::new("downloads")
        .setup(|_app, _api| {
            #[cfg(target_os = "android")]
            {
                let plugin = _api.register_android_plugin("org.praeus.actionx", "DownloadsPlugin")?;
                _app.manage(android::Plugin(plugin));
            }
            Ok(())
        })
        .build()
}

#[cfg(target_os = "android")]
mod android {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use acx_core::{Manager, ModelStatus};
    use tauri::plugin::PluginHandle;
    use tauri::{AppHandle, Manager as _, Wry};

    pub struct Plugin(pub PluginHandle<Wry>);

    /// What `Downloads.progress` returns.
    static PROGRESS: AtomicI32 = AtomicI32::new(-1);

    /// Keep [`PROGRESS`] up to date until nothing is being downloaded, and have Android let
    /// the app run until then.
    pub async fn keep_alive(app: &AppHandle, manager: Arc<dyn Manager>) {
        // Else this runs already.
        if PROGRESS.compare_exchange(-1, 0, Ordering::SeqCst, Ordering::SeqCst).is_err() {
            return;
        }
        tauri::async_runtime::spawn(async move {
            // The downloads have yet to begin.
            tokio::time::sleep(Duration::from_secs(2)).await;
            while let Some(progress) = progress(&*manager).await {
                PROGRESS.store(progress, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            PROGRESS.store(-1, Ordering::SeqCst);
        });
        let plugin = &app.state::<Plugin>().0;
        if let Err(e) = plugin.run_mobile_plugin_async::<()>("keepAlive", ()).await {
            tracing::error!("the download stops when the app is not on screen: {e}");
        }
    }

    /// How much is there of all that is being downloaded, in thousandths.
    async fn progress(manager: &dyn Manager) -> Option<i32> {
        let statuses = [
            manager.llm().status().await,
            manager.transcription().status().await,
        ];
        let (mut active, mut done, mut all) = (false, 0, 0);
        for status in statuses {
            match status {
                // Between two files, or before the first one.
                ModelStatus::Pending => active = true,
                ModelStatus::Downloading { downloaded, total, .. } => {
                    active = true;
                    done += downloaded;
                    all += total.unwrap_or(0);
                }
                _ => {}
            }
        }
        active.then(|| (done * 1000).checked_div(all).unwrap_or(0).min(1000) as i32)
    }

    /// `Downloads.progress` in `Downloads.kt`.
    #[no_mangle]
    extern "system" fn Java_org_praeus_actionx_Downloads_progress(
        _env: *mut c_void,
        _object: *mut c_void,
    ) -> i32 {
        PROGRESS.load(Ordering::SeqCst)
    }
}
