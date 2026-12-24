//! TranscriptionManager on sherpa-onnx + SenseVoice, and audio decoding.
//!
//! Tests marked `#[ignore]` download SenseVoice (~240 MB) and a test clip into
//! `target/test-models` on first run. Run them with
//! `cargo test -p app-core --test transcription -- --include-ignored`.

mod common;

use std::io::Cursor;

use app_core::AudioClip;

fn wav_bytes(spec: hound::WavSpec, samples: &[i16]) -> Vec<u8> {
    let mut buf = Cursor::new(Vec::new());
    let mut writer = hound::WavWriter::new(&mut buf, spec).unwrap();
    for s in samples {
        writer.write_sample(*s).unwrap();
    }
    writer.finalize().unwrap();
    buf.into_inner()
}

#[test]
fn decodes_mono_wav() {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 16_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let clip = AudioClip::from_wav_bytes(&wav_bytes(spec, &[0, 16384, -32768])).unwrap();
    assert_eq!(clip.sample_rate, 16_000);
    assert_eq!(clip.samples, vec![0.0, 0.5, -1.0]);
}

#[test]
fn mixes_stereo_down_to_mono() {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 44_100,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let clip = AudioClip::from_wav_bytes(&wav_bytes(spec, &[16384, 0, -16384, -16384])).unwrap();
    assert_eq!(clip.sample_rate, 44_100);
    assert_eq!(clip.samples, vec![0.25, -0.5]);
    assert!((clip.duration_secs() - 2.0 / 44_100.0).abs() < 1e-9);
}

#[test]
fn rejects_non_wav_bytes() {
    assert!(matches!(
        AudioClip::from_wav_bytes(b"not a wav file"),
        Err(app_core::Error::Audio(_))
    ));
}

#[test]
fn converts_i16_samples() {
    let clip = AudioClip::from_i16(&[0, 16384], 8000);
    assert_eq!(clip.samples, vec![0.0, 0.5]);
}

#[cfg(feature = "transcription")]
mod model {
    use std::sync::Arc;
    use std::time::Duration;

    use app_core::models::ensure_files;
    use app_core::transcription::{LocalTranscriptionManager, TranscriberConfig};
    use app_core::{AudioClip, Error, ModelFile, ModelStatus, TranscriptionManager};
    use tokio::sync::{watch, OnceCell};

    use super::common;

    async fn transcriber() -> Arc<LocalTranscriptionManager> {
        static T: OnceCell<Arc<LocalTranscriptionManager>> = OnceCell::const_new();
        let t = T
            .get_or_init(|| async {
                Arc::new(LocalTranscriptionManager::start(TranscriberConfig::new(
                    common::model_dir(),
                )))
            })
            .await
            .clone();
        tokio::time::timeout(Duration::from_secs(1800), t.wait_ready())
            .await
            .expect("model ready within 30 minutes")
            .expect("model loads");
        assert_eq!(t.status().await, ModelStatus::Ready);
        t
    }

    /// SenseVoice's English sample clip (16 kHz mono).
    async fn english_wav() -> Vec<u8> {
        let file = ModelFile::new(
            "https://huggingface.co/csukuangfj/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17/resolve/main/test_wavs/en.wav",
            "test-audio/sense-voice-en.wav",
        );
        let (status, _) = watch::channel(ModelStatus::Pending);
        let paths = ensure_files(&[file], &common::model_dir(), &status)
            .await
            .unwrap();
        std::fs::read(&paths[0]).unwrap()
    }

    fn assert_english_sample(text: &str) {
        let lower = text.to_lowercase();
        for word in ["tribal", "chieftain", "boy", "pieces"] {
            assert!(lower.contains(word), "missing {word:?} in {text:?}");
        }
    }

    #[tokio::test]
    async fn failed_download_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = TranscriberConfig::new(dir.path());
        config.model = ModelFile::new(common::DEAD_URL, "missing.onnx");
        let t = LocalTranscriptionManager::start(config);
        assert!(matches!(t.wait_ready().await, Err(Error::ModelUnavailable(_))));
        assert!(matches!(t.status().await, ModelStatus::Failed { .. }));
        assert!(matches!(
            t.transcribe(AudioClip::new(vec![0.0; 1600], 16_000)).await,
            Err(Error::ModelUnavailable(_))
        ));
    }

    #[test]
    #[ignore = "downloads a ~240 MB model"]
    fn transcribes_wav_bytes() {
        common::block_on(async {
            let t = transcriber().await;
            let transcript = t.transcribe_wav(english_wav().await).await.unwrap();
            assert_english_sample(&transcript.text);
            assert_eq!(transcript.language.as_deref(), Some("en"));
            assert!(!transcript.tokens.is_empty());
        })
    }

    #[test]
    #[ignore = "downloads a ~240 MB model"]
    fn transcribes_resampled_clip() {
        common::block_on(async {
            let t = transcriber().await;
            let clip = AudioClip::from_wav_bytes(&english_wav().await).unwrap();
            assert_eq!(clip.sample_rate, 16_000);
            // Upsample to 48 kHz (linear interpolation); the recognizer
            // resamples back to what the model expects.
            let mut samples = Vec::with_capacity(clip.samples.len() * 3);
            for pair in clip.samples.windows(2) {
                for k in 0..3 {
                    samples.push(pair[0] + (pair[1] - pair[0]) * k as f32 / 3.0);
                }
            }
            let transcript = t.transcribe(AudioClip::new(samples, 48_000)).await.unwrap();
            assert_english_sample(&transcript.text);
        })
    }

    #[test]
    #[ignore = "downloads a ~240 MB model"]
    fn silence_gives_little_or_no_text() {
        common::block_on(async {
            let t = transcriber().await;
            let transcript = t
                .transcribe(AudioClip::new(vec![0.0; 16_000], 16_000))
                .await
                .unwrap();
            assert!(transcript.text.len() < 10, "{:?}", transcript.text);
        })
    }

    #[test]
    #[ignore = "downloads a ~240 MB model"]
    fn concurrent_requests_all_complete() {
        common::block_on(async {
            let t = transcriber().await;
            let wav = english_wav().await;
            let tasks: Vec<_> = (0..3)
                .map(|_| {
                    let (t, wav) = (t.clone(), wav.clone());
                    tokio::spawn(async move { t.transcribe_wav(wav).await })
                })
                .collect();
            for task in tasks {
                assert_english_sample(&task.await.unwrap().unwrap().text);
            }
        })
    }

    #[tokio::test]
    async fn zero_sample_rate_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = TranscriberConfig::new(dir.path());
        config.model = ModelFile::new(common::DEAD_URL, "missing.onnx");
        let t = LocalTranscriptionManager::start(config);
        assert!(matches!(
            t.transcribe(AudioClip::new(vec![0.0], 0)).await,
            Err(Error::Audio(_))
        ));
    }
}
