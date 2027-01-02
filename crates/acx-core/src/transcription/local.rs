//! [`TranscriptionManager`] on sherpa-onnx with the SenseVoice model.
//!
//! Same shape as the LLM: a tokio task downloads and loads the model in the
//! background, then runs queued requests one at a time on the blocking pool.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use sherpa_onnx::{OfflineRecognizer, OfflineRecognizerConfig, OfflineSenseVoiceModelConfig};
use tokio::sync::{mpsc, oneshot, watch};

use super::{AudioClip, Transcript, TranscriptionManager};
use crate::models::{check_downloaded, wait_ready, Consent};
use crate::settings::Settings;
use crate::{Error, ModelFile, ModelStatus, Result};

const SERVICE: &str = "transcription";
const SENSE_VOICE_REPO: &str =
    "https://huggingface.co/csukuangfj/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17/resolve/main";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TranscriberConfig {
    /// Where model files are kept (and downloaded to).
    pub model_dir: PathBuf,
    /// The SenseVoice ONNX model.
    pub model: ModelFile,
    /// Its `tokens.txt`.
    pub tokens: ModelFile,
    /// `auto`, `zh`, `en`, `ja`, `ko` or `yue`.
    pub language: String,
    /// Inverse text normalization: punctuation and "twenty" -> "20".
    pub use_itn: bool,
    pub threads: i32,
    /// Have the user agree before a file is downloaded: see [`ModelStatus::NotDownloaded`].
    /// By default on Android, where it may cost them money.
    pub ask_before_download: bool,
}

impl TranscriberConfig {
    /// SenseVoice small, int8 (~240 MB): Chinese, English, Japanese, Korean
    /// and Cantonese.
    pub fn new(model_dir: impl Into<PathBuf>) -> Self {
        Self {
            model_dir: model_dir.into(),
            model: ModelFile::new(
                format!("{SENSE_VOICE_REPO}/model.int8.onnx"),
                "sense-voice-2024-07-17/model.int8.onnx",
            )
            .with_size(240_000_000),
            tokens: ModelFile::new(
                format!("{SENSE_VOICE_REPO}/tokens.txt"),
                "sense-voice-2024-07-17/tokens.txt",
            )
            .with_size(316_000),
            language: "auto".into(),
            use_itn: true,
            threads: 2,
            ask_before_download: cfg!(target_os = "android"),
        }
    }
}

struct Request {
    clip: AudioClip,
    reply: oneshot::Sender<Result<Transcript>>,
}

pub struct LocalTranscriptionManager {
    requests: mpsc::Sender<Request>,
    status: watch::Receiver<ModelStatus>,
    consent: Arc<Consent>,
}

impl LocalTranscriptionManager {
    /// Start the model task: download and load in the background, then serve
    /// requests. Returns immediately; must be called inside a tokio runtime.
    pub fn start(config: TranscriberConfig) -> Self {
        Self::launch(config, None)
    }

    /// Like [`LocalTranscriptionManager::start`], with the language that the user has set,
    /// also when it changes later.
    pub fn start_with(config: TranscriberConfig, settings: watch::Receiver<Settings>) -> Self {
        Self::launch(config, Some(settings))
    }

    fn launch(config: TranscriberConfig, settings: Option<watch::Receiver<Settings>>) -> Self {
        let (status_tx, status) = watch::channel(ModelStatus::Pending);
        let (requests, rx) = mpsc::channel(16);
        let consent = Arc::new(Consent::new(config.ask_before_download));
        tokio::spawn(run(config, settings, consent.clone(), status_tx, rx));
        Self { requests, status, consent }
    }
}

#[async_trait]
impl TranscriptionManager for LocalTranscriptionManager {
    async fn status(&self) -> ModelStatus {
        self.status.borrow().clone()
    }

    async fn download(&self) -> Result<()> {
        self.consent.give();
        Ok(())
    }

    async fn wait_ready(&self) -> Result<()> {
        wait_ready(self.status.clone(), SERVICE).await
    }

    async fn transcribe(&self, clip: AudioClip) -> Result<Transcript> {
        if clip.sample_rate == 0 {
            return Err(Error::Audio("sample rate is 0".into()));
        }
        check_downloaded(&self.status.borrow())?;
        let (reply, rx) = oneshot::channel();
        self.requests
            .send(Request { clip, reply })
            .await
            .map_err(|_| Error::ServiceStopped(SERVICE))?;
        rx.await.map_err(|_| Error::ServiceStopped(SERVICE))?
    }
}

async fn run(
    mut config: TranscriberConfig,
    settings: Option<watch::Receiver<Settings>>,
    consent: Arc<Consent>,
    status: watch::Sender<ModelStatus>,
    mut requests: mpsc::Receiver<Request>,
) {
    // Resolves once the settings have another language.
    let changed = |language: String| {
        let settings = settings.clone();
        async move {
            if let Some(mut settings) = settings {
                let differs = |s: &Settings| s.transcription.language != language;
                if settings.wait_for(differs).await.is_ok() {
                    return;
                }
            }
            std::future::pending().await
        }
    };
    loop {
        if let Some(settings) = &settings {
            config.language = settings.borrow().transcription.language.clone();
        }
        let loaded = load(&config, &consent, &status).await;
        let again = consent.try_again();
        let recognizer = match loaded {
            Ok(recognizer) => {
                status.send_replace(ModelStatus::Ready);
                Ok(Arc::new(recognizer))
            }
            Err(e) => {
                tracing::error!("transcriber failed to load: {e}");
                let error = e.to_string();
                status.send_replace(ModelStatus::Failed { error: error.clone() });
                Err(error)
            }
        };
        let mut again = std::pin::pin!(again);
        let mut changed = std::pin::pin!(changed(config.language.clone()));
        loop {
            let request = tokio::select! {
                biased;
                () = &mut changed => break,
                () = &mut again, if recognizer.is_err() => break,
                request = requests.recv() => request,
            };
            let Some(Request { clip, reply }) = request else {
                return;
            };
            let result = match &recognizer {
                Ok(recognizer) => {
                    let recognizer = recognizer.clone();
                    tokio::task::spawn_blocking(move || transcribe(&recognizer, clip))
                        .await
                        .unwrap_or_else(|e| Err(Error::Transcription(e.to_string())))
                }
                Err(e) => Err(Error::ModelUnavailable(e.clone())),
            };
            let _ = reply.send(result);
        }
        status.send_replace(ModelStatus::Pending);
    }
}

async fn load(
    config: &TranscriberConfig,
    consent: &Consent,
    status: &watch::Sender<ModelStatus>,
) -> Result<OfflineRecognizer> {
    let files = [config.model.clone(), config.tokens.clone()];
    let never = std::future::pending();
    let paths = consent.ensure_files(&files, &config.model_dir, status, never).await;
    let paths = paths.expect("never stopped")?;
    status.send_replace(ModelStatus::Loading);

    let mut recognizer_config = OfflineRecognizerConfig::default();
    recognizer_config.model_config.sense_voice = OfflineSenseVoiceModelConfig {
        model: Some(paths[0].to_string_lossy().into_owned()),
        language: Some(config.language.clone()),
        use_itn: config.use_itn,
    };
    recognizer_config.model_config.tokens = Some(paths[1].to_string_lossy().into_owned());
    recognizer_config.model_config.num_threads = config.threads.max(1);
    recognizer_config.model_config.provider = Some("cpu".into());

    tokio::task::spawn_blocking(move || {
        OfflineRecognizer::create(&recognizer_config).ok_or_else(|| {
            Error::Transcription("sherpa-onnx could not create the SenseVoice recognizer".into())
        })
    })
    .await
    .map_err(|e| Error::Transcription(e.to_string()))?
}

fn transcribe(recognizer: &OfflineRecognizer, clip: AudioClip) -> Result<Transcript> {
    let stream = recognizer.create_stream();
    stream.accept_waveform(clip.sample_rate as i32, &clip.samples);
    recognizer.decode(&stream);
    let result = stream
        .get_result()
        .ok_or_else(|| Error::Transcription("no result".into()))?;
    // SenseVoice reports the language as a tag such as `<|en|>`.
    let language = result
        .lang
        .trim_start_matches("<|")
        .trim_end_matches("|>")
        .to_owned();
    Ok(Transcript {
        text: result.text.trim().to_owned(),
        language: (!language.is_empty()).then_some(language),
        tokens: result.tokens,
        timestamps: result.timestamps,
    })
}
