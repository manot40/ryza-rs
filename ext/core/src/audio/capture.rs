//! Microphone capture, adaptive VAD, echo suppression, WAV encoding, and
//! Whisper-compatible STT upload.
//!
//! Ports the capture/upload half of `legacy/src/lib/audio/stt.ts`,
//! `legacy/src/lib/audio/echo.ts`,
//! `legacy/src/lib/audio/voice-input.svelte.ts`, and
//! `legacy/src/lib/api/stt.ts` to a native `cpal` + `reqwest` pipeline.
//!
//! The `cpal` input callback only downmixes to mono and pushes samples into a
//! lock-free ring buffer (or updates atomics); resampling, VAD, echo gating,
//! WAV encoding, and upload all run off the audio callback thread.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

#[cfg(target_os = "android")]
use std::sync::atomic::AtomicU8;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use nsh_core::prelude::{AnimatedRef, Stop, spawn, timer};
use ringbuf::traits::{Consumer, Producer, Split};
use ringbuf::{HeapCons, HeapProd, HeapRb};
use thiserror::Error;

/// Target sample rate for VAD framing, WAV encoding, and STT upload.
pub const TARGET_RATE: u32 = 16_000;
/// VAD analysis frame duration in milliseconds.
pub const FRAME_MS: u64 = 50;
/// Samples per 50 ms VAD analysis frame at [`TARGET_RATE`] (800).
pub const FRAME_SAMPLES: usize = 800;
/// Bootstrap onset threshold before any energy baseline exists.
pub const BOOTSTRAP_ONSET: f32 = 0.35;
/// Lower clamp for the adaptive onset threshold.
pub const MIN_ONSET: f32 = 0.20;
/// Upper clamp for the adaptive onset threshold.
pub const MAX_ONSET: f32 = 0.65;
/// Exponential moving average factor for the noise baseline.
pub const BASELINE_ALPHA: f32 = 0.05;
/// Minimum continuous voiced duration required to confirm speech onset.
pub const MIN_SPEECH_MS: u64 = 200;
/// Audio retained before a confirmed onset.
pub const PRE_ROLL_MS: u64 = 700;
/// Unvoiced duration that closes an utterance and trailing audio retained.
pub const TRAILING_MS: u64 = 400;
/// Echo release tail after the voice bus stops speaking
/// (legacy `voice-input.svelte.ts` `COOLDOWN_MS`).
pub const ECHO_RELEASE_TAIL_MS: u64 = 800;
/// Default whole-request timeout for STT uploads.
pub const DEFAULT_STT_TIMEOUT: Duration = Duration::from_secs(60);
/// Android runtime permission required to open the microphone.
pub const RECORD_AUDIO_PERMISSION: &str = "android.permission.RECORD_AUDIO";

/// Result of checking or requesting the microphone runtime permission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionStatus {
    /// Microphone access is granted.
    Granted,
    /// Microphone access was denied by the user or platform policy.
    Denied,
    /// The permission has not been requested yet.
    NotDetermined,
}

/// Lazy microphone permission gate.
///
/// Implementations are only consulted on first capture activation; nothing
/// runs at module construction or app startup.
pub trait MicPermissionGate: Send + Sync {
    /// Returns the current permission state without prompting the user.
    fn status(&self) -> PermissionStatus;

    /// Requests the permission, prompting the user when the platform allows it.
    fn request(&self) -> PermissionStatus;
}

/// Resolves `gate` lazily: a determined status is returned as-is, and
/// [`PermissionStatus::NotDetermined`] triggers one request.
#[must_use]
pub fn ensure_mic_permission(gate: &dyn MicPermissionGate) -> PermissionStatus {
    match gate.status() {
        PermissionStatus::Granted => PermissionStatus::Granted,
        PermissionStatus::NotDetermined => gate.request(),
        PermissionStatus::Denied => PermissionStatus::Denied,
    }
}

/// Platform permission gate: granted on desktop, lazy `RECORD_AUDIO` on Android.
#[derive(Debug)]
pub struct PlatformPermissionGate {
    #[cfg(target_os = "android")]
    cached: AtomicU8,
}

impl PlatformPermissionGate {
    /// Creates a gate that has not checked or requested permission yet.
    #[must_use]
    pub fn new() -> Self {
        Self {
            #[cfg(target_os = "android")]
            cached: AtomicU8::new(0),
        }
    }

    /// Opens the app's system settings page so a denied user can re-enable
    /// microphone access (Android only).
    #[cfg(target_os = "android")]
    #[must_use]
    pub fn open_settings(
        &self,
    ) -> nsh_core::element::Answer<Result<bool, nsh_core::mobile::AppSettingsError>> {
        android_permission::open_app_settings_fallback()
    }
}

impl Default for PlatformPermissionGate {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(not(target_os = "android"))]
impl MicPermissionGate for PlatformPermissionGate {
    fn status(&self) -> PermissionStatus {
        PermissionStatus::Granted
    }

    fn request(&self) -> PermissionStatus {
        PermissionStatus::Granted
    }
}

#[cfg(target_os = "android")]
impl MicPermissionGate for PlatformPermissionGate {
    fn status(&self) -> PermissionStatus {
        match self.cached.load(Ordering::Relaxed) {
            1 => PermissionStatus::Granted,
            2 => PermissionStatus::Denied,
            _ => android_permission::check_record_audio(),
        }
    }

    fn request(&self) -> PermissionStatus {
        match self.cached.load(Ordering::Relaxed) {
            1 => PermissionStatus::Granted,
            2 => PermissionStatus::Denied,
            _ => {
                let status = android_permission::request_record_audio();
                match status {
                    PermissionStatus::Granted => self.cached.store(1, Ordering::Relaxed),
                    PermissionStatus::Denied => self.cached.store(2, Ordering::Relaxed),
                    PermissionStatus::NotDetermined => {}
                }
                status
            }
        }
    }
}

/// Android JNI permission bridge placeholder.
///
/// The NSH 0.10 runtime does not expose a generic runtime permission API, so
/// this module isolates the two `ActivityCompat` JNI hooks
/// (`checkSelfPermission` / `requestPermissions`). The settings
/// fallback is wired through `nsh_core::mobile::open_app_settings`.
#[cfg(target_os = "android")]
pub mod android_permission {
    use nsh_core::element::Answer;
    use nsh_core::mobile::AppSettingsError;

    use super::PermissionStatus;

    /// Returns the runtime state of [`super::RECORD_AUDIO_PERMISSION`] via
    /// Android's `checkSelfPermission` hook.
    #[must_use]
    pub fn check_record_audio() -> PermissionStatus {
        PermissionStatus::NotDetermined
    }

    /// Requests [`super::RECORD_AUDIO_PERMISSION`] from the user via
    /// Android's `ActivityCompat.requestPermissions` hook.
    #[must_use]
    pub fn request_record_audio() -> PermissionStatus {
        PermissionStatus::Denied
    }

    /// Opens the app's system settings page as the denied-state fallback.
    #[must_use]
    pub fn open_app_settings_fallback() -> Answer<Result<bool, AppSettingsError>> {
        nsh_core::mobile::open_app_settings()
    }
}

/// Failures of microphone capture, permission gating, and STT upload.
#[derive(Debug, Error)]
pub enum CaptureError {
    /// Microphone permission is denied or was not granted.
    #[error("microphone permission denied")]
    PermissionDenied,
    /// No STT endpoint base URL is configured.
    #[error("no STT endpoint configured")]
    NoSttUrl,
    /// The audio payload handed to the STT client was empty.
    #[error("no audio to transcribe")]
    NoAudio,
    /// The provider returned a non-success HTTP status.
    #[error("http error {status}: {message}")]
    Http {
        /// HTTP status code.
        status: u16,
        /// Provider error message (or a body snippet).
        message: String,
    },
    /// Transport failure (DNS, connect, TLS, timeout, broken body).
    #[error("transport error: {0}")]
    Transport(String),
    /// The response body did not match the Whisper JSON response shape.
    #[error("invalid STT response: {0}")]
    InvalidResponse(String),
    /// Audio device, stream configuration, or worker startup failure.
    #[error("audio device error: {0}")]
    Device(String),
}

/// Computes the normalized frame loudness used by the VAD.
///
/// Matches legacy `frameLevel`: RMS scaled by `sqrt(2)` and clamped to
/// `0.0..=1.0`, so a full-scale sine wave has level `1.0`.
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    reason = "frame lengths are small (<= 800) and exact in f32"
)]
pub fn frame_level(frame: &[f32]) -> f32 {
    if frame.is_empty() {
        return 0.0;
    }
    let sum: f32 = frame.iter().map(|&sample| sample * sample).sum();
    let rms = (sum / frame.len() as f32).sqrt();
    (rms * std::f32::consts::SQRT_2).clamp(0.0, 1.0)
}

/// Averages interleaved channels into mono samples.
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    reason = "channel counts fit exactly in f32"
)]
pub fn downmix_to_mono(interleaved: &[f32], channels: usize) -> Vec<f32> {
    if channels == 0 {
        return Vec::new();
    }
    if channels == 1 {
        return interleaved.to_vec();
    }
    let scale = channels as f32;
    let mut out = Vec::with_capacity(interleaved.len() / channels);
    for frame in interleaved.chunks_exact(channels) {
        let sum: f32 = frame.iter().copied().sum();
        out.push(sum / scale);
    }
    out
}

/// Linearly resamples `input` from `from_rate` to `to_rate` (whole buffers).
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "resampling positions are non-negative and fit audio buffer sizes"
)]
pub fn resample_linear(input: &[f32], from_rate: u32, to_rate: u32) -> Vec<f32> {
    if input.is_empty() || from_rate == 0 || to_rate == 0 {
        return Vec::new();
    }
    if from_rate == to_rate {
        return input.to_vec();
    }
    let ratio = f64::from(from_rate) / f64::from(to_rate);
    let out_len = (input.len() as f64 / ratio).floor() as usize;
    let last_index = input.len() - 1;
    let mut out = Vec::with_capacity(out_len);
    for index in 0..out_len {
        let src = index as f64 * ratio;
        let lower = src.floor() as usize;
        let fraction = (src - lower as f64) as f32;
        let a = input[lower.min(last_index)];
        let b = input[(lower + 1).min(last_index)];
        out.push(a + (b - a) * fraction);
    }
    out
}

/// Stateful linear resampler for streaming chunks from `cpal` input.
#[derive(Debug, Clone)]
pub struct StreamingResampler {
    step: f64,
    cursor: f64,
}

impl StreamingResampler {
    /// Creates a resampler converting `from_rate` to `to_rate`.
    #[must_use]
    pub fn new(from_rate: u32, to_rate: u32) -> Self {
        let step = if from_rate == 0 || to_rate == 0 {
            1.0
        } else {
            f64::from(from_rate) / f64::from(to_rate)
        };
        Self { step, cursor: 0.0 }
    }

    /// Resamples `input`, appending converted samples to `out`.
    #[expect(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "resampling positions are non-negative and fit audio buffer sizes"
    )]
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if input.is_empty() {
            return;
        }
        let len = input.len();
        let last_index = len - 1;
        while self.cursor < len as f64 {
            let lower = self.cursor.floor() as usize;
            let fraction = (self.cursor - lower as f64) as f32;
            let a = input[lower.min(last_index)];
            let b = input[(lower + 1).min(last_index)];
            out.push(a + (b - a) * fraction);
            self.cursor += self.step;
        }
        self.cursor = (self.cursor - len as f64).max(0.0);
    }
}

/// Downmixes and linearly resamples interleaved device PCM to 16 kHz mono.
#[must_use]
pub fn to_16khz_mono(interleaved: &[f32], channels: usize, sample_rate: u32) -> Vec<f32> {
    let mono = downmix_to_mono(interleaved, channels);
    resample_linear(&mono, sample_rate, TARGET_RATE)
}

/// Converts a float sample in `-1.0..=1.0` to signed 16-bit PCM, clamping
/// out-of-range values like legacy `legacy/src/lib/audio/stt.ts` `int16`.
#[expect(
    clippy::cast_possible_truncation,
    reason = "clamped sample is already within the i16 range"
)]
fn f32_to_i16(sample: f32) -> i16 {
    let clamped = sample.clamp(-1.0, 1.0);
    if clamped < 0.0 {
        (clamped * 32_768.0) as i16
    } else {
        (clamped * 32_767.0) as i16
    }
}

fn encode_wav(samples: &[f32], sample_rate: u32) -> Vec<u8> {
    let data_len = u32::try_from(samples.len().saturating_mul(2)).unwrap_or(u32::MAX);
    let mut out = Vec::with_capacity(44 + samples.len().saturating_mul(2));
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&36_u32.saturating_add(data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&sample_rate.saturating_mul(2).to_le_bytes());
    out.extend_from_slice(&2_u16.to_le_bytes());
    out.extend_from_slice(&16_u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for &sample in samples {
        out.extend_from_slice(&f32_to_i16(sample).to_le_bytes());
    }
    out
}

/// Encodes mono samples at [`TARGET_RATE`] as a 16-bit PCM WAV file in memory.
#[must_use]
pub fn encode_wav_16khz_mono(samples: &[f32]) -> Vec<u8> {
    encode_wav(samples, TARGET_RATE)
}

/// A VAD state transition emitted for one frame.
#[derive(Debug, Clone, PartialEq)]
pub enum VadEvent {
    /// No state transition on this frame.
    None,
    /// Speech onset confirmed after [`MIN_SPEECH_MS`] of voiced frames.
    Onset,
    /// Utterance finished; payload is mono PCM at [`TARGET_RATE`].
    Utterance(Vec<f32>),
}

/// Adaptive baseline-energy voice activity detector.
///
/// Mirrors `legacy/src/lib/audio/stt.ts` (`feedLevel`/`pushFrame`):
/// - an exponential noise baseline tracks non-speech energy,
/// - onset threshold is `clamp(baseline * 2.2, MIN_ONSET, MAX_ONSET)` or
///   [`BOOTSTRAP_ONSET`] before any baseline exists,
/// - onset requires [`MIN_SPEECH_MS`] of continuous voiced frames,
/// - [`PRE_ROLL_MS`] of audio before onset is kept, and
/// - an utterance closes after [`TRAILING_MS`] of unvoiced frames.
#[derive(Debug)]
pub struct VoiceActivityDetector {
    baseline: f32,
    speaking: bool,
    voiced_since_ms: Option<u64>,
    silent_since_ms: Option<u64>,
    pre_roll: VecDeque<f32>,
    pre_roll_cap: usize,
    utterance: Vec<f32>,
}

impl VoiceActivityDetector {
    /// Creates a detector with zero baseline and empty pre-roll/utterance buffers.
    #[must_use]
    #[expect(
        clippy::cast_possible_truncation,
        reason = "VAD frame counts are far below usize::MAX"
    )]
    pub fn new() -> Self {
        let pre_roll_frames = (PRE_ROLL_MS.div_ceil(FRAME_MS)) as usize;
        let min_speech_frames = (MIN_SPEECH_MS.div_ceil(FRAME_MS)) as usize;
        let pre_roll_cap = (pre_roll_frames + min_speech_frames + 1) * FRAME_SAMPLES;
        Self {
            baseline: 0.0,
            speaking: false,
            voiced_since_ms: None,
            silent_since_ms: None,
            pre_roll: VecDeque::with_capacity(pre_roll_cap),
            pre_roll_cap,
            utterance: Vec::new(),
        }
    }

    /// Current noise baseline.
    #[must_use]
    pub fn baseline(&self) -> f32 {
        self.baseline
    }

    /// Whether an utterance is currently being captured.
    #[must_use]
    pub fn is_speaking(&self) -> bool {
        self.speaking
    }

    /// Drops any in-progress utterance and its pre-roll without touching the
    /// learned baseline.
    pub fn cancel_utterance(&mut self) {
        self.speaking = false;
        self.voiced_since_ms = None;
        self.silent_since_ms = None;
        self.utterance.clear();
        self.pre_roll.clear();
    }

    /// Feeds one frame timestamped at `now_ms`, returning any state transition.
    pub fn push_frame(&mut self, frame: &[f32], now_ms: u64) -> VadEvent {
        let level = frame_level(frame);
        if !self.speaking || level < self.baseline {
            self.baseline = self.baseline * (1.0 - BASELINE_ALPHA) + level * BASELINE_ALPHA;
        }
        let threshold = if self.baseline > 0.0 {
            (self.baseline * 2.2).clamp(MIN_ONSET, MAX_ONSET)
        } else {
            BOOTSTRAP_ONSET
        };
        let voiced = level >= threshold;

        self.push_pre_roll(frame);

        if !self.speaking {
            if voiced {
                let since = *self.voiced_since_ms.get_or_insert(now_ms);
                if now_ms.saturating_sub(since) >= MIN_SPEECH_MS {
                    self.speaking = true;
                    self.silent_since_ms = None;
                    self.utterance.clear();
                    self.utterance.extend(self.pre_roll.iter().copied());
                    return VadEvent::Onset;
                }
            } else {
                self.voiced_since_ms = None;
            }
            return VadEvent::None;
        }

        self.utterance.extend_from_slice(frame);
        if voiced {
            self.silent_since_ms = None;
            return VadEvent::None;
        }
        let Some(silent_since) = self.silent_since_ms else {
            self.silent_since_ms = Some(now_ms);
            return VadEvent::None;
        };
        if now_ms.saturating_sub(silent_since) < TRAILING_MS {
            return VadEvent::None;
        }
        self.speaking = false;
        self.voiced_since_ms = None;
        self.silent_since_ms = None;
        VadEvent::Utterance(std::mem::take(&mut self.utterance))
    }

    fn push_pre_roll(&mut self, frame: &[f32]) {
        let total = self.pre_roll.len() + frame.len();
        if total > self.pre_roll_cap {
            let drop = (total - self.pre_roll_cap).min(self.pre_roll.len());
            self.pre_roll.drain(..drop);
        }
        if frame.len() > self.pre_roll_cap {
            self.pre_roll
                .extend(frame[frame.len() - self.pre_roll_cap..].iter().copied());
        } else {
            self.pre_roll.extend(frame.iter().copied());
        }
    }
}

impl Default for VoiceActivityDetector {
    fn default() -> Self {
        Self::new()
    }
}

/// Echo gate driven by the voice bus speaking flag.
///
/// Suppresses capture while `voice_speaking` is set and for `release_tail_ms`
/// afterwards, matching `legacy/src/lib/audio/voice-input.svelte.ts`
/// (`COOLDOWN_MS = 800`).
#[derive(Debug)]
pub struct EchoGate {
    voice_speaking: Arc<AtomicBool>,
    release_tail_ms: u64,
    release_until_ms: u64,
}

impl EchoGate {
    /// Creates a gate with the default [`ECHO_RELEASE_TAIL_MS`] release tail.
    #[must_use]
    pub fn new(voice_speaking: Arc<AtomicBool>) -> Self {
        Self::with_release_tail(voice_speaking, ECHO_RELEASE_TAIL_MS)
    }

    /// Creates a gate with a custom release tail in milliseconds.
    #[must_use]
    pub fn with_release_tail(voice_speaking: Arc<AtomicBool>, release_tail_ms: u64) -> Self {
        Self {
            voice_speaking,
            release_tail_ms,
            release_until_ms: 0,
        }
    }

    /// Returns whether capture is currently suppressed at `now_ms`.
    pub fn is_suppressed(&mut self, now_ms: u64) -> bool {
        if self.voice_speaking.load(Ordering::Relaxed) {
            self.release_until_ms = now_ms.saturating_add(self.release_tail_ms);
            true
        } else {
            now_ms < self.release_until_ms
        }
    }

    /// Configured release tail in milliseconds.
    #[must_use]
    pub fn release_tail_ms(&self) -> u64 {
        self.release_tail_ms
    }
}

/// VAD plus echo gating as one per-frame processor.
#[derive(Debug)]
pub struct CaptureProcessor {
    vad: VoiceActivityDetector,
    echo: EchoGate,
}

impl CaptureProcessor {
    /// Creates a processor gated by `voice_speaking`.
    #[must_use]
    pub fn new(voice_speaking: Arc<AtomicBool>) -> Self {
        Self {
            vad: VoiceActivityDetector::new(),
            echo: EchoGate::new(voice_speaking),
        }
    }

    /// Creates a processor with a custom echo release tail.
    #[must_use]
    pub fn with_release_tail(voice_speaking: Arc<AtomicBool>, release_tail_ms: u64) -> Self {
        Self {
            vad: VoiceActivityDetector::new(),
            echo: EchoGate::with_release_tail(voice_speaking, release_tail_ms),
        }
    }

    /// Feeds one frame, suppressing onset/capture while the voice bus speaks.
    pub fn process_frame(&mut self, frame: &[f32], now_ms: u64) -> VadEvent {
        if self.echo.is_suppressed(now_ms) {
            self.vad.cancel_utterance();
            return VadEvent::None;
        }
        self.vad.push_frame(frame, now_ms)
    }

    /// Borrows the underlying VAD state.
    #[must_use]
    pub fn vad(&self) -> &VoiceActivityDetector {
        &self.vad
    }

    /// Mutably borrows the underlying VAD state.
    pub fn vad_mut(&mut self) -> &mut VoiceActivityDetector {
        &mut self.vad
    }

    /// Borrows the underlying echo gate.
    #[must_use]
    pub fn echo(&self) -> &EchoGate {
        &self.echo
    }
}

/// Mic RMS meter stored as `f32::to_bits()` in an `Arc<AtomicU32>`.
///
/// Updated by the capture worker; read by [`bind_mic_level`] on the NSH
/// engine thread at ~60 Hz without crossing into `QuickJS`.
#[derive(Debug, Clone)]
pub struct MicLevelMeter {
    level: Arc<AtomicU32>,
}

impl MicLevelMeter {
    /// Creates a meter initialised to silence.
    #[must_use]
    pub fn new() -> Self {
        Self {
            level: Arc::new(AtomicU32::new(0)),
        }
    }

    /// Stores a clamped RMS value as `f32` bits.
    pub fn set_rms(&self, rms: f32) {
        let value = if rms.is_finite() {
            rms.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.level.store(value.to_bits(), Ordering::Relaxed);
    }

    /// Reads the current RMS value.
    #[must_use]
    pub fn rms(&self) -> f32 {
        bits_to_rms(self.level.load(Ordering::Relaxed))
    }

    /// Clones the underlying atomic handle.
    #[must_use]
    pub fn handle(&self) -> Arc<AtomicU32> {
        Arc::clone(&self.level)
    }

    /// Binds this meter to an NSH `AnimatedRef` on the engine thread.
    #[must_use]
    pub fn bind(&self, target: AnimatedRef) -> Stop {
        bind_mic_level(target, self.handle())
    }
}

impl Default for MicLevelMeter {
    fn default() -> Self {
        Self::new()
    }
}

fn bits_to_rms(bits: u32) -> f32 {
    let value = f32::from_bits(bits);
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Drives `target` from `level` at ~60 Hz on the NSH engine thread, writing
/// only when the level changes.
///
/// `AnimatedRef` is `!Send`, so both the polling task and the returned
/// [`Stop`] stays on the engine thread; the returned stop flag cancels the
/// task.
#[must_use]
pub fn bind_mic_level(target: AnimatedRef, level: Arc<AtomicU32>) -> Stop {
    let stop_flag = Arc::new(AtomicBool::new(false));
    let task_stop = Arc::clone(&stop_flag);
    let task = spawn(async move {
        // Write only on change: every `set` is engine work, and a value written
        // each frame keeps the engine from going quiet even when it is constant.
        let mut last: Option<u32> = None;
        while !task_stop.load(Ordering::Relaxed) {
            let rms = bits_to_rms(level.load(Ordering::Relaxed));
            if last != Some(rms.to_bits()) {
                target.set(rms);
                last = Some(rms.to_bits());
            }
            timer(Duration::from_millis(16)).await;
        }
    });
    // `AnimatedRef::stop` touches the reactive graph and panics when the JS
    // cleanup runs outside the engine's reactive runtime; cancelling the task
    // is enough to end the updates.
    Stop::new(move || {
        stop_flag.store(true, Ordering::Relaxed);
        task.cancel();
    })
}

/// Connection settings for a Whisper-compatible `/audio/transcriptions` endpoint.
#[derive(Debug, Clone, Copy)]
pub struct SttEndpoint<'a> {
    /// Provider base URL (the client appends `/audio/transcriptions`).
    pub base_url: &'a str,
    /// API key (sent as both `Authorization: Bearer` and `api-key`).
    pub api_key: &'a str,
    /// Model id (omitted when empty).
    pub model: &'a str,
    /// Optional ISO speech language code (omitted when empty or `None`).
    pub language: Option<&'a str>,
}

/// Whisper-compatible multipart STT uploader.
#[derive(Debug, Clone)]
pub struct SttClient {
    http: reqwest::Client,
    timeout: Duration,
}

impl SttClient {
    /// Builds a client with the given whole-request timeout.
    ///
    /// # Errors
    ///
    /// Returns [`CaptureError::Transport`] when the TLS backend cannot be
    /// initialised.
    pub fn new(timeout: Duration) -> Result<Self, CaptureError> {
        let http = reqwest::Client::builder()
            .timeout(timeout)
            .connect_timeout(timeout.min(Duration::from_secs(30)))
            .build()
            .map_err(|error| CaptureError::Transport(error.to_string()))?;
        Ok(Self { http, timeout })
    }

    /// Wraps an existing `reqwest::Client` (tests, custom TLS config).
    #[must_use]
    pub fn with_http_client(http: reqwest::Client, timeout: Duration) -> Self {
        Self { http, timeout }
    }

    /// Configured whole-request timeout.
    #[must_use]
    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Uploads `wav` as multipart/form-data and returns the trimmed transcript.
    ///
    /// # Errors
    ///
    /// Returns [`CaptureError::NoSttUrl`] when the endpoint base URL is empty,
    /// [`CaptureError::NoAudio`] when `wav` is empty, [`CaptureError::Http`]
    /// for non-success statuses, [`CaptureError::Transport`] for wire
    /// failures, and [`CaptureError::InvalidResponse`] when the body is not
    /// the expected `{"text": "..."}` JSON.
    pub async fn transcribe(
        &self,
        endpoint: &SttEndpoint<'_>,
        wav: &[u8],
    ) -> Result<String, CaptureError> {
        let base = endpoint.base_url.trim();
        if base.is_empty() {
            return Err(CaptureError::NoSttUrl);
        }
        if wav.is_empty() {
            return Err(CaptureError::NoAudio);
        }
        let url = format!("{}/audio/transcriptions", base.trim_end_matches('/'));
        let mut form = reqwest::multipart::Form::new().text("response_format", "json".to_owned());
        let model = endpoint.model.trim();
        if !model.is_empty() {
            form = form.text("model", model.to_owned());
        }
        if let Some(language) = endpoint
            .language
            .map(str::trim)
            .filter(|lang| !lang.is_empty())
        {
            form = form.text("language", language.to_owned());
        }
        let part = reqwest::multipart::Part::bytes(wav.to_vec())
            .file_name("speech.wav")
            .mime_str("audio/wav")
            .map_err(|error| CaptureError::Transport(error.to_string()))?;
        form = form.part("file", part);

        let mut request = self.http.post(&url).timeout(self.timeout).multipart(form);
        let api_key = endpoint.api_key.trim();
        let bearer = (!api_key.is_empty()).then(|| format!("Bearer {api_key}"));
        let mut trace_headers: Vec<(&str, &str)> = vec![("content-type", "multipart/form-data")];
        if let Some(ref auth) = bearer {
            trace_headers.push(("Authorization", auth.as_str()));
            trace_headers.push(("api-key", api_key));
            request = request
                .header("Authorization", auth.as_str())
                .header("api-key", api_key);
        }
        let lang_display = endpoint
            .language
            .map(str::trim)
            .filter(|lang| !lang.is_empty())
            .unwrap_or("<auto>");
        let multipart_summary = format!(
            "multipart: model={model}, language={lang_display}, response_format=json, file=speech.wav (audio/wav, {} bytes)",
            wav.len()
        );
        let trace = crate::diag::HttpTrace::start(
            "stt",
            "POST",
            &url,
            &trace_headers,
            Some(&multipart_summary),
        );
        let response = match request.send().await {
            Ok(response) => response,
            Err(error) => {
                trace.finish_error(&error.to_string());
                return Err(CaptureError::Transport(error.to_string()));
            }
        };
        let status = response.status();
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            trace.finish_text(status.as_u16(), &content_type, &text);
            crate::diag::log_http_error(
                "stt",
                "POST",
                &url,
                status.as_u16(),
                &format!("model={model}"),
                &text,
            );
            return Err(CaptureError::Http {
                status: status.as_u16(),
                message: api_error_message(status.as_u16(), &text),
            });
        }
        let raw = response
            .text()
            .await
            .map_err(|error| CaptureError::Transport(error.to_string()))?;
        trace.finish_text(status.as_u16(), &content_type, &raw);
        let parsed: SttResponse = serde_json::from_str(&raw)
            .map_err(|error| CaptureError::InvalidResponse(format!("{error}: {}", raw.trim())))?;
        Ok(parsed.text.unwrap_or_default().trim().to_owned())
    }

    /// Encodes mono 16 kHz samples as WAV and uploads them.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`SttClient::transcribe`].
    pub async fn transcribe_samples(
        &self,
        endpoint: &SttEndpoint<'_>,
        samples: &[f32],
    ) -> Result<String, CaptureError> {
        let wav = encode_wav_16khz_mono(samples);
        self.transcribe(endpoint, &wav).await
    }
}

#[derive(Debug, serde::Deserialize)]
struct SttResponse {
    #[serde(default)]
    text: Option<String>,
}

fn api_error_message(status: u16, raw: &str) -> String {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) {
        if let Some(error) = value.get("error") {
            if let Some(message) = error.as_str().filter(|text| !text.is_empty()) {
                return message.to_owned();
            }
            if error.is_object() {
                let message = error
                    .get("message")
                    .or_else(|| error.get("msg"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                let code = error.get("code").or_else(|| error.get("type")).map_or_else(
                    String::new,
                    |value| match value.as_str() {
                        Some(text) => text.to_owned(),
                        None => value.to_string(),
                    },
                );
                if !message.is_empty() {
                    if code.is_empty() {
                        return message.to_owned();
                    }
                    return format!("{code}: {message}");
                }
                if !code.is_empty() {
                    return code;
                }
            }
        }
        let message = value
            .get("message")
            .or_else(|| value.get("msg"))
            .and_then(serde_json::Value::as_str);
        if let Some(message) = message {
            let code = value
                .get("code")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            if !code.is_empty() && code != "200" {
                return format!("{code}: {message}");
            }
            return message.to_owned();
        }
    }
    let squashed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let snippet: String = squashed.chars().take(180).collect();
    if snippet.is_empty() {
        format!("HTTP {status}")
    } else {
        format!("HTTP {status}: {snippet}")
    }
}

/// Live microphone capture controller.
///
/// Permission is checked/requested lazily on the first [`MicCapture::start`]
/// call, never at construction. Device PCM is downmixed to mono inside the
/// `cpal` callback and pushed into a lock-free ring buffer; a worker thread
/// resamples to 16 kHz, runs [`CaptureProcessor`], updates the
/// [`MicLevelMeter`], and encodes completed utterances as WAV for the
/// configured sink.
pub struct MicCapture {
    gate: Box<dyn MicPermissionGate>,
    permission: Option<PermissionStatus>,
    voice_speaking: Arc<AtomicBool>,
    meter: MicLevelMeter,
    utterance_sink: Arc<dyn Fn(Vec<u8>) + Send + Sync>,
    stream: Option<cpal::Stream>,
    worker: Option<std::thread::JoinHandle<()>>,
    stop_flag: Arc<AtomicBool>,
}

type UtteranceSink = Arc<dyn Fn(Vec<u8>) + Send + Sync>;

/// Echo-filter lookback window in ms (matching `legacy/src/lib/audio/echo.ts`).
pub const ECHO_LOOKBACK_MS: u64 = 20_000;
/// Maximum recent assistant speech characters kept for echo matching.
pub const ECHO_LOOKBACK_CHARS: usize = 1200;
/// Minimum normalized transcript length required before echo comparison.
pub const ECHO_MIN_TRANSCRIPT_CHARS: usize = 6;
/// Minimum normalized recent-speech window length for echo comparison.
pub const ECHO_MIN_WINDOW_CHARS: usize = 10;
/// Normalized LCS similarity threshold at or above which a transcript is treated as echo.
pub const ECHO_SIMILARITY_THRESHOLD: f64 = 0.88;

/// Transcript-similarity echo filter ported from `legacy/src/lib/audio/echo.ts`.
///
/// Tracks the last `ECHO_LOOKBACK_MS` of spoken assistant lines and rejects
/// STT transcripts whose normalized LCS ratio against recent assistant speech
/// reaches [`ECHO_SIMILARITY_THRESHOLD`].
#[derive(Debug, Default)]
pub struct EchoFilter {
    recent: std::collections::VecDeque<(u64, String)>,
}

impl EchoFilter {
    /// Creates an empty echo filter.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records an assistant utterance spoken at `now_ms`.
    pub fn remember(&mut self, text: &str, now_ms: u64) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        self.recent.push_back((now_ms, trimmed.to_owned()));
        let cutoff = now_ms.saturating_sub(ECHO_LOOKBACK_MS);
        while matches!(self.recent.front(), Some((at, _)) if *at < cutoff) {
            self.recent.pop_front();
        }
    }

    /// Returns `true` if `transcript` strongly matches assistant speech within
    /// the last [`ECHO_LOOKBACK_MS`].
    #[must_use]
    pub fn looks_like_echo(&self, transcript: &str, now_ms: u64) -> bool {
        let needle = normalize_echo_text(transcript);
        if needle.len() < ECHO_MIN_TRANSCRIPT_CHARS {
            return false;
        }
        let haystack = normalize_echo_text(&self.recent_text(now_ms));
        if haystack.len() < ECHO_MIN_WINDOW_CHARS {
            return false;
        }
        similar_echo(&needle, &haystack)
    }

    /// Clears all remembered assistant utterances.
    pub fn reset(&mut self) {
        self.recent.clear();
    }

    /// Number of remembered recent utterances.
    #[must_use]
    pub fn recent_count(&self) -> usize {
        self.recent.len()
    }

    fn recent_text(&self, now_ms: u64) -> String {
        let cutoff = now_ms.saturating_sub(ECHO_LOOKBACK_MS);
        let mut parts: Vec<&str> = Vec::new();
        let mut total_chars = 0usize;
        for (at, text) in self.recent.iter().rev() {
            if *at < cutoff {
                break;
            }
            parts.push(text.as_str());
            total_chars += text.chars().count() + 1;
            if total_chars >= ECHO_LOOKBACK_CHARS {
                break;
            }
        }
        parts.reverse();
        let joined = parts.join("\n");
        let count = joined.chars().count();
        if count > ECHO_LOOKBACK_CHARS {
            joined.chars().skip(count - ECHO_LOOKBACK_CHARS).collect()
        } else {
            joined
        }
    }
}

/// Filters text to lowercase Unicode alphanumeric characters.
#[must_use]
pub fn normalize_echo_text(input: &str) -> Vec<char> {
    input
        .chars()
        .filter(|ch| ch.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Computes `2 * LCS(a, b) / (a.len() + b.len())`.
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    reason = "transcript lengths are at most ~1200 chars, exact in f64"
)]
pub fn lcs_ratio(a: &[char], b: &[char]) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let mut prev = vec![0u32; b.len() + 1];
    let mut cur = vec![0u32; b.len() + 1];
    for &ca in a {
        for (j, &cb) in b.iter().enumerate() {
            cur[j + 1] = if ca == cb {
                prev[j] + 1
            } else {
                prev[j + 1].max(cur[j])
            };
        }
        std::mem::swap(&mut prev, &mut cur);
        cur.fill(0);
    }
    (2.0 * f64::from(prev[b.len()])) / ((a.len() + b.len()) as f64)
}

fn similar_echo(needle: &[char], haystack: &[char]) -> bool {
    if lcs_ratio(needle, haystack) >= ECHO_SIMILARITY_THRESHOLD {
        return true;
    }
    let win = needle.len().max(ECHO_MIN_WINDOW_CHARS);
    if haystack.len() <= win {
        return false;
    }
    let step = (needle.len() / 4).max(1);
    let mut start = 0usize;
    while start + win <= haystack.len() {
        if lcs_ratio(needle, &haystack[start..start + win]) >= ECHO_SIMILARITY_THRESHOLD {
            return true;
        }
        start += step;
    }
    false
}

impl MicCapture {
    /// Creates a controller using [`PlatformPermissionGate`] wired to the
    /// shared [`RyzaAudio`](crate::audio::RyzaAudio) mic meter.
    #[must_use]
    pub fn new(voice_speaking: Arc<AtomicBool>) -> Self {
        Self::with_gate(Box::new(PlatformPermissionGate::new()), voice_speaking)
            .with_shared_meter(crate::audio::shared_mic_meter().clone())
    }

    /// Creates a controller with a custom permission gate (tests or JNI bridge).
    #[must_use]
    pub fn with_gate(gate: Box<dyn MicPermissionGate>, voice_speaking: Arc<AtomicBool>) -> Self {
        Self {
            gate,
            permission: None,
            voice_speaking,
            meter: MicLevelMeter::new(),
            utterance_sink: Arc::new(|_: Vec<u8>| {}),
            stream: None,
            worker: None,
            stop_flag: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Binds this capture controller to an explicit shared [`MicLevelMeter`].
    #[must_use]
    pub fn with_shared_meter(mut self, meter: MicLevelMeter) -> Self {
        self.meter = meter;
        self
    }

    /// Replaces the WAV utterance sink called from the capture worker.
    #[must_use]
    pub fn with_utterance_sink(mut self, sink: impl Fn(Vec<u8>) + Send + Sync + 'static) -> Self {
        self.utterance_sink = Arc::new(sink);
        self
    }

    /// Returns a clone of the mic level meter.
    #[must_use]
    pub fn meter(&self) -> MicLevelMeter {
        self.meter.clone()
    }

    /// Returns the shared mic level atomic handle.
    #[must_use]
    pub fn level_handle(&self) -> Arc<AtomicU32> {
        self.meter.handle()
    }

    /// Whether the input stream is currently running.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.stream.is_some()
    }

    /// Cached permission state, or `None` before the first capture activation.
    #[must_use]
    pub fn permission_status(&self) -> Option<PermissionStatus> {
        self.permission
    }

    /// Checks (and on the first call, requests) microphone permission lazily.
    ///
    /// # Errors
    ///
    /// Returns [`CaptureError::PermissionDenied`] when the platform denies
    /// microphone access. The result is cached until
    /// [`MicCapture::reset_permission`] is called.
    pub fn ensure_permission(&mut self) -> Result<(), CaptureError> {
        let status = if let Some(status) = self.permission {
            status
        } else {
            let status = ensure_mic_permission(self.gate.as_ref());
            self.permission = Some(status);
            status
        };
        match status {
            PermissionStatus::Granted => Ok(()),
            PermissionStatus::Denied | PermissionStatus::NotDetermined => {
                Err(CaptureError::PermissionDenied)
            }
        }
    }

    /// Clears the cached permission decision so the next activation re-checks.
    pub fn reset_permission(&mut self) {
        self.permission = None;
    }

    /// Lazily checks permission, opens the default input device, and starts
    /// the capture worker.
    ///
    /// # Errors
    ///
    /// Returns [`CaptureError::PermissionDenied`] before touching any audio
    /// device when microphone access is not granted, or
    /// [`CaptureError::Device`] when no input device, stream, or worker is
    /// available.
    pub fn start(&mut self) -> Result<(), CaptureError> {
        if self.stream.is_some() {
            return Ok(());
        }
        self.ensure_permission()?;
        let host = cpal::default_host();
        let device = host
            .default_input_device()
            .ok_or_else(|| CaptureError::Device("no default input device".to_owned()))?;
        let supported = device
            .default_input_config()
            .map_err(|error| CaptureError::Device(error.to_string()))?;
        let sample_format = supported.sample_format();
        let config = supported.config();
        let sample_rate = config.sample_rate;
        let channels = usize::from(config.channels);
        let ring_capacity = (usize::try_from(sample_rate).unwrap_or(48_000) / 2).max(4096);
        let ring = HeapRb::<f32>::new(ring_capacity);
        let (producer, consumer) = ring.split();
        let stream = build_input_stream(&device, &config, channels, sample_format, producer)?;
        stream
            .play()
            .map_err(|error| CaptureError::Device(error.to_string()))?;
        let stop_flag = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop_flag);
        let processor = CaptureProcessor::new(Arc::clone(&self.voice_speaking));
        let meter = self.meter.clone();
        let sink = Arc::clone(&self.utterance_sink);
        let worker = std::thread::Builder::new()
            .name("ryza-mic-capture".to_owned())
            .spawn(move || {
                capture_worker(
                    consumer,
                    sample_rate,
                    processor,
                    &meter,
                    &sink,
                    &worker_stop,
                );
            })
            .map_err(|error| {
                CaptureError::Device(format!("capture worker spawn failed: {error}"))
            })?;
        self.stop_flag = stop_flag;
        self.worker = Some(worker);
        self.stream = Some(stream);
        Ok(())
    }

    /// Stops the capture stream and joins its background worker.
    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        self.stream = None;
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        self.meter.set_rms(0.0);
    }
}

impl Drop for MicCapture {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Builds a typed `cpal` input stream that downmixes and pushes to `producer`.
#[expect(
    clippy::cast_precision_loss,
    reason = "device channel counts fit exactly in f32"
)]
fn build_typed_input<T, F>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    channels: usize,
    mut producer: HeapProd<f32>,
    convert: F,
) -> Result<cpal::Stream, CaptureError>
where
    T: cpal::SizedSample,
    F: Fn(T) -> f32 + Send + 'static,
{
    let channels = channels.max(1);
    let scale = channels as f32;
    let stream = device
        .build_input_stream(
            *config,
            move |data: &[T], _info: &cpal::InputCallbackInfo| {
                for frame in data.chunks_exact(channels) {
                    let mut sum = 0.0_f32;
                    for &sample in frame {
                        sum += convert(sample);
                    }
                    // Lock-free, allocation-free push; drop samples when full.
                    let _ = producer.try_push(sum / scale);
                }
            },
            |error| tracing::warn!(%error, "cpal input stream error"),
            None,
        )
        .map_err(|error| CaptureError::Device(error.to_string()))?;
    Ok(stream)
}

#[expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "integer device sample formats are intentionally converted to f32"
)]
fn build_input_stream(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    channels: usize,
    sample_format: cpal::SampleFormat,
    producer: HeapProd<f32>,
) -> Result<cpal::Stream, CaptureError> {
    match sample_format {
        cpal::SampleFormat::F32 => {
            build_typed_input(device, config, channels, producer, |sample: f32| sample)
        }
        cpal::SampleFormat::I16 => {
            build_typed_input(device, config, channels, producer, |sample: i16| {
                f32::from(sample) / 32_768.0
            })
        }
        cpal::SampleFormat::U16 => {
            build_typed_input(device, config, channels, producer, |sample: u16| {
                (f32::from(sample) - 32_768.0) / 32_768.0
            })
        }
        cpal::SampleFormat::I32 => {
            build_typed_input(device, config, channels, producer, |sample: i32| {
                sample as f32 / 2_147_483_648.0
            })
        }
        cpal::SampleFormat::F64 => {
            build_typed_input(device, config, channels, producer, |sample: f64| {
                sample as f32
            })
        }
        other => Err(CaptureError::Device(format!(
            "unsupported input sample format: {other:?}"
        ))),
    }
}

fn capture_worker(
    mut consumer: HeapCons<f32>,
    sample_rate: u32,
    mut processor: CaptureProcessor,
    meter: &MicLevelMeter,
    sink: &UtteranceSink,
    stop_flag: &AtomicBool,
) {
    let mut resampler_state = StreamingResampler::new(sample_rate, TARGET_RATE);
    let start = std::time::Instant::now();
    let mut input_buf = vec![0.0_f32; 2048];
    let mut converted = Vec::with_capacity(4096);
    let mut frame_queue: Vec<f32> = Vec::with_capacity(FRAME_SAMPLES * 2);
    let mut queue_offset = 0_usize;
    while !stop_flag.load(Ordering::Relaxed) {
        let read = consumer.pop_slice(&mut input_buf);
        if read == 0 {
            std::thread::sleep(Duration::from_millis(5));
            continue;
        }
        converted.clear();
        resampler_state.process(&input_buf[..read], &mut converted);
        frame_queue.extend_from_slice(&converted);
        while frame_queue.len() - queue_offset >= FRAME_SAMPLES {
            let event = {
                let frame = &frame_queue[queue_offset..queue_offset + FRAME_SAMPLES];
                let now_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
                meter.set_rms(frame_level(frame));
                processor.process_frame(frame, now_ms)
            };
            queue_offset += FRAME_SAMPLES;
            if let VadEvent::Utterance(samples) = event {
                let wav = encode_wav_16khz_mono(&samples);
                sink(wav);
            }
        }
        if queue_offset > 0 {
            frame_queue.drain(..queue_offset);
            queue_offset = 0;
        }
    }
    meter.set_rms(0.0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::time::timeout;

    #[expect(
        clippy::cast_precision_loss,
        reason = "test tone sample index and rate fit exactly in f32"
    )]
    fn sine_frame(level: f32) -> Vec<f32> {
        (0..FRAME_SAMPLES)
            .map(|index| {
                let phase = std::f32::consts::TAU * 440.0 * index as f32 / TARGET_RATE as f32;
                level * phase.sin()
            })
            .collect()
    }

    fn silence_frame() -> Vec<f32> {
        vec![0.0_f32; FRAME_SAMPLES]
    }

    #[test]
    fn vad_includes_pre_roll_and_closes_after_trailing_silence() {
        let mut vad = VoiceActivityDetector::new();
        let silence = silence_frame();
        let loud = sine_frame(0.9);
        let mut now = 0_u64;
        for _ in 0..20 {
            assert_eq!(vad.push_frame(&silence, now), VadEvent::None);
            now += FRAME_MS;
        }
        let mut onset_at = None;
        for _ in 0..5 {
            if vad.push_frame(&loud, now) == VadEvent::Onset {
                onset_at = Some(now);
            }
            now += FRAME_MS;
        }
        assert_eq!(onset_at, Some(1200));
        assert!(vad.is_speaking());

        let mut utterance = None;
        for _ in 0..9 {
            if let VadEvent::Utterance(samples) = vad.push_frame(&silence, now) {
                utterance = Some(samples);
            }
            now += FRAME_MS;
        }
        let samples = utterance.expect("utterance should close after trailing silence");
        assert_eq!(samples.len(), 28 * FRAME_SAMPLES);
        assert_eq!(frame_level(&samples[..FRAME_SAMPLES]), 0.0);
        assert!(
            frame_level(&samples[14 * FRAME_SAMPLES..15 * FRAME_SAMPLES]) > 0.8,
            "pre-roll should be followed by the captured speech frame"
        );
        assert!(!vad.is_speaking());
    }

    #[test]
    fn vad_rejects_clicks_shorter_than_min_speech() {
        let mut vad = VoiceActivityDetector::new();
        let silence = silence_frame();
        let loud = sine_frame(0.9);
        let mut now = 0_u64;
        for _ in 0..10 {
            assert_eq!(vad.push_frame(&silence, now), VadEvent::None);
            now += FRAME_MS;
        }
        for _ in 0..4 {
            assert_eq!(vad.push_frame(&loud, now), VadEvent::None);
            now += FRAME_MS;
        }
        for _ in 0..10 {
            assert_eq!(vad.push_frame(&silence, now), VadEvent::None);
            now += FRAME_MS;
        }
        assert!(!vad.is_speaking());
    }

    #[test]
    fn vad_adapts_baseline_to_raise_onset_threshold() {
        let noise = sine_frame(0.18);
        let speech = sine_frame(0.36);
        let mut adapted = VoiceActivityDetector::new();
        let mut now = 0_u64;
        for _ in 0..120 {
            assert_eq!(adapted.push_frame(&noise, now), VadEvent::None);
            now += FRAME_MS;
        }
        assert!(
            adapted.baseline() > 0.15,
            "baseline should track noise floor, got {}",
            adapted.baseline()
        );
        let mut adapted_onset = false;
        for _ in 0..5 {
            if adapted.push_frame(&speech, now) == VadEvent::Onset {
                adapted_onset = true;
            }
            now += FRAME_MS;
        }
        assert!(!adapted_onset, "adapted threshold should reject the speech");

        let mut fresh = VoiceActivityDetector::new();
        let mut fresh_onset = false;
        let mut t = 0_u64;
        for _ in 0..5 {
            if fresh.push_frame(&speech, t) == VadEvent::Onset {
                fresh_onset = true;
            }
            t += FRAME_MS;
        }
        assert!(fresh_onset, "fresh detector should accept the speech");
    }

    #[test]
    fn echo_suppresses_speech_while_speaking_and_captures_after_release_tail() {
        let speaking = Arc::new(AtomicBool::new(true));
        let mut processor = CaptureProcessor::new(Arc::clone(&speaking));
        let loud = sine_frame(0.9);
        let silence = silence_frame();
        let mut now = 0_u64;
        for _ in 0..6 {
            assert_eq!(processor.process_frame(&loud, now), VadEvent::None);
            now += FRAME_MS;
        }
        speaking.store(false, Ordering::Relaxed);
        // Last speaking frame was at 250 ms, so suppression lasts until 1050 ms.
        while now < 1050 {
            assert_eq!(processor.process_frame(&loud, now), VadEvent::None);
            now += FRAME_MS;
        }
        let mut onset_at = None;
        for _ in 0..5 {
            if processor.process_frame(&loud, now) == VadEvent::Onset {
                onset_at = Some(now);
            }
            now += FRAME_MS;
        }
        assert_eq!(onset_at, Some(1250), "speech after release tail must onset");

        let mut utterance = None;
        for _ in 0..9 {
            if let VadEvent::Utterance(samples) = processor.process_frame(&silence, now) {
                utterance = Some(samples);
            }
            now += FRAME_MS;
        }
        assert!(
            utterance.is_some(),
            "speech after release tail must be captured"
        );
    }

    #[test]
    fn resample_linear_downsamples_32k_to_16k_by_decimation() {
        let input: Vec<f32> = (0..3200).map(|index| index as f32).collect();
        let output = resample_linear(&input, 32_000, 16_000);
        assert_eq!(output.len(), 1600);
        assert_eq!(output[0], 0.0);
        assert_eq!(output[1], 2.0);
        assert_eq!(output[1599], 3198.0);
    }

    #[test]
    fn resample_linear_upsamples_with_interpolated_midpoints() {
        let input = [0.0_f32, 1.0, 0.0, -1.0];
        let output = resample_linear(&input, 8_000, 16_000);
        assert_eq!(output.len(), 8);
        assert_eq!(output, vec![0.0, 0.5, 1.0, 0.5, 0.0, -0.5, -1.0, -1.0]);
        assert_eq!(resample_linear(&input, 16_000, 16_000), input.to_vec());
    }

    #[test]
    fn streaming_resampler_matches_linear_resampling_across_chunk_boundaries() {
        let input: Vec<f32> = (0..1000).map(|index| (index as f32 * 0.01).sin()).collect();
        let expected = resample_linear(&input, 32_000, 16_000);
        let mut resampler = StreamingResampler::new(32_000, 16_000);
        let mut output = Vec::new();
        for chunk in input.chunks(37) {
            resampler.process(chunk, &mut output);
        }
        assert_eq!(output.len(), expected.len());
        for (actual, wanted) in output.iter().zip(&expected) {
            assert!((actual - wanted).abs() < 1e-6, "{actual} vs {wanted}");
        }
    }

    #[test]
    fn downmix_averages_stereo_channels_to_mono() {
        let interleaved = [1.0_f32, 0.0, 0.25, 0.75, -1.0, -1.0];
        assert_eq!(downmix_to_mono(&interleaved, 2), vec![0.5, 0.5, -1.0]);
        assert_eq!(downmix_to_mono(&interleaved, 1), interleaved.to_vec());
        assert_eq!(downmix_to_mono(&interleaved, 0), Vec::<f32>::new());
        let converted = to_16khz_mono(&[0.0, 0.0, 1.0, 1.0], 2, TARGET_RATE);
        assert_eq!(converted, vec![0.0, 1.0]);
        let downsampled = to_16khz_mono(&[0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0], 2, 32_000);
        assert_eq!(downsampled, vec![0.0, 1.0]);
    }

    #[test]
    fn wav_encoder_writes_16khz_mono_pcm_header_and_clamped_payload() {
        let samples = [0.0_f32, 1.0, -1.0, 2.0, -2.0, 0.5];
        let wav = encode_wav_16khz_mono(&samples);
        assert_eq!(wav.len(), 44 + samples.len() * 2);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(
            u32::from_le_bytes(wav[4..8].try_into().expect("riff size")),
            36 + 12
        );
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(
            u32::from_le_bytes(wav[16..20].try_into().expect("fmt size")),
            16
        );
        assert_eq!(
            u16::from_le_bytes(wav[20..22].try_into().expect("format")),
            1
        );
        assert_eq!(
            u16::from_le_bytes(wav[22..24].try_into().expect("channels")),
            1
        );
        assert_eq!(
            u32::from_le_bytes(wav[24..28].try_into().expect("rate")),
            16_000
        );
        assert_eq!(
            u32::from_le_bytes(wav[28..32].try_into().expect("byte rate")),
            32_000
        );
        assert_eq!(
            u16::from_le_bytes(wav[32..34].try_into().expect("align")),
            2
        );
        assert_eq!(
            u16::from_le_bytes(wav[34..36].try_into().expect("bits")),
            16
        );
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(
            u32::from_le_bytes(wav[40..44].try_into().expect("data size")),
            12
        );
        let payload: Vec<i16> = wav[44..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| i16::from_le_bytes(*pair))
            .collect();
        assert_eq!(payload, vec![0, 32_767, -32_768, 32_767, -32_768, 16_383]);
    }

    #[test]
    fn mic_level_meter_roundtrips_f32_bits_and_clamps() {
        let meter = MicLevelMeter::new();
        assert_eq!(meter.rms(), 0.0);
        meter.set_rms(0.5);
        assert!((meter.rms() - 0.5).abs() < f32::EPSILON);
        assert_eq!(meter.handle().load(Ordering::Relaxed), 0.5_f32.to_bits());
        meter.set_rms(4.0);
        assert_eq!(meter.rms(), 1.0);
        meter.set_rms(f32::NAN);
        assert_eq!(meter.rms(), 0.0);
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn desktop_platform_gate_passes_through_as_granted() {
        let gate = PlatformPermissionGate::new();
        assert_eq!(gate.status(), PermissionStatus::Granted);
        assert_eq!(gate.request(), PermissionStatus::Granted);
        assert_eq!(ensure_mic_permission(&gate), PermissionStatus::Granted);
    }

    struct FakePermissionGate {
        status: PermissionStatus,
        request_result: PermissionStatus,
        status_calls: Arc<AtomicUsize>,
        request_calls: Arc<AtomicUsize>,
    }

    impl MicPermissionGate for FakePermissionGate {
        fn status(&self) -> PermissionStatus {
            self.status_calls.fetch_add(1, Ordering::SeqCst);
            self.status
        }

        fn request(&self) -> PermissionStatus {
            self.request_calls.fetch_add(1, Ordering::SeqCst);
            self.request_result
        }
    }

    fn fake_gate(
        status: PermissionStatus,
        request_result: PermissionStatus,
    ) -> (FakePermissionGate, Arc<AtomicUsize>, Arc<AtomicUsize>) {
        let status_calls = Arc::new(AtomicUsize::new(0));
        let request_calls = Arc::new(AtomicUsize::new(0));
        (
            FakePermissionGate {
                status,
                request_result,
                status_calls: Arc::clone(&status_calls),
                request_calls: Arc::clone(&request_calls),
            },
            status_calls,
            request_calls,
        )
    }

    #[test]
    fn permission_gate_is_lazy_and_caches_grant() {
        let (gate, status_calls, request_calls) =
            fake_gate(PermissionStatus::NotDetermined, PermissionStatus::Granted);
        let mut capture = MicCapture::with_gate(Box::new(gate), Arc::new(AtomicBool::new(false)));
        assert_eq!(status_calls.load(Ordering::SeqCst), 0);
        assert_eq!(request_calls.load(Ordering::SeqCst), 0);

        assert!(capture.ensure_permission().is_ok());
        assert_eq!(status_calls.load(Ordering::SeqCst), 1);
        assert_eq!(request_calls.load(Ordering::SeqCst), 1);
        assert_eq!(capture.permission_status(), Some(PermissionStatus::Granted));

        assert!(capture.ensure_permission().is_ok());
        assert_eq!(status_calls.load(Ordering::SeqCst), 1);
        assert_eq!(request_calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn permission_gate_caches_denial_until_reset() {
        let (gate, status_calls, request_calls) =
            fake_gate(PermissionStatus::NotDetermined, PermissionStatus::Denied);
        let mut capture = MicCapture::with_gate(Box::new(gate), Arc::new(AtomicBool::new(false)));

        assert!(matches!(
            capture.ensure_permission(),
            Err(CaptureError::PermissionDenied)
        ));
        assert_eq!(status_calls.load(Ordering::SeqCst), 1);
        assert_eq!(request_calls.load(Ordering::SeqCst), 1);

        assert!(matches!(
            capture.ensure_permission(),
            Err(CaptureError::PermissionDenied)
        ));
        assert_eq!(status_calls.load(Ordering::SeqCst), 1);
        assert_eq!(request_calls.load(Ordering::SeqCst), 1);

        capture.reset_permission();
        assert!(matches!(
            capture.ensure_permission(),
            Err(CaptureError::PermissionDenied)
        ));
        assert_eq!(status_calls.load(Ordering::SeqCst), 2);
        assert_eq!(request_calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn capture_start_requests_permission_lazily_and_fails_before_audio_device() {
        let (gate, status_calls, request_calls) =
            fake_gate(PermissionStatus::NotDetermined, PermissionStatus::Denied);
        let mut capture = MicCapture::with_gate(Box::new(gate), Arc::new(AtomicBool::new(false)));
        assert_eq!(request_calls.load(Ordering::SeqCst), 0);

        assert!(matches!(
            capture.start(),
            Err(CaptureError::PermissionDenied)
        ));
        assert_eq!(status_calls.load(Ordering::SeqCst), 1);
        assert_eq!(request_calls.load(Ordering::SeqCst), 1);
        assert!(!capture.is_running());
    }

    fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack
            .windows(needle.len())
            .position(|window| window == needle)
    }

    async fn read_http_request(socket: &mut TcpStream) -> Vec<u8> {
        let mut buf = Vec::new();
        let mut chunk = [0_u8; 4096];
        let header_end = loop {
            let read = timeout(Duration::from_secs(5), socket.read(&mut chunk))
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or(0);
            if read == 0 {
                return buf;
            }
            buf.extend_from_slice(&chunk[..read]);
            if let Some(position) = find_subslice(&buf, b"\r\n\r\n") {
                break position + 4;
            }
        };
        let headers = String::from_utf8_lossy(&buf[..header_end]).to_ascii_lowercase();
        let content_length = headers.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.trim()
                .eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())
                .flatten()
        });
        if let Some(length) = content_length {
            while buf.len() < header_end + length {
                let read = timeout(Duration::from_secs(5), socket.read(&mut chunk))
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or(0);
                if read == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..read]);
            }
        } else if headers.contains("transfer-encoding: chunked") {
            while !buf[header_end..]
                .windows(7)
                .any(|window| window == b"\r\n0\r\n\r\n")
            {
                let read = timeout(Duration::from_secs(5), socket.read(&mut chunk))
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or(0);
                if read == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..read]);
            }
        }
        buf
    }

    async fn write_json_response(socket: &mut TcpStream, status: u16, body: &str) {
        let reason = if status == 200 { "OK" } else { "Error" };
        let response = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        socket
            .write_all(response.as_bytes())
            .await
            .expect("write response");
        let _ = socket.shutdown().await;
    }

    async fn mock_stt_server(
        status: u16,
        body: &'static str,
    ) -> (String, tokio::task::JoinHandle<Vec<u8>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
        let addr = listener.local_addr().expect("mock addr");
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept");
            let request = read_http_request(&mut socket).await;
            write_json_response(&mut socket, status, body).await;
            request
        });
        (format!("http://{addr}"), server)
    }

    fn test_stt_client() -> SttClient {
        SttClient::new(Duration::from_secs(5)).expect("stt client")
    }

    #[tokio::test]
    async fn stt_client_uploads_multipart_wav_with_auth_and_parses_text() {
        let (base_url, server) = mock_stt_server(200, r#"{"text":"  hello world  "}"#).await;
        let client = test_stt_client();
        let endpoint = SttEndpoint {
            base_url: &base_url,
            api_key: "secret-key",
            model: "whisper-1",
            language: Some("ja"),
        };
        let wav = encode_wav_16khz_mono(&[0.0, 0.5, -0.5, 0.25]);
        let text = client
            .transcribe(&endpoint, &wav)
            .await
            .expect("transcribe");
        let request = server.await.expect("mock server");
        assert_eq!(text, "hello world");

        let raw = String::from_utf8_lossy(&request);
        let lower = raw.to_ascii_lowercase();
        assert!(
            raw.starts_with("POST /audio/transcriptions HTTP/1.1"),
            "{raw}"
        );
        assert!(
            lower.contains("authorization: bearer secret-key"),
            "{lower}"
        );
        assert!(lower.contains("api-key: secret-key"), "{lower}");
        assert!(
            lower.contains("content-type: multipart/form-data; boundary="),
            "{lower}"
        );
        assert!(lower.contains("name=\"model\""), "{lower}");
        assert!(lower.contains("whisper-1"), "{lower}");
        assert!(lower.contains("name=\"language\""), "{lower}");
        assert!(lower.contains("\r\n\r\nja\r\n"), "{lower}");
        assert!(lower.contains("name=\"response_format\""), "{lower}");
        assert!(
            lower.contains("name=\"file\"; filename=\"speech.wav\""),
            "{lower}"
        );
        assert!(lower.contains("content-type: audio/wav"), "{lower}");
        assert!(
            find_subslice(&request, b"RIFF").is_some(),
            "wav payload missing"
        );
        assert!(
            find_subslice(&request, b"WAVE").is_some(),
            "wav payload missing"
        );
    }

    #[tokio::test]
    async fn stt_client_surfaces_provider_http_error_message() {
        let body = r#"{"error":{"message":"bad audio","type":"invalid_request_error"}}"#;
        let (base_url, server) = mock_stt_server(400, body).await;
        let client = test_stt_client();
        let endpoint = SttEndpoint {
            base_url: &base_url,
            api_key: "",
            model: "whisper-1",
            language: None,
        };
        let wav = encode_wav_16khz_mono(&[0.0]);
        let result = client.transcribe(&endpoint, &wav).await;
        let _ = server.await.expect("mock server");
        match result {
            Err(CaptureError::Http { status, message }) => {
                assert_eq!(status, 400);
                assert_eq!(message, "invalid_request_error: bad audio");
            }
            other => panic!("expected HTTP error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn stt_client_rejects_invalid_json_response() {
        let (base_url, server) = mock_stt_server(200, "not json").await;
        let client = test_stt_client();
        let endpoint = SttEndpoint {
            base_url: &base_url,
            api_key: "",
            model: "",
            language: None,
        };
        let wav = encode_wav_16khz_mono(&[0.0]);
        let result = client.transcribe(&endpoint, &wav).await;
        let _ = server.await.expect("mock server");
        assert!(matches!(result, Err(CaptureError::InvalidResponse(_))));
    }

    #[tokio::test]
    async fn stt_client_validates_endpoint_and_audio_before_request() {
        let client = test_stt_client();
        let wav = encode_wav_16khz_mono(&[0.0]);
        let missing_url = SttEndpoint {
            base_url: "   ",
            api_key: "",
            model: "",
            language: None,
        };
        assert!(matches!(
            client.transcribe(&missing_url, &wav).await,
            Err(CaptureError::NoSttUrl)
        ));
        let present_url = SttEndpoint {
            base_url: "http://127.0.0.1:1",
            api_key: "",
            model: "",
            language: None,
        };
        assert!(matches!(
            client.transcribe(&present_url, b"").await,
            Err(CaptureError::NoAudio)
        ));
    }

    #[test]
    fn echo_filter_detects_recent_assistant_echo_and_expires_after_lookback() {
        let mut filter = EchoFilter::new();
        filter.remember(
            "Welcome back to Kurken Island, let's gather some uni!",
            1_000,
        );
        assert_eq!(filter.recent_count(), 1);
        assert!(filter.looks_like_echo("Welcome back to Kurken Island", 5_000));
        assert!(!filter.looks_like_echo("hi", 5_000)); // below MIN_TRANSCRIPT_CHARS
        assert!(!filter.looks_like_echo("What should we synthesize today?", 5_000));
        assert!(!filter.looks_like_echo(
            "Welcome back to Kurken Island",
            1_000 + ECHO_LOOKBACK_MS + 1
        ));
        filter.reset();
        assert_eq!(filter.recent_count(), 0);
    }
}
