//! Model files: where they come from, downloading them, and load status.

use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures::StreamExt;
use serde::{Deserialize, Serialize};
use reqwest::header::{CONTENT_RANGE, RANGE};
use reqwest::StatusCode;
use tokio::io::{AsyncSeekExt, AsyncWriteExt};
use tokio::sync::watch;

pub use acx_surface::ModelStatus;

use crate::{Error, Result};

/// How often in a row a download may break off without getting any further.
const MAX_FAILURES: u32 = 7;

/// How long to wait before going on with a download that broke off. Doubles each time, to
/// two minutes in all.
const FIRST_WAIT: Duration = Duration::from_secs(1);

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
        .user_agent(concat!("acx-core/", env!("CARGO_PKG_VERSION")))
        .read_timeout(Duration::from_secs(60))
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

    // Download next to the destination under a unique name and rename at the
    // end, so an interrupted download is never mistaken for a complete file
    // and concurrent downloads of the same file do not collide.
    let partial = dest.with_file_name(format!(
        "{}.{}.part",
        dest.file_name().unwrap_or_default().to_string_lossy(),
        uuid::Uuid::new_v4().simple()
    ));
    remove_abandoned(&dest).await;
    let _cleanup = RemoveOnDrop(&partial);
    let mut out = tokio::fs::File::create(&partial).await?;
    let mut progress = Progress::default();
    let mut failures = 0;
    loop {
        let before = progress.downloaded;
        match fetch_rest(client, file, &mut out, &mut progress, status).await {
            Ok(()) => break,
            // Without a connection at the start this fails at once. Later ones may well come
            // back: Android cuts them off while the app is not on screen.
            Err(e @ Error::Download(_)) if progress.downloaded > 0 => {
                failures = if progress.downloaded > before { 1 } else { failures + 1 };
                if failures > MAX_FAILURES {
                    return Err(e);
                }
                tracing::warn!("trying again from byte {}: {e}", progress.downloaded);
                tokio::time::sleep(FIRST_WAIT * (1 << (failures - 1))).await;
            }
            Err(e) => return Err(e),
        }
    }
    out.flush().await?;
    out.sync_all().await?;
    drop(out);
    if let Err(e) = tokio::fs::rename(&partial, &dest).await {
        // Someone else finished the same download first.
        if !tokio::fs::try_exists(&dest).await? {
            return Err(e.into());
        }
    }
    Ok(dest)
}

/// How much of a file is there.
#[derive(Default)]
struct Progress {
    downloaded: u64,
    total: Option<u64>,
}

/// Download what is missing of a file, or all of it again if the server cannot give just
/// a part.
async fn fetch_rest(
    client: &reqwest::Client,
    file: &ModelFile,
    out: &mut tokio::fs::File,
    progress: &mut Progress,
    status: &watch::Sender<ModelStatus>,
) -> Result<()> {
    let failed = |e: reqwest::Error| Error::Download(format!("{}: {e}", file.url));
    let mut request = client.get(&file.url);
    if progress.downloaded > 0 {
        request = request.header(RANGE, format!("bytes={}-", progress.downloaded));
    }
    let response = request.send().await;
    let response = response.and_then(|r| r.error_for_status()).map_err(failed)?;
    if response.status() == StatusCode::PARTIAL_CONTENT {
        // "bytes 100-999/1000". Another length means another file.
        let range = response.headers().get(CONTENT_RANGE).and_then(|r| r.to_str().ok());
        let start = format!("bytes {}-", progress.downloaded);
        let end = progress.total.map_or(String::new(), |total| format!("/{total}"));
        if !range.is_some_and(|r| r.starts_with(&start) && r.ends_with(&end)) {
            return Err(Error::Download(format!("{}: unexpected part {range:?}", file.url)));
        }
    } else {
        out.set_len(0).await?;
        out.seek(SeekFrom::Start(0)).await?;
        *progress = Progress {
            downloaded: 0,
            total: response.content_length(),
        };
    }

    let report = |progress: &Progress| {
        status.send_replace(ModelStatus::Downloading {
            file: file.file_name.clone(),
            downloaded: progress.downloaded,
            total: progress.total,
        });
    };
    report(progress);
    let mut last_report = progress.downloaded;
    let mut body = response.bytes_stream();
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(failed)?;
        out.write_all(&chunk).await?;
        progress.downloaded += chunk.len() as u64;
        // Report roughly every MiB rather than per chunk.
        if progress.downloaded - last_report >= 1 << 20 {
            last_report = progress.downloaded;
            report(progress);
        }
    }
    match progress.total {
        Some(total) if total != progress.downloaded => Err(Error::Download(format!(
            "{}: expected {total} bytes, got {}",
            file.url, progress.downloaded
        ))),
        _ => Ok(()),
    }
}

/// Removes a file that is still there when this goes, as after an error.
struct RemoveOnDrop<'a>(&'a Path);

impl Drop for RemoveOnDrop<'_> {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.0);
    }
}

/// Remove what is left of downloads of `dest` that ended with the app, and can be
/// gigabytes. One that was written to within the hour may still be going on.
async fn remove_abandoned(dest: &Path) {
    let (Some(dir), Some(name)) = (dest.parent(), dest.file_name()) else {
        return;
    };
    let prefix = format!("{}.", name.to_string_lossy());
    let Ok(mut files) = tokio::fs::read_dir(dir).await else {
        return;
    };
    while let Ok(Some(file)) = files.next_entry().await {
        let name = file.file_name().to_string_lossy().into_owned();
        if !name.starts_with(&prefix) || !name.ends_with(".part") {
            continue;
        }
        let modified = file.metadata().await.and_then(|m| m.modified());
        let age = modified.ok().and_then(|at| at.elapsed().ok());
        if age.is_some_and(|age| age.as_secs() > 3600) {
            let _ = tokio::fs::remove_file(file.path()).await;
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A server that gives `body` in parts: each connection ends after `part` bytes.
    async fn flaky_server(body: &'static [u8], part: usize, ranges: bool) -> String {
        use tokio::io::AsyncReadExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/model", listener.local_addr().unwrap());
        tokio::spawn(async move {
            // Without ranges only the second connection gives everything.
            for n in 1.. {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = vec![0; 4096];
                let length = socket.read(&mut request).await.unwrap();
                let request = String::from_utf8_lossy(&request[..length]).to_lowercase();
                let start = request.split("range: bytes=").nth(1).filter(|_| ranges);
                let start: usize = start.map_or(0, |r| r.split('-').next().unwrap().parse().unwrap());
                let (rest, total) = (&body[start..], body.len());
                let head = match start {
                    0 => "200 OK\r\n".to_owned(),
                    _ => format!(
                        "206 Partial Content\r\nContent-Range: bytes {start}-{}/{total}\r\n",
                        total - 1
                    ),
                };
                let head = format!("HTTP/1.1 {head}Content-Length: {}\r\nConnection: close\r\n\r\n", rest.len());
                let part = if !ranges && n == 2 { total } else { part };
                socket.write_all(head.as_bytes()).await.unwrap();
                socket.write_all(&rest[..part.min(rest.len())]).await.unwrap();
                socket.shutdown().await.unwrap();
            }
        });
        url
    }

    #[tokio::test]
    async fn a_download_that_breaks_off_goes_on() {
        let body = b"0123456789abcdefghij";
        for ranges in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let file = ModelFile::new(flaky_server(body, 8, ranges).await, "model");
            let (status, _) = watch::channel(ModelStatus::Pending);
            let paths = ensure_files(&[file], dir.path(), &status).await.unwrap();
            assert_eq!(std::fs::read(&paths[0]).unwrap(), body, "ranges: {ranges}");
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        }
    }

    #[tokio::test]
    async fn only_abandoned_downloads_of_the_same_file_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(7200);
        for (name, is_old) in [
            ("a.gguf.1.part", true),
            ("a.gguf.2.part", false),
            ("b.gguf.1.part", true),
            ("a.gguf", true),
        ] {
            let file = std::fs::File::create(dir.path().join(name)).unwrap();
            if is_old {
                file.set_modified(old).unwrap();
            }
        }
        remove_abandoned(&dir.path().join("a.gguf")).await;
        let files = std::fs::read_dir(dir.path()).unwrap();
        let mut left: Vec<_> = files.map(|f| f.unwrap().file_name()).collect();
        left.sort();
        assert_eq!(left, ["a.gguf", "a.gguf.2.part", "b.gguf.1.part"]);
    }
}
