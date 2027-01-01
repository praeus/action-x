//! Model files: where they come from, downloading them, and load status.

use std::path::{Path, PathBuf};
use std::time::Duration;

use futures::StreamExt;
use serde::{Deserialize, Serialize};
use reqwest::header::{CONTENT_RANGE, ETAG, RANGE};
use reqwest::StatusCode;
use tokio::io::AsyncWriteExt;
use tokio::sync::{watch, Notify};

pub use acx_surface::ModelStatus;

use crate::{Error, Result};

/// How often in a row a download may break off without getting any further: for about an
/// hour, as a phone can be without a connection for long.
const MAX_FAILURES: u32 = 120;

/// How long to wait before going on with a download that broke off. Doubles each time, up to
/// half a minute.
const FIRST_WAIT: Duration = Duration::from_secs(1);

/// A partial file untouched for so long is no longer being downloaded.
const STILL_IN_USE: Duration = Duration::from_secs(150);

/// One file a model needs, fetched from `url` into the model directory as
/// `file_name` when it is not there yet.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelFile {
    pub url: String,
    pub file_name: String,
    /// About how many bytes it has. Only to tell the user before the download.
    #[serde(default)]
    pub size: u64,
}

impl ModelFile {
    pub fn new(url: impl Into<String>, file_name: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            file_name: file_name.into(),
            size: 0,
        }
    }

    pub fn with_size(mut self, size: u64) -> Self {
        self.size = size;
        self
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

    let mut partial = Partial::resume(&dest).await;
    let mut failures = 0;
    loop {
        let before = partial.as_ref().map_or(0, |p| p.downloaded);
        let result = fetch_rest(client, file, &dest, &mut partial, status).await;
        let after = partial.as_ref().map_or(0, |p| p.downloaded);
        match result {
            Ok(()) => break,
            // Without a connection at the start this fails at once. Later ones may well come
            // back: Android cuts them off while the app is not on screen.
            Err(e @ Error::Download(_)) if after > 0 => {
                failures = if after > before { 1 } else { failures + 1 };
                if failures > MAX_FAILURES {
                    return Err(e);
                }
                tracing::warn!("trying again from byte {after}: {e}");
                let wait = FIRST_WAIT * (1 << (failures - 1).min(5));
                tokio::time::sleep(wait).await;
            }
            Err(e) => return Err(e),
        }
    }
    let Partial { path, file: mut out, .. } = partial.expect("a finished download has a file");
    out.flush().await?;
    out.sync_all().await?;
    drop(out);
    if let Err(e) = tokio::fs::rename(&path, &dest).await {
        let _ = tokio::fs::remove_file(&path).await;
        // Someone else finished the same download first.
        if !tokio::fs::try_exists(&dest).await? {
            return Err(e.into());
        }
    }
    Ok(dest)
}

/// A file that is not all there yet. It lies next to the finished one, as
/// `<name>.<version>.<random>.part`, and becomes that at the end. So an interrupted
/// download is never mistaken for a complete file, downloads of the same file do not
/// collide, and a later start can go on with it.
struct Partial {
    path: PathBuf,
    file: tokio::fs::File,
    /// The server's name for this version of the file. Parts of two versions do not fit.
    version: Option<String>,
    downloaded: u64,
    total: Option<u64>,
}

impl Partial {
    async fn create(dest: &Path, version: Option<String>, total: Option<u64>) -> Result<Self> {
        let path = dest.with_file_name(format!(
            "{}.{}.{}.part",
            dest.file_name().unwrap_or_default().to_string_lossy(),
            version.as_deref().unwrap_or_default(),
            uuid::Uuid::new_v4().simple()
        ));
        Ok(Self {
            file: tokio::fs::File::create(&path).await?,
            path,
            version,
            downloaded: 0,
            total,
        })
    }

    /// What an earlier run of the app left of `dest`, if it is of use. Removes the rest,
    /// which can be gigabytes.
    async fn resume(dest: &Path) -> Option<Self> {
        let prefix = format!("{}.", dest.file_name()?.to_string_lossy());
        let mut best: Option<(u64, PathBuf, String)> = None;
        let mut entries = tokio::fs::read_dir(dest.parent()?).await.ok()?;
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name().to_string_lossy().into_owned();
            let middle = name.strip_prefix(&prefix).and_then(|n| n.strip_suffix(".part"));
            let (Some(middle), Ok(metadata)) = (middle, entry.metadata().await) else {
                continue;
            };
            let age = metadata.modified().ok().and_then(|at| at.elapsed().ok());
            // Another copy of the app may still be at it. On Android there is only one.
            if !cfg!(target_os = "android") && age.is_none_or(|age| age < STILL_IN_USE) {
                continue;
            }
            let version = middle.split_once('.').map_or("", |(version, _)| version);
            let (mut useless, size) = (Some(entry.path()), metadata.len());
            if !version.is_empty() && size > best.as_ref().map_or(0, |(size, ..)| *size) {
                let found = (size, entry.path(), version.to_owned());
                useless = best.replace(found).map(|(_, path, _)| path);
            }
            if let Some(path) = useless {
                let _ = tokio::fs::remove_file(path).await;
            }
        }
        let (downloaded, path, version) = best?;
        let file = tokio::fs::OpenOptions::new().append(true).open(&path).await.ok()?;
        Some(Self {
            path,
            file,
            version: Some(version),
            downloaded,
            total: None,
        })
    }
}

/// The version of a response, from its `ETag`, as far as it can be part of a file name.
fn version(response: &reqwest::Response) -> Option<String> {
    let tag = response.headers().get(ETAG)?.to_str().ok()?;
    let version: String = tag.chars().filter(char::is_ascii_alphanumeric).take(80).collect();
    (!version.is_empty()).then_some(version)
}

/// Download what is missing of a file, or all of it if that is not possible.
async fn fetch_rest(
    client: &reqwest::Client,
    file: &ModelFile,
    dest: &Path,
    partial: &mut Option<Partial>,
    status: &watch::Sender<ModelStatus>,
) -> Result<()> {
    let failed = |e: reqwest::Error| Error::Download(format!("{}: {e}", file.url));
    let get = |from: Option<u64>| {
        let request = client.get(&file.url);
        match from {
            Some(from) => request.header(RANGE, format!("bytes={from}-")),
            None => request,
        }
    };
    let from = partial.as_ref().map(|p| p.downloaded).filter(|n| *n > 0);
    let mut response = get(from).send().await.map_err(failed)?;
    let goes_on = match partial {
        Some(partial) if response.status() == StatusCode::PARTIAL_CONTENT => {
            // "bytes 100-999/1000"
            let range = response.headers().get(CONTENT_RANGE).and_then(|r| r.to_str().ok());
            let (start, total) = range.and_then(|r| r.split_once('/')).unwrap_or_default();
            let total = total.parse().ok();
            let same = version(&response) == partial.version
                && start.starts_with(&format!("bytes {}-", partial.downloaded))
                && (partial.total.is_none() || partial.total == total);
            partial.total = total;
            same
        }
        _ => false,
    };
    if !goes_on {
        // Either the server gives no parts, or the file is another one by now.
        let refused = [StatusCode::PARTIAL_CONTENT, StatusCode::RANGE_NOT_SATISFIABLE];
        if from.is_some() && refused.contains(&response.status()) {
            response = get(None).send().await.map_err(failed)?;
        }
        response = response.error_for_status().map_err(failed)?;
        if let Some(old) = partial.take() {
            drop(old.file);
            let _ = tokio::fs::remove_file(old.path).await;
        }
        let total = response.content_length();
        *partial = Some(Partial::create(dest, version(&response), total).await?);
    }
    let partial = partial.as_mut().expect("made above");

    let report = |partial: &Partial| {
        status.send_replace(ModelStatus::Downloading {
            file: file.file_name.clone(),
            downloaded: partial.downloaded,
            total: partial.total,
        });
    };
    report(partial);
    let mut last_report = partial.downloaded;
    let mut body = response.bytes_stream();
    while let Some(chunk) = body.next().await {
        let chunk = match chunk {
            Ok(chunk) => chunk,
            Err(e) => {
                // So that a later start finds all that was counted.
                partial.file.flush().await?;
                return Err(failed(e));
            }
        };
        partial.file.write_all(&chunk).await?;
        partial.downloaded += chunk.len() as u64;
        // Report roughly every MiB rather than per chunk.
        if partial.downloaded - last_report >= 1 << 20 {
            last_report = partial.downloaded;
            report(partial);
        }
    }
    match partial.total {
        Some(total) if total != partial.downloaded => Err(Error::Download(format!(
            "{}: expected {total} bytes, got {}",
            file.url, partial.downloaded
        ))),
        _ => Ok(()),
    }
}

/// Lets the user decide when to download. Each model has its own.
pub(crate) struct Consent {
    /// Whether the user has to be asked at all.
    needed: bool,
    given: Notify,
}

impl Consent {
    pub fn new(needed: bool) -> Self {
        Self {
            needed,
            given: Notify::new(),
        }
    }

    /// The user wants the download. Does nothing unless `status` says that it waits for
    /// this.
    pub fn give(&self, status: &ModelStatus) {
        if matches!(status, ModelStatus::NotDownloaded { .. }) {
            self.given.notify_one();
        }
    }

    /// [`ensure_files`], once the user has agreed if they have to and something is missing.
    /// If it then fails they can try again.
    pub async fn ensure_files(
        &self,
        files: &[ModelFile],
        dir: &Path,
        status: &watch::Sender<ModelStatus>,
    ) -> Result<Vec<PathBuf>> {
        let mut error = None;
        loop {
            let missing = files.iter().filter(|file| !dir.join(&file.file_name).exists());
            let missing: Vec<_> = missing.map(|file| file.size).collect();
            if !self.needed || missing.is_empty() {
                return ensure_files(files, dir, status).await;
            }
            status.send_replace(ModelStatus::NotDownloaded {
                size: missing.into_iter().sum(),
                error,
            });
            self.given.notified().await;
            status.send_replace(ModelStatus::Pending);
            match ensure_files(files, dir, status).await {
                Ok(paths) => return Ok(paths),
                Err(e) => {
                    tracing::error!("{e}");
                    error = Some(e.to_string());
                }
            }
        }
    }
}

/// Fails if a request would wait for a download that the user has not agreed to.
pub(crate) fn check_downloaded(status: &ModelStatus) -> Result<()> {
    match status {
        ModelStatus::NotDownloaded { .. } => {
            Err(Error::ModelUnavailable("it has not been downloaded yet".into()))
        }
        _ => Ok(()),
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
        .wait_for(|s| {
            use ModelStatus::{Failed, NotDownloaded, Ready};
            matches!(s, Ready | Failed { .. } | NotDownloaded { .. })
        })
        .await
        .map_err(|_| Error::ServiceStopped(service))?;
    match &*status {
        ModelStatus::Failed { error } => Err(Error::ModelUnavailable(error.clone())),
        status => check_downloaded(status),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    const BODY: &[u8] = b"0123456789abcdefghij";

    /// A server that gives [`BODY`] to one connection for each of `parts`, which is how
    /// many bytes it sends before it hangs up. Tells where each connection began.
    async fn server(parts: &'static [usize], ranges: bool, tag: &'static str) -> (String, watch::Receiver<Vec<usize>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/model", listener.local_addr().unwrap());
        let (starts, seen) = watch::channel(Vec::new());
        tokio::spawn(async move {
            for part in parts {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = vec![0; 4096];
                let length = socket.read(&mut request).await.unwrap();
                let request = String::from_utf8_lossy(&request[..length]).to_lowercase();
                let range = request.split("range: bytes=").nth(1).filter(|_| ranges);
                let start = range.map(|r| r.split('-').next().unwrap().parse().unwrap());
                let head = start.map_or("200 OK".to_owned(), |start: usize| {
                    let (last, total) = (BODY.len() - 1, BODY.len());
                    format!("206 Partial Content\r\nContent-Range: bytes {start}-{last}/{total}")
                });
                let start = start.unwrap_or(0);
                starts.send_modify(|starts| starts.push(start));
                let rest = &BODY[start..];
                let head = format!(
                    "HTTP/1.1 {head}\r\nETag: \"{tag}\"\r\nContent-Length: {}\r\n\
                     Connection: close\r\n\r\n",
                    rest.len()
                );
                socket.write_all(head.as_bytes()).await.unwrap();
                socket.write_all(&rest[..*part.min(&rest.len())]).await.unwrap();
                socket.shutdown().await.unwrap();
            }
        });
        (url, seen)
    }

    async fn download(dir: &Path, url: String) {
        let (status, _) = watch::channel(ModelStatus::Pending);
        let files = [ModelFile::new(url, "model")];
        let paths = ensure_files(&files, dir, &status).await.unwrap();
        assert_eq!(std::fs::read(&paths[0]).unwrap(), BODY);
    }

    fn files(dir: &Path) -> Vec<String> {
        let files = std::fs::read_dir(dir).unwrap();
        let mut names: Vec<_> = files.map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    fn leave(dir: &Path, name: &str, contents: &[u8], seconds_ago: u64) {
        std::fs::write(dir.join(name), contents).unwrap();
        let file = std::fs::File::options().append(true).open(dir.join(name)).unwrap();
        let then = std::time::SystemTime::now() - Duration::from_secs(seconds_ago);
        file.set_modified(then).unwrap();
    }

    #[tokio::test]
    async fn a_download_that_breaks_off_goes_on() {
        let dir = tempfile::tempdir().unwrap();
        let (url, starts) = server(&[8, 8, 8], true, "v1").await;
        download(dir.path(), url).await;
        assert_eq!(*starts.borrow(), [0, 8, 16]);
        assert_eq!(files(dir.path()), ["model"]);
    }

    #[tokio::test]
    async fn without_parts_a_download_starts_over() {
        let dir = tempfile::tempdir().unwrap();
        let (url, starts) = server(&[8, 20], false, "v1").await;
        download(dir.path(), url).await;
        assert_eq!(*starts.borrow(), [0, 0]);
    }

    #[tokio::test]
    async fn a_later_start_goes_on_with_what_is_left() {
        let dir = tempfile::tempdir().unwrap();
        leave(dir.path(), "model.v1.1.part", &BODY[..3], 1000);
        leave(dir.path(), "model.v1.2.part", &BODY[..12], 1000);
        leave(dir.path(), "model..3.part", &BODY[..15], 1000);
        leave(dir.path(), "model.v1.4.part", &BODY[..14], 1);
        leave(dir.path(), "other.v1.5.part", b"?", 1000);
        let (url, starts) = server(&[20], true, "v1").await;
        download(dir.path(), url).await;
        assert_eq!(*starts.borrow(), [12]);
        // The one that was just written to may still be in use.
        assert_eq!(files(dir.path()), ["model", "model.v1.4.part", "other.v1.5.part"]);
    }

    #[tokio::test]
    async fn parts_of_another_version_are_not_used() {
        let dir = tempfile::tempdir().unwrap();
        leave(dir.path(), "model.v1.1.part", b"????", 1000);
        let (url, starts) = server(&[20, 20], true, "v2").await;
        download(dir.path(), url).await;
        assert_eq!(*starts.borrow(), [4, 0]);
        assert_eq!(files(dir.path()), ["model"]);
    }

    #[tokio::test]
    async fn a_download_waits_for_the_user_where_it_has_to() {
        let dir = tempfile::tempdir().unwrap();
        let (url, _) = server(&[20], true, "v1").await;
        // The first try fails.
        let dead = ModelFile::new("http://127.0.0.1:1/", "model").with_size(20);
        let consent = std::sync::Arc::new(Consent::new(true));
        let (status, mut seen) = watch::channel(ModelStatus::Pending);
        let (path, asked) = (dir.path().to_owned(), consent.clone());
        let waiting = tokio::spawn(async move {
            asked.ensure_files(&[dead], &path, &status).await
        });
        let first = ModelStatus::NotDownloaded { size: 20, error: None };
        seen.wait_for(|s| *s == first).await.unwrap();
        assert!(check_downloaded(&first).is_err());
        consent.give(&first);
        let failed = |s: &ModelStatus| matches!(s, ModelStatus::NotDownloaded { error: Some(_), .. });
        let again = seen.wait_for(failed).await.unwrap().clone();
        // Meanwhile the file comes from elsewhere.
        download(dir.path(), url).await;
        consent.give(&again);
        assert_eq!(waiting.await.unwrap().unwrap(), [dir.path().join("model")]);
    }
}
