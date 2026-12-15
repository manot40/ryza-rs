//! Voice playback controller and recorded-clip lip-sync driver.
//!
//! [`VoicePlayer`] loads recorded `voicebank` clips (audio + optional
//! `.env.json` envelope) or synthesized TTS bytes, decodes them at the
//! mixer's sample rate, installs the envelope on [`shared::LipSyncBus`]
//! when present, and hands the [`Clip`] to a [`VoiceSink`] (the 4-bus
//! mixer in production). [`EnvelopeDriver`] wraps the timestamped
//! envelope lookup so recorded speech drives the avatar mouth from exact
//! playback-time loudness values.

use std::path::Path;

use shared::{AssetError, AssetStore, Envelope, LipSyncBus};
use thiserror::Error;

use super::decoder::{AudioDecodeError, decode_bytes};
use super::mixer::Clip;
use crate::tts::voicebank::{asset_rel_path, load_envelope};

/// Output target for voice audio (the mixer in production, a recorder in
/// tests).
pub trait VoiceSink: Send + Sync {
    /// Replaces the current exclusive Voice-bus clip.
    ///
    /// # Errors
    ///
    /// Returns [`VoicePlayerError::Output`] when the sink rejects the clip
    /// (for example a full command queue).
    fn play_voice(&self, clip: Clip) -> Result<(), VoicePlayerError>;

    /// Stops the active voice clip immediately.
    fn stop_voice(&self);

    /// True while a voice clip is playing.
    fn is_voice_speaking(&self) -> bool;
}

/// Voice player failures.
#[derive(Debug, Error)]
pub enum VoicePlayerError {
    /// Asset lookup failed.
    #[error("voice asset error: {0}")]
    Asset(#[from] AssetError),
    /// Decoding the clip failed.
    #[error("audio decode failed: {0}")]
    Decode(#[from] AudioDecodeError),
    /// The output sink rejected the clip.
    #[error("voice output error: {0}")]
    Output(String),
}

/// Result alias for voice player operations.
pub type VoicePlayerResult<T> = Result<T, VoicePlayerError>;

/// Playback-rate / gain modifiers ported from legacy `MODE_PLAY_FX`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlaybackFx {
    /// Playback-rate multiplier.
    pub rate: f32,
    /// Linear gain multiplier.
    pub gain: f32,
}

impl Default for PlaybackFx {
    fn default() -> Self {
        Self {
            rate: 1.0,
            gain: 1.0,
        }
    }
}

impl PlaybackFx {
    /// Returns the playback modifiers for a conversation mode
    /// (`asmr` slows and softens; `immersive` slightly slows; others are
    /// unity).
    #[must_use]
    pub fn for_mode(mode: &str) -> Self {
        match mode {
            "asmr" => Self {
                rate: 0.93,
                gain: 0.82,
            },
            "immersive" => Self {
                rate: 0.97,
                gain: 0.95,
            },
            _ => Self::default(),
        }
    }
}

/// Drives [`LipSyncBus`] from a recorded clip's timestamped `.env.json`
/// loudness envelope.
#[derive(Debug, Clone)]
pub struct EnvelopeDriver {
    bus: LipSyncBus,
}

impl EnvelopeDriver {
    /// Wraps a lip-sync bus.
    #[must_use]
    pub fn new(bus: LipSyncBus) -> Self {
        Self { bus }
    }

    /// Begins envelope-driven lip-sync (`Some`) or clears any installed
    /// envelope (`None`) so live Voice-bus RMS takes over.
    pub fn begin(&self, envelope: Option<Envelope>) {
        match envelope {
            Some(envelope) => self.bus.set_envelope(envelope),
            None => self.bus.clear_envelope(),
        }
    }

    /// Ends envelope-driven lip-sync.
    pub fn end(&self) {
        self.bus.clear_envelope();
    }

    /// Envelope loudness at `elapsed_ms` along the clip timeline, if an
    /// envelope is installed.
    #[must_use]
    pub fn sample_at(&self, elapsed_ms: u64) -> Option<f32> {
        self.bus.envelope_rms_at(elapsed_ms)
    }

    /// Effective loudness for the avatar mouth: the installed envelope
    /// while a recorded clip plays, otherwise the live Voice-bus RMS.
    #[must_use]
    pub fn effective_rms(&self) -> f32 {
        self.bus.effective_rms()
    }

    /// Underlying lip-sync bus.
    #[must_use]
    pub fn bus(&self) -> &LipSyncBus {
        &self.bus
    }
}

/// Outcome of starting a recorded clip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedPlayback {
    /// Catalog or asset path that was played.
    pub clip_path: String,
    /// True when a companion `.env.json` envelope drove lip-sync.
    pub has_envelope: bool,
    /// Decoded clip duration in milliseconds.
    pub duration_ms: u64,
    /// Decoded clip length in frames.
    pub frames: usize,
}

/// Voice playback controller for recorded clips and synthesized TTS.
pub struct VoicePlayer {
    assets: std::sync::Arc<dyn AssetStore>,
    sink: std::sync::Arc<dyn VoiceSink>,
    lipsync: LipSyncBus,
    envelopes: EnvelopeDriver,
    sample_rate: u32,
}

impl VoicePlayer {
    /// Creates a player decoding clips at `sample_rate` and sending them
    /// to `sink`.
    #[must_use]
    pub fn new(
        assets: std::sync::Arc<dyn AssetStore>,
        sink: std::sync::Arc<dyn VoiceSink>,
        lipsync: LipSyncBus,
        sample_rate: u32,
    ) -> Self {
        let envelopes = EnvelopeDriver::new(lipsync.clone());
        Self {
            assets,
            sink,
            lipsync,
            envelopes,
            sample_rate: sample_rate.max(1),
        }
    }

    /// The shared lip-sync bus.
    #[must_use]
    pub fn lipsync_bus(&self) -> &LipSyncBus {
        &self.lipsync
    }

    /// Envelope driver controlling recorded-clip lip-sync.
    #[must_use]
    pub fn envelope_driver(&self) -> &EnvelopeDriver {
        &self.envelopes
    }

    /// True while the sink reports active voice playback.
    #[must_use]
    pub fn is_speaking(&self) -> bool {
        self.sink.is_voice_speaking()
    }

    /// Loads a recorded clip and its optional companion `.env.json`
    /// envelope from the asset store, then starts playback.
    ///
    /// # Errors
    ///
    /// Returns [`VoicePlayerError::Asset`] when the clip audio is missing,
    /// [`VoicePlayerError::Decode`] for malformed audio, and
    /// [`VoicePlayerError::Output`] when the sink rejects the clip.
    pub fn play_recorded(&self, clip_path: &str) -> VoicePlayerResult<RecordedPlayback> {
        let audio = self.assets.read(asset_rel_path(clip_path))?;
        let envelope = match load_envelope(self.assets.as_ref(), clip_path) {
            Ok(envelope) => envelope,
            Err(error) => {
                tracing::warn!(%error, clip = clip_path, "ignoring unreadable voice envelope");
                None
            }
        };
        let has_envelope = envelope.is_some();
        let clip = self.play_audio(
            &audio,
            extension_of(clip_path),
            envelope,
            PlaybackFx::default(),
        )?;
        Ok(RecordedPlayback {
            clip_path: clip_path.to_owned(),
            has_envelope,
            duration_ms: clip.duration_ms(),
            frames: clip.frames(),
        })
    }

    /// Decodes and plays synthesized TTS bytes (clearing any installed
    /// recorded-clip envelope so live Voice-bus RMS drives lip-sync).
    ///
    /// # Errors
    ///
    /// Returns [`VoicePlayerError::Decode`] for malformed audio and
    /// [`VoicePlayerError::Output`] when the sink rejects the clip.
    pub fn play_synthesized(
        &self,
        audio: &[u8],
        extension: Option<&str>,
        fx: PlaybackFx,
    ) -> VoicePlayerResult<Clip> {
        self.play_audio(audio, extension, None, fx)
    }

    /// Stops voice playback and clears envelope-driven lip-sync.
    pub fn stop(&self) {
        self.sink.stop_voice();
        self.envelopes.end();
        self.lipsync.set_rms(0.0);
    }

    fn play_audio(
        &self,
        audio: &[u8],
        extension: Option<&str>,
        envelope: Option<Envelope>,
        fx: PlaybackFx,
    ) -> VoicePlayerResult<Clip> {
        let decoded = decode_bytes(audio, extension, self.sample_rate)?;
        let mut clip = Clip::new(decoded);
        if (fx.gain - 1.0).abs() > f32::EPSILON {
            clip = clip.with_gain(fx.gain);
        }
        if (fx.rate - 1.0).abs() > f32::EPSILON {
            clip = clip.with_rate(fx.rate);
        }
        self.envelopes.begin(envelope);
        if let Err(error) = self.sink.play_voice(clip.clone()) {
            self.envelopes.end();
            return Err(error);
        }
        Ok(clip)
    }
}

fn extension_of(path: &str) -> Option<&str> {
    Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    struct MemStore {
        files: BTreeMap<String, Vec<u8>>,
    }

    impl MemStore {
        fn new() -> Self {
            Self {
                files: BTreeMap::new(),
            }
        }

        fn insert(&mut self, path: &str, bytes: impl Into<Vec<u8>>) {
            self.files.insert(path.to_owned(), bytes.into());
        }
    }

    impl AssetStore for MemStore {
        fn read(&self, rel: &str) -> shared::AssetResult<Vec<u8>> {
            self.files
                .get(rel)
                .cloned()
                .ok_or_else(|| AssetError::NotFound(rel.to_owned()))
        }

        fn resolve(&self, rel: &str) -> shared::AssetResult<PathBuf> {
            if self.files.contains_key(rel) {
                Ok(PathBuf::from(rel))
            } else {
                Err(AssetError::NotFound(rel.to_owned()))
            }
        }
    }

    #[derive(Default)]
    struct RecordingSink {
        clips: Mutex<Vec<Clip>>,
        speaking: AtomicBool,
    }

    impl VoiceSink for RecordingSink {
        fn play_voice(&self, clip: Clip) -> Result<(), VoicePlayerError> {
            self.clips.lock().expect("clips lock").push(clip);
            self.speaking.store(true, Ordering::Release);
            Ok(())
        }

        fn stop_voice(&self) {
            self.speaking.store(false, Ordering::Release);
        }

        fn is_voice_speaking(&self) -> bool {
            self.speaking.load(Ordering::Acquire)
        }
    }

    fn wav_bytes(sample_rate: u32, channels: u16, samples: &[i16]) -> Vec<u8> {
        let data_size = u32::try_from(samples.len() * 2).expect("fixture size fits u32");
        let block_align = channels * 2;
        let byte_rate = sample_rate * u32::from(channels) * 2;
        let mut out = Vec::with_capacity(44 + samples.len() * 2);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_size).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16_u32.to_le_bytes());
        out.extend_from_slice(&1_u16.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&byte_rate.to_le_bytes());
        out.extend_from_slice(&block_align.to_le_bytes());
        out.extend_from_slice(&16_u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_size.to_le_bytes());
        for sample in samples {
            out.extend_from_slice(&sample.to_le_bytes());
        }
        out
    }

    #[test]
    fn play_recorded_loads_envelope_and_drives_lipsync_from_timestamps() {
        let sink = Arc::new(RecordingSink::default());
        let bus = LipSyncBus::new();
        let mut store = MemStore::new();
        let wav = wav_bytes(8_000, 1, &[8192_i16; 80]);
        store.insert("audio/voice/sample.wav", wav);
        store.insert(
            "audio/voice/sample.env.json",
            br#"{"durationMs":100,"windowMs":20.0,"envelope":[0.6,0.4,0.8,1.0,0.2]}"#.to_vec(),
        );
        let assets: Arc<dyn AssetStore> = Arc::new(store);
        let player = VoicePlayer::new(assets, sink.clone(), bus.clone(), 8_000);

        let outcome = player
            .play_recorded("assets/audio/voice/sample.wav")
            .expect("play recorded");
        assert!(outcome.has_envelope);
        assert_eq!(outcome.frames, 80);
        assert_eq!(outcome.duration_ms, 10);
        assert_eq!(sink.clips.lock().expect("clips").len(), 1);
        assert!(player.is_speaking());

        let driver = player.envelope_driver();
        assert_eq!(driver.sample_at(0), Some(0.6));
        assert_eq!(driver.sample_at(25), Some(0.4));
        assert_eq!(driver.sample_at(45), Some(0.8));
        assert_eq!(driver.sample_at(85), Some(0.2));
        // Past the envelope duration, sample_at returns None so live Voice RMS resumes.
        assert_eq!(driver.sample_at(200), None);
        assert_eq!(bus.envelope_rms_at(0), Some(0.6));
        assert!(driver.effective_rms() > 0.0);

        player.stop();
        assert!(!player.is_speaking());
        assert_eq!(driver.sample_at(0), None);
        assert_eq!(bus.rms(), 0.0);
    }

    #[test]
    fn play_synthesized_clears_envelope_and_applies_mode_fx() {
        let mut store = MemStore::new();
        let wav = wav_bytes(8_000, 1, &[4096_i16; 40]);
        store.insert("audio/voice/sample.wav", wav.clone());
        store.insert(
            "audio/voice/sample.env.json",
            br#"{"windowMs":20.0,"envelope":[0.5]}"#.to_vec(),
        );
        let assets: Arc<dyn AssetStore> = Arc::new(store);
        let sink = Arc::new(RecordingSink::default());
        let bus = LipSyncBus::new();
        let player = VoicePlayer::new(assets, sink.clone(), bus, 8_000);

        player
            .play_recorded("assets/audio/voice/sample.wav")
            .expect("play recorded");
        assert!(player.envelope_driver().sample_at(0).is_some());

        let clip = player
            .play_synthesized(&wav, Some("wav"), PlaybackFx::for_mode("asmr"))
            .expect("play synthesized");
        assert_eq!(clip.gain(), 0.82);
        assert_eq!(clip.rate(), 0.93);
        assert_eq!(clip.frames(), 40);
        assert_eq!(player.envelope_driver().sample_at(0), None);
        assert_eq!(sink.clips.lock().expect("clips").len(), 2);
    }

    #[test]
    fn play_recorded_without_envelope_reports_missing_envelope() {
        let mut store = MemStore::new();
        store.insert("audio/voice/plain.wav", wav_bytes(8_000, 1, &[0_i16; 16]));
        let assets: Arc<dyn AssetStore> = Arc::new(store);
        let sink = Arc::new(RecordingSink::default());
        let bus = LipSyncBus::new();
        let player = VoicePlayer::new(assets, sink, bus, 8_000);

        let outcome = player
            .play_recorded("assets/audio/voice/plain.wav")
            .expect("play plain");
        assert!(!outcome.has_envelope);
        assert_eq!(player.envelope_driver().sample_at(0), None);
        assert_eq!(player.lipsync_bus().rms(), 0.0);
    }

    #[test]
    fn play_recorded_missing_audio_reports_asset_error() {
        let assets: Arc<dyn AssetStore> = Arc::new(MemStore::new());
        let sink = Arc::new(RecordingSink::default());
        let player = VoicePlayer::new(assets, sink, LipSyncBus::new(), 8_000);
        let result = player.play_recorded("assets/audio/voice/missing.m4a");
        assert!(matches!(result, Err(VoicePlayerError::Asset(_))));
    }

    #[test]
    fn mode_play_fx_matches_legacy_modifiers() {
        assert_eq!(
            PlaybackFx::for_mode("asmr"),
            PlaybackFx {
                rate: 0.93,
                gain: 0.82
            }
        );
        assert_eq!(
            PlaybackFx::for_mode("immersive"),
            PlaybackFx {
                rate: 0.97,
                gain: 0.95
            }
        );
        assert_eq!(PlaybackFx::for_mode("story"), PlaybackFx::default());
        assert_eq!(PlaybackFx::for_mode("chat"), PlaybackFx::default());
    }
}
