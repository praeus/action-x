//! Model files: where they come from, downloading them, and load status.

use std::path::{Path, PathBuf};

use futures::StreamExt;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use tokio::sync::watch;

pub use app_surface::ModelStatus;

use crate::{Error, Result};

/// One file a model needs, fetched from `url` into the model directory as
/// `file_name` when it is not there yet.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelFile {
    pub url: String,
    pub file_name: String,
}

impl ModelFile {
    pub fn new(url: impl Into<String>, file_name: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            file_name: file_name.into(),
        }
    }
}

/// Make sure every file is in `dir`, downloading the missing ones, and return
/// their paths in the same order. Progress is reported through `status`.
pub async fn ensure_files(
    files: &[ModelFile],
    dir: &Path,
    status: &watch::Sender<ModelStatus>,
) -> Result<Vec<PathBuf>> {
    tokio::fs::create_dir_all(dir).await?;
    let client = reqwest::Client::builder()
        .user_agent(concat!("app-core/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| Error::Download(e.to_string()))?;
    let mut paths = Vec::with_capacity(files.len());
    for file in files {
        paths.push(ensure_file(&client, file, dir, status).await?);
    }
    Ok(paths)
}

async fn ensure_file(
    client: &reqwest::Client,
    file: &ModelFile,
    dir: &Path,
    status: &watch::Sender<ModelStatus>,
) -> Result<PathBuf> {
    let dest = dir.join(&file.file_name);
    if tokio::fs::try_exists(&dest).await? {
        return Ok(dest);
    }
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    tracing::info!(url = %file.url, dest = %dest.display(), "downloading model file");

    let response = client
        .get(&file.url)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| Error::Download(format!("{}: {e}", file.url)))?;
    let total = response.content_length();

    // Download next to the destination under a unique name and rename at the
    // end, so an interrupted download is never mistaken for a complete file
    // and concurrent downloads of the same file do not collide.
    let partial = dest.with_file_name(format!(
        "{}.{}.part",
        dest.file_name().unwrap_or_default().to_string_lossy(),
        uuid::Uuid::new_v4().simple()
    ));
    let mut out = tokio::fs::File::create(&partial).await?;
    let mut downloaded = 0u64;
    let mut last_report = 0u64;
    let mut body = response.bytes_stream();
    status.send_replace(ModelStatus::Downloading {
        file: file.file_name.clone(),
        downloaded,
        total,
    });
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|e| Error::Download(format!("{}: {e}", file.url)))?;
        out.write_all(&chunk).await?;
        downloaded += chunk.len() as u64;
        // Report roughly every MiB rather than per chunk.
        if downloaded - last_report >= 1 << 20 {
            last_report = downloaded;
            status.send_replace(ModelStatus::Downloading {
                file: file.file_name.clone(),
                downloaded,
                total,
            });
        }
    }
    out.flush().await?;
    out.sync_all().await?;
    drop(out);
    if let Some(total) = total {
        if downloaded != total {
            let _ = tokio::fs::remove_file(&partial).await;
            return Err(Error::Download(format!(
                "{}: expected {total} bytes, got {downloaded}",
                file.url
            )));
        }
    }
    if let Err(e) = tokio::fs::rename(&partial, &dest).await {
        let _ = tokio::fs::remove_file(&partial).await;
        // Someone else finished the same download first.
        if !tokio::fs::try_exists(&dest).await? {
            return Err(e.into());
        }
    }
    Ok(dest)
}

/// Wait until a status channel reports [`ModelStatus::Ready`], or fail if it
/// reports [`ModelStatus::Failed`] or its task is gone.
#[cfg_attr(not(any(feature = "llm", feature = "transcription")), allow(dead_code))]
pub(crate) async fn wait_ready(
    mut rx: watch::Receiver<ModelStatus>,
    service: &'static str,
) -> Result<()> {
    let status = rx
        .wait_for(|s| matches!(s, ModelStatus::Ready | ModelStatus::Failed { .. }))
        .await
        .map_err(|_| Error::ServiceStopped(service))?;
    match &*status {
        ModelStatus::Failed { error } => Err(Error::ModelUnavailable(error.clone())),
        _ => Ok(()),
    }
}
