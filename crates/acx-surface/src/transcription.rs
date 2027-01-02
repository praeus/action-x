//! Speech to text.

use std::io::Cursor;
use std::path::Path;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::{Error, ModelStatus, Result};

/// Mono audio as floating point samples in `[-1, 1]`. Any sample rate works;
/// it is resampled to what the model needs.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AudioClip {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
}

impl AudioClip {
    pub fn new(samples: Vec<f32>, sample_rate: u32) -> Self {
        Self {
            samples,
            sample_rate,
        }
    }

    /// From 16-bit PCM samples.
    pub fn from_i16(samples: &[i16], sample_rate: u32) -> Self {
        Self::new(
            samples.iter().map(|&s| s as f32 / 32768.0).collect(),
            sample_rate,
        )
    }

    /// Decode a WAV file's bytes (PCM 8/16/24/32-bit or float). Multi-channel
    /// audio is mixed down to mono.
    pub fn from_wav_bytes(bytes: &[u8]) -> Result<Self> {
        Self::from_wav_reader(
            hound::WavReader::new(Cursor::new(bytes)).map_err(|e| Error::Audio(e.to_string()))?,
        )
    }

    pub fn from_wav_file(path: impl AsRef<Path>) -> Result<Self> {
        Self::from_wav_reader(
            hound::WavReader::open(path).map_err(|e| Error::Audio(e.to_string()))?,
        )
    }

    fn from_wav_reader<R: std::io::Read>(reader: hound::WavReader<R>) -> Result<Self> {
        let spec = reader.spec();
        let audio_err = |e: hound::Error| Error::Audio(e.to_string());
        let interleaved: Vec<f32> = match spec.sample_format {
            hound::SampleFormat::Float => reader
                .into_samples::<f32>()
                .collect::<Result<_, _>>()
                .map_err(audio_err)?,
            hound::SampleFormat::Int => {
                let scale = 1.0 / (1u64 << (spec.bits_per_sample - 1)) as f32;
                reader
                    .into_samples::<i32>()
                    .map(|s| s.map(|s| s as f32 * scale))
                    .collect::<Result<_, _>>()
                    .map_err(audio_err)?
            }
        };
        let channels = spec.channels.max(1) as usize;
        let samples = if channels == 1 {
            interleaved
        } else {
            interleaved
                .chunks(channels)
                .map(|frame| frame.iter().sum::<f32>() / frame.len() as f32)
                .collect()
        };
        Ok(Self::new(samples, spec.sample_rate))
    }

    pub fn duration_secs(&self) -> f32 {
        if self.sample_rate == 0 {
            0.0
        } else {
            self.samples.len() as f32 / self.sample_rate as f32
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct Transcript {
    pub text: String,
    /// Detected language code (such as `en`), when the model reports one.
    pub language: Option<String>,
    /// Token pieces, with their start times in seconds when available.
    pub tokens: Vec<String>,
    pub timestamps: Option<Vec<f32>>,
}

#[async_trait]
pub trait TranscriptionManager: Send + Sync {
    /// Where the model is in downloading and loading.
    async fn status(&self) -> ModelStatus;

    /// Download the model, if its status is `NotDownloaded`. The user has to have agreed.
    /// Tries again if it is `Failed`.
    async fn download(&self) -> Result<()> {
        Ok(())
    }

    /// Resolve once the model is ready; fail if it could not be loaded, or waits for the
    /// user to agree to its download.
    async fn wait_ready(&self) -> Result<()>;

    /// Transcribe a clip. Waits for the model if it is still loading.
    async fn transcribe(&self, clip: AudioClip) -> Result<Transcript>;

    /// Transcribe the bytes of a WAV file.
    async fn transcribe_wav(&self, wav: Vec<u8>) -> Result<Transcript> {
        let clip = AudioClip::from_wav_bytes(&wav)?;
        self.transcribe(clip).await
    }
}

/// Stand-in used when transcription is disabled (by config or cargo feature).
pub struct UnavailableTranscriber(pub String);

#[async_trait]
impl TranscriptionManager for UnavailableTranscriber {
    async fn status(&self) -> ModelStatus {
        ModelStatus::Failed {
            error: self.0.clone(),
        }
    }

    async fn wait_ready(&self) -> Result<()> {
        Err(Error::ModelUnavailable(self.0.clone()))
    }

    async fn transcribe(&self, _: AudioClip) -> Result<Transcript> {
        Err(Error::ModelUnavailable(self.0.clone()))
    }
}
