//! Custom 4-bus `cpal` audio mixer (`BGM`, `Ambient`, `SFX`, `Voice`).
//!
//! The mixing math lives in [`MixerCore::render`], a pure, allocation-free
//! kernel that can be driven headlessly in unit tests. [`AudioMixer`] opens
//! one output stream and moves commands and decoded clips across a
//! lock-free `ringbuf` command channel; the `cpal` callback never
//! allocates, locks a contended mutex, or touches disk.
//!
//! Only the **Voice** bus publishes loudness to [`shared::LipSyncBus`]:
//! BGM, ambient, and SFX samples never contribute to the lip-sync RMS.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, StreamConfig};
use ringbuf::traits::{Consumer, Producer, Split};
use ringbuf::{HeapCons, HeapProd, HeapRb};
use shared::{AssetStore, LipSyncBus};
use thiserror::Error;

use super::decoder::{AudioDecodeError, DecodedAudio, decode_asset, decode_bytes};
use super::voice_player::{VoicePlayerError, VoiceSink};

/// Default crossfade duration for BGM/Ambient switches, in milliseconds.
pub const DEFAULT_CROSSFADE_MS: u32 = 300;

/// Capacity of the lock-free command ring buffer (commands, not frames).
pub const COMMAND_CAPACITY: usize = 64;

/// Maximum number of simultaneous polyphonic SFX voices.
pub const MAX_SFX_VOICES: usize = 8;

/// Number of output frames rendered per scratch buffer pass in the callback.
const SCRATCH_FRAMES: usize = 512;

/// Per-callback exponential smoothing factor for Voice-bus RMS.
const VOICE_RMS_SMOOTHING: f32 = 0.35;

/// Mixer failures (device setup, command queue, or decoding).
#[derive(Debug, Error)]
pub enum AudioMixerError {
    /// Opening or configuring an output device failed.
    #[error("audio device error: {0}")]
    Device(String),
    /// The output device uses a sample format the mixer cannot write.
    #[error("unsupported output sample format: {0}")]
    UnsupportedSampleFormat(SampleFormat),
    /// Building or starting the output stream failed.
    #[error("failed to build audio stream: {0}")]
    BuildStream(String),
    /// The command ring buffer was full; the controller should retry.
    #[error("mixer command queue is full")]
    QueueFull,
    /// Decoding a clip failed.
    #[error("audio decoding failed: {0}")]
    Decode(#[from] AudioDecodeError),
}

/// Result alias for mixer operations.
pub type AudioMixerResult<T> = Result<T, AudioMixerError>;

/// One of the four independent mixer buses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Bus {
    /// Route-driven looping background music.
    Bgm,
    /// Stage + time-of-day looping ambience.
    Ambient,
    /// Polyphonic UI one-shots.
    Sfx,
    /// Exclusive speech playback (TTS and recorded `voicebank` clips).
    Voice,
}

/// Per-bus and master gains shared between the controller and the audio
/// callback through lock-free atomics.
#[derive(Debug)]
pub struct BusVolumes {
    bgm: AtomicU32,
    ambient: AtomicU32,
    sfx: AtomicU32,
    voice: AtomicU32,
    master: AtomicU32,
}

impl Default for BusVolumes {
    fn default() -> Self {
        Self::new()
    }
}

impl BusVolumes {
    /// Creates a mixer volume set with every bus and master at `1.0`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            bgm: AtomicU32::new(1.0_f32.to_bits()),
            ambient: AtomicU32::new(1.0_f32.to_bits()),
            sfx: AtomicU32::new(1.0_f32.to_bits()),
            voice: AtomicU32::new(1.0_f32.to_bits()),
            master: AtomicU32::new(1.0_f32.to_bits()),
        }
    }

    fn cell(&self, bus: Bus) -> &AtomicU32 {
        match bus {
            Bus::Bgm => &self.bgm,
            Bus::Ambient => &self.ambient,
            Bus::Sfx => &self.sfx,
            Bus::Voice => &self.voice,
        }
    }

    /// Sets one bus gain (`0.0..=1.0`; non-finite values become `0.0`).
    pub fn set_volume(&self, bus: Bus, volume: f32) {
        self.cell(bus)
            .store(sanitize_gain(volume).to_bits(), Ordering::Relaxed);
    }

    /// Reads one bus gain.
    #[must_use]
    pub fn volume(&self, bus: Bus) -> f32 {
        f32::from_bits(self.cell(bus).load(Ordering::Relaxed))
    }

    /// Sets the master gain (`0.0..=1.0`).
    pub fn set_master(&self, volume: f32) {
        self.master
            .store(sanitize_gain(volume).to_bits(), Ordering::Relaxed);
    }

    /// Reads the master gain.
    #[must_use]
    pub fn master(&self) -> f32 {
        f32::from_bits(self.master.load(Ordering::Relaxed))
    }

    /// Effective gain applied to `bus` (`master * bus`, clamped to unit).
    #[must_use]
    pub fn gain(&self, bus: Bus) -> f32 {
        (self.master() * self.volume(bus)).clamp(0.0, 1.0)
    }
}

/// Decoded audio ready for playback on the mixer.
///
/// The clip holds an `Arc` to the decoded PCM so queueing it across the
/// lock-free command channel never copies sample data.
#[derive(Debug, Clone)]
pub struct Clip {
    audio: Arc<DecodedAudio>,
    gain: f32,
    rate: f32,
}

impl Clip {
    /// Wraps decoded audio with unity gain and playback rate.
    #[must_use]
    pub fn new(audio: DecodedAudio) -> Self {
        Self {
            audio: Arc::new(audio),
            gain: 1.0,
            rate: 1.0,
        }
    }

    /// Sets a linear gain multiplier (`0.0..=1.0`).
    #[must_use]
    pub fn with_gain(mut self, gain: f32) -> Self {
        self.gain = sanitize_gain(gain);
        self
    }

    /// Sets a playback-rate multiplier (for example ASMR slow-down).
    #[must_use]
    pub fn with_rate(mut self, rate: f32) -> Self {
        if rate.is_finite() && rate > 0.0 {
            self.rate = rate;
        }
        self
    }

    /// Underlying decoded audio.
    #[must_use]
    pub fn audio(&self) -> &DecodedAudio {
        &self.audio
    }

    /// Clip gain multiplier.
    #[must_use]
    pub fn gain(&self) -> f32 {
        self.gain
    }

    /// Clip playback rate multiplier.
    #[must_use]
    pub fn rate(&self) -> f32 {
        self.rate
    }

    /// Number of frames in the clip.
    #[must_use]
    pub fn frames(&self) -> usize {
        self.audio.frames()
    }

    /// Clip duration in milliseconds.
    #[must_use]
    pub fn duration_ms(&self) -> u64 {
        self.audio.duration_ms()
    }

    /// Playback duration in milliseconds at the clip's current playback rate.
    #[must_use]
    pub fn playback_duration_ms(&self) -> u64 {
        let rate = if self.rate.is_finite() && self.rate > 0.0 {
            self.rate
        } else {
            1.0
        };
        let scaled = self.duration_ms() as f64 / f64::from(rate);
        scaled.ceil() as u64
    }
}

fn sanitize_gain(gain: f32) -> f32 {
    if gain.is_finite() {
        gain.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// One cursor reading a clip at the mixer's output rate.
struct Playback {
    clip: Arc<DecodedAudio>,
    gain: f32,
    pos: f64,
    step: f64,
    looped: bool,
}

impl Playback {
    fn new(clip: &Clip, output_rate: u32, looped: bool) -> Self {
        let clip_rate = f64::from(clip.audio.sample_rate.max(1));
        let output_rate = f64::from(output_rate.max(1));
        let step = (clip_rate / output_rate) * f64::from(clip.rate.max(f32::MIN_POSITIVE));
        Self {
            clip: Arc::clone(&clip.audio),
            gain: clip.gain,
            pos: 0.0,
            step,
            looped,
        }
    }

    fn frames(&self) -> usize {
        self.clip.frames()
    }

    fn is_finished(&self) -> bool {
        !self.looped && (self.clip.is_empty() || self.pos >= self.frames() as f64)
    }

    fn sample(&self, output_channel: usize) -> f32 {
        let frames = self.frames();
        if frames == 0 {
            return 0.0;
        }
        let floor = self.pos.floor();
        let base = floor.max(0.0) as usize;
        if !self.looped && base >= frames {
            return 0.0;
        }
        let current = if self.looped { base % frames } else { base };
        let next = if self.looped {
            (current + 1) % frames
        } else {
            (current + 1).min(frames - 1)
        };
        let frac = (self.pos - floor).clamp(0.0, 1.0) as f32;
        let a = self.clip.sample_at(current, output_channel);
        let b = self.clip.sample_at(next, output_channel);
        (a + (b - a) * frac) * self.gain
    }

    fn advance(&mut self) {
        self.pos += self.step;
        if self.looped {
            let frames = self.frames() as f64;
            if frames > 0.0 && self.pos >= frames {
                self.pos %= frames;
            }
        }
    }
}

/// One fading loop voice (incoming or outgoing) on a loop bus.
struct LoopVoice {
    playback: Playback,
    gain: f32,
    target: f32,
    step: f32,
}

impl LoopVoice {
    fn advance(&mut self) {
        if self.gain < self.target {
            self.gain = (self.gain + self.step).min(self.target);
        } else if self.gain > self.target {
            self.gain = (self.gain - self.step).max(self.target);
        }
        self.playback.advance();
    }

    fn is_done(&self) -> bool {
        self.target <= 0.0 && self.gain <= f32::EPSILON
    }
}

/// Looping bus with linear crossfade between outgoing and incoming clips.
struct LoopChannel {
    playing: Option<LoopVoice>,
    fading_out: Option<LoopVoice>,
    fade_frames: u32,
    duck: f32,
}

impl LoopChannel {
    fn new(fade_frames: u32) -> Self {
        Self {
            playing: None,
            fading_out: None,
            fade_frames,
            duck: 1.0,
        }
    }

    fn set(&mut self, clip: Option<&Clip>, output_rate: u32) {
        let fade_frames = self.fade_frames;
        if let Some(old) = self.playing.take()
            && fade_frames > 0
        {
            let step = old.gain / fade_frames as f32;
            self.fading_out = Some(LoopVoice {
                playback: old.playback,
                gain: old.gain,
                target: 0.0,
                step,
            });
        }
        self.playing = clip.map(|clip| {
            let playback = Playback::new(clip, output_rate, true);
            let (gain, step) = if fade_frames == 0 {
                (1.0, 0.0)
            } else {
                (0.0, 1.0 / fade_frames as f32)
            };
            LoopVoice {
                playback,
                gain,
                target: 1.0,
                step,
            }
        });
    }

    fn sample(&self, output_channel: usize) -> f32 {
        let mut value = 0.0;
        if let Some(voice) = &self.playing {
            value += voice.playback.sample(output_channel) * voice.gain;
        }
        if let Some(voice) = &self.fading_out {
            value += voice.playback.sample(output_channel) * voice.gain;
        }
        value * self.duck
    }

    fn advance(&mut self) {
        if let Some(voice) = &mut self.playing {
            voice.advance();
        }
        if let Some(voice) = &mut self.fading_out {
            voice.advance();
            if voice.is_done() {
                self.fading_out = None;
            }
        }
    }

    #[cfg(test)]
    fn is_active(&self) -> bool {
        self.playing.is_some() || self.fading_out.is_some()
    }
}

/// Pure, allocation-free 4-bus mixing kernel.
///
/// Call [`MixerCore::render`] with interleaved `f32` frames; state updates
/// (`play_bgm`, `play_sfx`, `play_voice`, ...) never allocate on the heap
/// and need no locks.
pub struct MixerCore {
    sample_rate: u32,
    channels: u16,
    volumes: Arc<BusVolumes>,
    lipsync: LipSyncBus,
    voice_speaking: Arc<AtomicBool>,
    bgm: LoopChannel,
    ambient: LoopChannel,
    sfx: [Option<Playback>; MAX_SFX_VOICES],
    sfx_cursor: usize,
    voice: Option<Playback>,
    voice_rms: f32,
    fade_frames: u32,
}

impl MixerCore {
    /// Creates a silent mixer kernel at `sample_rate` and `channels`.
    ///
    /// Voice-bus RMS is published into `lipsync`; the speaking flag starts
    /// `false`.
    #[must_use]
    pub fn new(sample_rate: u32, channels: u16, lipsync: LipSyncBus) -> Self {
        let sample_rate = sample_rate.max(1);
        let channels = channels.max(1);
        let fade_frames = fade_frames_for(sample_rate, DEFAULT_CROSSFADE_MS);
        Self {
            sample_rate,
            channels,
            volumes: Arc::new(BusVolumes::new()),
            lipsync,
            voice_speaking: Arc::new(AtomicBool::new(false)),
            bgm: LoopChannel::new(fade_frames),
            ambient: LoopChannel::new(fade_frames),
            sfx: std::array::from_fn(|_| None),
            sfx_cursor: 0,
            voice: None,
            voice_rms: 0.0,
            fade_frames,
        }
    }

    /// Shares an existing volume set between controller and kernel.
    #[must_use]
    pub fn with_shared_volumes(mut self, volumes: Arc<BusVolumes>) -> Self {
        self.volumes = volumes;
        self
    }

    /// Shares an existing speaking flag between controller and kernel.
    #[must_use]
    pub fn with_speaking_flag(mut self, flag: Arc<AtomicBool>) -> Self {
        self.voice_speaking = flag;
        self
    }

    /// Mixer output sample rate in Hz.
    #[must_use]
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Mixer output channel count.
    #[must_use]
    pub fn channels(&self) -> u16 {
        self.channels
    }

    /// Shared volume controls.
    #[must_use]
    pub fn volumes(&self) -> &BusVolumes {
        &self.volumes
    }

    /// The lip-sync bus this mixer publishes Voice-bus RMS into.
    #[must_use]
    pub fn lipsync_bus(&self) -> LipSyncBus {
        self.lipsync.clone()
    }

    /// Lock-free speaking flag shared with echo suppression.
    #[must_use]
    pub fn speaking_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.voice_speaking)
    }

    /// True while the Voice bus has an active clip.
    #[must_use]
    pub fn is_voice_speaking(&self) -> bool {
        self.voice_speaking.load(Ordering::Acquire)
    }

    /// Sets one bus gain (`0.0..=1.0`).
    pub fn set_volume(&self, bus: Bus, volume: f32) {
        self.volumes.set_volume(bus, volume);
    }

    /// Sets the master gain (`0.0..=1.0`).
    pub fn set_master_volume(&self, volume: f32) {
        self.volumes.set_master(volume);
    }

    /// Sets the BGM/Ambient crossfade duration (`0` disables crossfading).
    pub fn set_crossfade_ms(&mut self, fade_ms: u32) {
        let frames = fade_frames_for(self.sample_rate, fade_ms);
        self.fade_frames = frames;
        self.bgm.fade_frames = frames;
        self.ambient.fade_frames = frames;
    }

    /// Multiplies the ambient bus by `duck` (for example `0.35` on the
    /// world-map route).
    pub fn set_ambient_duck(&mut self, duck: f32) {
        self.ambient.duck = sanitize_gain(duck);
    }

    /// Replaces the looping BGM clip (`None` stops with a crossfade).
    pub fn play_bgm(&mut self, clip: Option<&Clip>) {
        let sample_rate = self.sample_rate;
        self.bgm.set(clip, sample_rate);
    }

    /// Replaces the looping ambient clip (`None` stops with a crossfade).
    pub fn play_ambient(&mut self, clip: Option<&Clip>) {
        let sample_rate = self.sample_rate;
        self.ambient.set(clip, sample_rate);
    }

    /// Triggers a polyphonic SFX one-shot.
    pub fn play_sfx(&mut self, clip: &Clip) {
        let slot = self
            .sfx
            .iter()
            .position(Option::is_none)
            .unwrap_or(self.sfx_cursor);
        self.sfx[slot] = Some(Playback::new(clip, self.sample_rate, false));
        self.sfx_cursor = (slot + 1) % MAX_SFX_VOICES;
    }

    /// Replaces the exclusive Voice-bus clip and marks speech active.
    pub fn play_voice(&mut self, clip: &Clip) {
        self.voice = Some(Playback::new(clip, self.sample_rate, false));
        self.voice_speaking.store(true, Ordering::Release);
    }

    /// Stops the Voice-bus clip immediately and clears lip-sync output.
    pub fn stop_voice(&mut self) {
        self.voice = None;
        self.voice_rms = 0.0;
        self.voice_speaking.store(false, Ordering::Release);
        self.lipsync.set_rms(0.0);
    }

    /// Renders interleaved output frames into `out`, replacing its
    /// contents.
    ///
    /// Only Voice-bus samples contribute to the RMS written to
    /// [`shared::LipSyncBus`].
    pub fn render(&mut self, out: &mut [f32]) {
        let channels = usize::from(self.channels);
        let frames = out.len() / channels;
        let bgm_gain = self.volumes.gain(Bus::Bgm);
        let ambient_gain = self.volumes.gain(Bus::Ambient);
        let sfx_gain = self.volumes.gain(Bus::Sfx);
        let voice_gain = self.volumes.gain(Bus::Voice);
        let mut voice_energy = 0.0_f32;
        let mut voice_samples = 0_usize;

        for frame in 0..frames {
            let base = frame * channels;
            for channel in 0..channels {
                let bgm = self.bgm.sample(channel) * bgm_gain;
                let ambient = self.ambient.sample(channel) * ambient_gain;
                let sfx = self.sfx_sample(channel) * sfx_gain;
                let voice = self.voice_sample(channel) * voice_gain;
                voice_energy += voice * voice;
                voice_samples += 1;
                out[base + channel] = bgm + ambient + sfx + voice;
            }
            self.bgm.advance();
            self.ambient.advance();
            self.advance_sfx();
            self.advance_voice();
        }
        if let Some(tail) = out.get_mut(frames * channels..) {
            tail.fill(0.0);
        }

        let rms = if voice_samples == 0 {
            0.0
        } else {
            (voice_energy / voice_samples as f32).sqrt()
        };
        let smoothed = self.voice_rms + (rms - self.voice_rms) * VOICE_RMS_SMOOTHING;
        self.voice_rms = if rms == 0.0 && smoothed < 1.0e-4 {
            0.0
        } else {
            smoothed.clamp(0.0, 1.0)
        };
        self.lipsync.set_rms(self.voice_rms);
        self.voice_speaking
            .store(self.voice.is_some(), Ordering::Release);
    }

    fn voice_sample(&self, channel: usize) -> f32 {
        self.voice
            .as_ref()
            .map_or(0.0, |voice| voice.sample(channel))
    }

    fn advance_voice(&mut self) {
        let finished = self.voice.as_mut().is_some_and(|voice| {
            voice.advance();
            voice.is_finished()
        });
        if finished {
            self.voice = None;
        }
    }

    fn sfx_sample(&self, channel: usize) -> f32 {
        let mut sum = 0.0;
        for voice in self.sfx.iter().flatten() {
            sum += voice.sample(channel);
        }
        sum
    }

    fn advance_sfx(&mut self) {
        for slot in &mut self.sfx {
            if let Some(voice) = slot.as_mut() {
                voice.advance();
            }
            if slot.as_ref().is_some_and(Playback::is_finished) {
                *slot = None;
            }
        }
    }
}

fn fade_frames_for(sample_rate: u32, fade_ms: u32) -> u32 {
    let frames = u64::from(sample_rate) * u64::from(fade_ms) / 1000;
    u32::try_from(frames).unwrap_or(u32::MAX)
}

#[derive(Debug)]
enum MixerCommand {
    Bgm(Option<Clip>),
    Ambient(Option<Clip>),
    AmbientDuck(f32),
    Sfx(Clip),
    Voice(Option<Clip>),
}

fn apply_command(core: &mut MixerCore, command: MixerCommand) {
    match command {
        MixerCommand::Bgm(clip) => core.play_bgm(clip.as_ref()),
        MixerCommand::Ambient(clip) => core.play_ambient(clip.as_ref()),
        MixerCommand::AmbientDuck(duck) => core.set_ambient_duck(duck),
        MixerCommand::Sfx(clip) => core.play_sfx(&clip),
        MixerCommand::Voice(Some(clip)) => core.play_voice(&clip),
        MixerCommand::Voice(None) => core.stop_voice(),
    }
}

/// Controller-side handle for the live mixer.
///
/// Commands cross into the audio callback through a lock-free ring buffer;
/// the small producer mutex is only ever taken on controller threads and
/// is never touched by the callback.
pub struct MixerControl {
    volumes: Arc<BusVolumes>,
    lipsync: LipSyncBus,
    voice_speaking: Arc<AtomicBool>,
    producer: Mutex<HeapProd<MixerCommand>>,
    sample_rate: u32,
    channels: u16,
}

impl MixerControl {
    /// Mixer output sample rate in Hz (decoded clips are resampled to this).
    #[must_use]
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Mixer output channel count.
    #[must_use]
    pub fn channels(&self) -> u16 {
        self.channels
    }

    /// The shared lip-sync bus.
    #[must_use]
    pub fn lipsync_bus(&self) -> LipSyncBus {
        self.lipsync.clone()
    }

    /// Shared volume controls.
    #[must_use]
    pub fn volumes(&self) -> Arc<BusVolumes> {
        Arc::clone(&self.volumes)
    }

    /// Lock-free speaking flag shared with echo suppression.
    #[must_use]
    pub fn speaking_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.voice_speaking)
    }

    /// True while the Voice bus has an active clip.
    #[must_use]
    pub fn is_voice_speaking(&self) -> bool {
        self.voice_speaking.load(Ordering::Acquire)
    }

    /// Sets one bus gain (`0.0..=1.0`).
    pub fn set_volume(&self, bus: Bus, volume: f32) {
        self.volumes.set_volume(bus, volume);
    }

    /// Sets the master gain (`0.0..=1.0`).
    pub fn set_master_volume(&self, volume: f32) {
        self.volumes.set_master(volume);
    }

    /// Decodes an asset through `store` at the mixer's output sample rate.
    ///
    /// # Errors
    ///
    /// Returns [`AudioMixerError::Decode`] for asset or decoding failures.
    pub fn load_clip(&self, store: &dyn AssetStore, rel: &str) -> AudioMixerResult<Clip> {
        let audio = decode_asset(store, rel, self.sample_rate)?;
        Ok(Clip::new(audio))
    }

    /// Decodes an in-memory audio buffer at the mixer's output sample rate.
    ///
    /// # Errors
    ///
    /// Returns [`AudioMixerError::Decode`] for malformed or unsupported bytes.
    pub fn load_clip_bytes(&self, bytes: &[u8], extension: Option<&str>) -> AudioMixerResult<Clip> {
        let audio = decode_bytes(bytes, extension, self.sample_rate)?;
        Ok(Clip::new(audio))
    }

    fn send(&self, command: MixerCommand) -> AudioMixerResult<()> {
        let mut producer = self.producer.lock().unwrap_or_else(PoisonError::into_inner);
        producer
            .try_push(command)
            .map_err(|_| AudioMixerError::QueueFull)
    }

    /// Replaces or stops the looping BGM clip.
    ///
    /// # Errors
    ///
    /// Returns [`AudioMixerError::QueueFull`] when the command queue is full.
    pub fn play_bgm(&self, clip: Option<Clip>) -> AudioMixerResult<()> {
        self.send(MixerCommand::Bgm(clip))
    }

    /// Replaces or stops the looping ambient clip.
    ///
    /// # Errors
    ///
    /// Returns [`AudioMixerError::QueueFull`] when the command queue is full.
    pub fn play_ambient(&self, clip: Option<Clip>) -> AudioMixerResult<()> {
        self.send(MixerCommand::Ambient(clip))
    }

    /// Sets the ambient bus duck multiplier.
    ///
    /// # Errors
    ///
    /// Returns [`AudioMixerError::QueueFull`] when the command queue is full.
    pub fn set_ambient_duck(&self, duck: f32) -> AudioMixerResult<()> {
        self.send(MixerCommand::AmbientDuck(duck))
    }

    /// Triggers a polyphonic SFX one-shot.
    ///
    /// # Errors
    ///
    /// Returns [`AudioMixerError::QueueFull`] when the command queue is full.
    pub fn play_sfx(&self, clip: Clip) -> AudioMixerResult<()> {
        self.send(MixerCommand::Sfx(clip))
    }

    /// Replaces the exclusive Voice-bus clip.
    ///
    /// # Errors
    ///
    /// Returns [`AudioMixerError::QueueFull`] when the command queue is full.
    pub fn play_voice(&self, clip: Clip) -> AudioMixerResult<()> {
        self.send(MixerCommand::Voice(Some(clip)))
    }

    /// Stops the exclusive Voice-bus clip immediately.
    ///
    /// # Errors
    ///
    /// Returns [`AudioMixerError::QueueFull`] when the command queue is full.
    pub fn stop_voice(&self) -> AudioMixerResult<()> {
        self.send(MixerCommand::Voice(None))
    }
}

impl VoiceSink for MixerControl {
    fn play_voice(&self, clip: Clip) -> Result<(), VoicePlayerError> {
        MixerControl::play_voice(self, clip)
            .map_err(|error| VoicePlayerError::Output(error.to_string()))
    }

    fn stop_voice(&self) {
        let _ = MixerControl::stop_voice(self);
    }

    fn is_voice_speaking(&self) -> bool {
        self.voice_speaking.load(Ordering::Acquire)
    }
}

/// Live 4-bus mixer owning the single `cpal` output stream.
pub struct AudioMixer {
    control: Arc<MixerControl>,
    _stream: cpal::Stream,
}

impl AudioMixer {
    /// Opens the default output device and starts the low-latency stream.
    ///
    /// # Errors
    ///
    /// Returns [`AudioMixerError::Device`] when no output device can be
    /// opened, [`AudioMixerError::UnsupportedSampleFormat`] for formats the
    /// mixer cannot write, and [`AudioMixerError::BuildStream`] when the
    /// stream fails to start.
    pub fn start() -> AudioMixerResult<Self> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| AudioMixerError::Device("no default output device".to_owned()))?;
        let supported = device
            .default_output_config()
            .map_err(|error| AudioMixerError::Device(error.to_string()))?;
        let format = supported.sample_format();
        let config: StreamConfig = supported.into();
        let lipsync = (*crate::audio::shared_lip_sync_bus()).clone();
        let speaking = crate::audio::shared_voice_speaking();
        Self::build(device, config, format, lipsync, speaking)
    }

    /// Starts the mixer wired to explicit shared [`LipSyncBus`] and speaking flag.
    ///
    /// # Errors
    ///
    /// Returns [`AudioMixerError`] when no default output device exists or
    /// stream creation fails.
    pub fn start_with_shared(
        lipsync: LipSyncBus,
        voice_speaking: Arc<AtomicBool>,
    ) -> AudioMixerResult<Self> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| AudioMixerError::Device("no default output device".to_owned()))?;
        let supported = device
            .default_output_config()
            .map_err(|error| AudioMixerError::Device(error.to_string()))?;
        let format = supported.sample_format();
        let config: StreamConfig = supported.into();
        Self::build(device, config, format, lipsync, voice_speaking)
    }

    fn build(
        device: cpal::Device,
        config: StreamConfig,
        format: SampleFormat,
        lipsync: LipSyncBus,
        voice_speaking: Arc<AtomicBool>,
    ) -> AudioMixerResult<Self> {
        let channels = config.channels;
        let sample_rate = config.sample_rate;
        let (control, consumer, core) =
            create_mixer_with_shared(sample_rate, channels, lipsync, voice_speaking);
        let stream = match format {
            SampleFormat::F32 => build_stream::<f32>(&device, &config, core, consumer, channels),
            SampleFormat::F64 => build_stream::<f64>(&device, &config, core, consumer, channels),
            SampleFormat::I16 => build_stream::<i16>(&device, &config, core, consumer, channels),
            SampleFormat::U16 => build_stream::<u16>(&device, &config, core, consumer, channels),
            SampleFormat::I32 => build_stream::<i32>(&device, &config, core, consumer, channels),
            SampleFormat::I8 => build_stream::<i8>(&device, &config, core, consumer, channels),
            SampleFormat::U8 => build_stream::<u8>(&device, &config, core, consumer, channels),
            other => return Err(AudioMixerError::UnsupportedSampleFormat(other)),
        }?;
        Ok(Self {
            control,
            _stream: stream,
        })
    }

    /// Shared controller handle (also usable as a [`VoiceSink`]).
    #[must_use]
    pub fn control(&self) -> Arc<MixerControl> {
        Arc::clone(&self.control)
    }

    /// Mixer output sample rate in Hz.
    #[must_use]
    pub fn sample_rate(&self) -> u32 {
        self.control.sample_rate()
    }

    /// Mixer output channel count.
    #[must_use]
    pub fn channels(&self) -> u16 {
        self.control.channels()
    }

    /// The shared lip-sync bus.
    #[must_use]
    pub fn lipsync_bus(&self) -> LipSyncBus {
        self.control.lipsync_bus()
    }

    /// Shared volume controls.
    #[must_use]
    pub fn volumes(&self) -> Arc<BusVolumes> {
        self.control.volumes()
    }

    /// Lock-free speaking flag shared with echo suppression.
    #[must_use]
    pub fn speaking_flag(&self) -> Arc<AtomicBool> {
        self.control.speaking_flag()
    }

    /// True while the Voice bus has an active clip.
    #[must_use]
    pub fn is_voice_speaking(&self) -> bool {
        self.control.is_voice_speaking()
    }

    /// Sets one bus gain (`0.0..=1.0`).
    pub fn set_volume(&self, bus: Bus, volume: f32) {
        self.control.set_volume(bus, volume);
    }

    /// Sets the master gain (`0.0..=1.0`).
    pub fn set_master_volume(&self, volume: f32) {
        self.control.set_master_volume(volume);
    }

    /// Decodes an asset through `store` at the mixer's output sample rate.
    ///
    /// # Errors
    ///
    /// Returns [`AudioMixerError::Decode`] for asset or decoding failures.
    pub fn load_clip(&self, store: &dyn AssetStore, rel: &str) -> AudioMixerResult<Clip> {
        self.control.load_clip(store, rel)
    }

    /// Replaces or stops the looping BGM clip.
    ///
    /// # Errors
    ///
    /// Returns [`AudioMixerError::QueueFull`] when the command queue is full.
    pub fn play_bgm(&self, clip: Option<Clip>) -> AudioMixerResult<()> {
        self.control.play_bgm(clip)
    }

    /// Replaces or stops the looping ambient clip.
    ///
    /// # Errors
    ///
    /// Returns [`AudioMixerError::QueueFull`] when the command queue is full.
    pub fn play_ambient(&self, clip: Option<Clip>) -> AudioMixerResult<()> {
        self.control.play_ambient(clip)
    }

    /// Triggers a polyphonic SFX one-shot.
    ///
    /// # Errors
    ///
    /// Returns [`AudioMixerError::QueueFull`] when the command queue is full.
    pub fn play_sfx(&self, clip: Clip) -> AudioMixerResult<()> {
        self.control.play_sfx(clip)
    }

    /// Replaces the exclusive Voice-bus clip.
    ///
    /// # Errors
    ///
    /// Returns [`AudioMixerError::QueueFull`] when the command queue is full.
    pub fn play_voice(&self, clip: Clip) -> AudioMixerResult<()> {
        self.control.play_voice(clip)
    }

    /// Stops the exclusive Voice-bus clip immediately.
    ///
    /// # Errors
    ///
    /// Returns [`AudioMixerError::QueueFull`] when the command queue is full.
    pub fn stop_voice(&self) -> AudioMixerResult<()> {
        self.control.stop_voice()
    }
}

fn create_mixer_with_shared(
    sample_rate: u32,
    channels: u16,
    lipsync: LipSyncBus,
    voice_speaking: Arc<AtomicBool>,
) -> (Arc<MixerControl>, HeapCons<MixerCommand>, MixerCore) {
    let volumes = Arc::new(BusVolumes::new());
    let ring = HeapRb::<MixerCommand>::new(COMMAND_CAPACITY);
    let (producer, consumer) = ring.split();
    let core = MixerCore::new(sample_rate, channels, lipsync.clone())
        .with_shared_volumes(Arc::clone(&volumes))
        .with_speaking_flag(Arc::clone(&voice_speaking));
    let control = Arc::new(MixerControl {
        volumes,
        lipsync,
        voice_speaking,
        producer: Mutex::new(producer),
        sample_rate: sample_rate.max(1),
        channels: channels.max(1),
    });
    (control, consumer, core)
}

#[cfg(test)]
fn create_mixer(
    sample_rate: u32,
    channels: u16,
) -> (Arc<MixerControl>, HeapCons<MixerCommand>, MixerCore) {
    create_mixer_with_shared(
        sample_rate,
        channels,
        LipSyncBus::new(),
        Arc::new(AtomicBool::new(false)),
    )
}

fn build_stream<T>(
    device: &cpal::Device,
    config: &StreamConfig,
    mut core: MixerCore,
    mut consumer: HeapCons<MixerCommand>,
    channels: u16,
) -> AudioMixerResult<cpal::Stream>
where
    T: SizedSample + FromSample<f32>,
{
    let channel_count = usize::from(channels.max(1));
    let mut scratch = vec![0.0_f32; SCRATCH_FRAMES * channel_count];
    let stream = device
        .build_output_stream(
            *config,
            move |data: &mut [T], _info: &cpal::OutputCallbackInfo| {
                while let Some(command) = consumer.try_pop() {
                    apply_command(&mut core, command);
                }
                let mut offset = 0_usize;
                while offset < data.len() {
                    let remaining = data.len() - offset;
                    let max_samples = scratch.len().min(remaining);
                    let frames = max_samples / channel_count;
                    if frames == 0 {
                        for sample in &mut data[offset..] {
                            *sample = T::from_sample(0.0_f32);
                        }
                        break;
                    }
                    let sample_len = frames * channel_count;
                    core.render(&mut scratch[..sample_len]);
                    for (dst, src) in data[offset..offset + sample_len]
                        .iter_mut()
                        .zip(scratch[..sample_len].iter())
                    {
                        *dst = T::from_sample(*src);
                    }
                    offset += sample_len;
                }
            },
            |error| tracing::error!(%error, "audio output stream error"),
            None,
        )
        .map_err(|error| AudioMixerError::BuildStream(error.to_string()))?;
    stream
        .play()
        .map_err(|error| AudioMixerError::BuildStream(error.to_string()))?;
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_core(sample_rate: u32, channels: u16) -> (MixerCore, LipSyncBus) {
        let bus = LipSyncBus::new();
        let mut core = MixerCore::new(sample_rate, channels, bus.clone());
        core.set_crossfade_ms(0);
        (core, bus)
    }

    fn constant_clip(sample_rate: u32, channels: u16, frames: usize, value: f32) -> Clip {
        let samples = vec![value; frames * usize::from(channels)];
        Clip::new(DecodedAudio::new(sample_rate, channels, samples))
    }

    fn render_frames(core: &mut MixerCore, frames: usize) -> Vec<f32> {
        let mut out = vec![0.0_f32; frames * usize::from(core.channels())];
        core.render(&mut out);
        out
    }

    #[test]
    fn bgm_and_ambient_never_write_to_lipsync_bus() {
        let (mut core, bus) = test_core(1_000, 2);
        let clip = constant_clip(1_000, 2, 200, 0.5);

        core.play_bgm(Some(&clip));
        let out = render_frames(&mut core, 8);
        assert!(out.iter().all(|sample| (sample - 0.5).abs() < 1.0e-5));
        assert_eq!(bus.rms(), 0.0, "BGM must not move LipSyncBus");
        assert!(!core.is_voice_speaking());

        core.play_bgm(None);
        core.play_ambient(Some(&clip));
        let out = render_frames(&mut core, 8);
        assert!(out.iter().all(|sample| (sample - 0.5).abs() < 1.0e-5));
        assert_eq!(bus.rms(), 0.0, "ambient must not move LipSyncBus");
        assert!(!core.is_voice_speaking());
    }

    #[test]
    fn sfx_polyphony_sums_voices_and_leaves_lipsync_silent() {
        let (mut core, bus) = test_core(1_000, 1);
        let first = constant_clip(1_000, 1, 4, 0.25);
        let second = constant_clip(1_000, 1, 4, 0.5);
        core.play_sfx(&first);
        core.play_sfx(&second);
        let out = render_frames(&mut core, 2);
        for sample in &out {
            assert!(
                (sample - 0.75).abs() < 1.0e-5,
                "expected summed SFX 0.75, got {sample}"
            );
        }
        assert_eq!(bus.rms(), 0.0, "SFX must not move LipSyncBus");

        let _ = render_frames(&mut core, 2);
        let silent = render_frames(&mut core, 3);
        assert!(
            silent.iter().all(|sample| *sample == 0.0),
            "one-shots must stop after their frames"
        );
    }

    #[test]
    fn voice_bus_drives_lipsync_and_speaking_flag() {
        let (mut core, bus) = test_core(1_000, 1);
        let clip = constant_clip(1_000, 1, 50, 0.5);
        core.play_voice(&clip);
        assert!(core.is_voice_speaking());

        let out = render_frames(&mut core, 10);
        assert!(out.iter().all(|sample| (sample - 0.5).abs() < 1.0e-5));
        assert!(
            bus.rms() > 0.0,
            "voice playback must publish positive Lipsync RMS"
        );
        assert!(core.is_voice_speaking(), "clip still has frames remaining");

        render_frames(&mut core, 50);
        assert!(
            !core.is_voice_speaking(),
            "speaking flag clears once the clip finishes"
        );
        for _ in 0..100 {
            render_frames(&mut core, 10);
        }
        assert_eq!(bus.rms(), 0.0, "RMS decays back to silence after speech");
    }

    #[test]
    fn voice_stop_clears_flag_and_lipsync_rms() {
        let (mut core, bus) = test_core(1_000, 2);
        let clip = constant_clip(1_000, 2, 100, 0.6);
        core.play_voice(&clip);
        render_frames(&mut core, 4);
        assert!(bus.rms() > 0.0);

        core.stop_voice();
        assert!(!core.is_voice_speaking());
        assert_eq!(bus.rms(), 0.0);
        let out = render_frames(&mut core, 4);
        assert!(out.iter().all(|sample| *sample == 0.0));
    }

    #[test]
    fn muted_voice_bus_is_heard_as_silence_on_lipsync() {
        let (mut core, bus) = test_core(1_000, 1);
        core.set_volume(Bus::Voice, 0.0);
        let clip = constant_clip(1_000, 1, 20, 0.5);
        core.play_voice(&clip);
        let out = render_frames(&mut core, 10);
        assert!(out.iter().all(|sample| *sample == 0.0));
        assert_eq!(bus.rms(), 0.0);
    }

    #[test]
    fn bus_volumes_scale_independently() {
        let (mut core, _bus) = test_core(1_000, 2);
        let bgm = constant_clip(1_000, 2, 100, 0.5);
        let ambient = constant_clip(1_000, 2, 100, 0.25);
        let sfx = constant_clip(1_000, 2, 100, 0.1);
        let voice = constant_clip(1_000, 2, 100, 0.4);
        core.set_volume(Bus::Bgm, 0.5);
        core.set_volume(Bus::Ambient, 0.0);
        core.set_volume(Bus::Sfx, 1.0);
        core.set_volume(Bus::Voice, 0.25);
        core.play_bgm(Some(&bgm));
        core.play_ambient(Some(&ambient));
        core.play_sfx(&sfx);
        core.play_voice(&voice);

        let out = render_frames(&mut core, 1);
        let expected = 0.5 * 0.5 + 0.1 + 0.4 * 0.25;
        assert!(
            (out[0] - expected).abs() < 1.0e-5,
            "expected {expected}, got {}",
            out[0]
        );

        core.set_master_volume(0.5);
        let out = render_frames(&mut core, 1);
        assert!(
            (out[0] - expected * 0.5).abs() < 1.0e-5,
            "master must scale every bus: got {}",
            out[0]
        );
    }

    #[test]
    fn volumes_clamp_and_sanitize_non_finite_values() {
        let volumes = BusVolumes::new();
        volumes.set_volume(Bus::Bgm, 2.0);
        assert_eq!(volumes.volume(Bus::Bgm), 1.0);
        volumes.set_volume(Bus::Bgm, f32::NAN);
        assert_eq!(volumes.volume(Bus::Bgm), 0.0);
        volumes.set_master(-1.0);
        assert_eq!(volumes.master(), 0.0);
        assert_eq!(volumes.gain(Bus::Voice), 0.0);
    }

    #[test]
    fn bgm_crossfades_from_outgoing_to_incoming_clip() {
        let bus = LipSyncBus::new();
        let mut core = MixerCore::new(1_000, 1, bus);
        core.set_crossfade_ms(100);

        let loud = constant_clip(1_000, 1, 2_000, 1.0);
        let silent = constant_clip(1_000, 1, 2_000, 0.0);
        core.play_bgm(Some(&loud));
        render_frames(&mut core, 101);
        let steady = render_frames(&mut core, 1);
        assert!(
            (steady[0] - 1.0).abs() < 1.0e-4,
            "old clip fully faded in: {}",
            steady[0]
        );

        core.play_bgm(Some(&silent));
        let during = render_frames(&mut core, 50);
        let midpoint = during[49];
        assert!(
            (midpoint - 0.51).abs() < 0.02,
            "expected roughly half gain at crossfade midpoint, got {midpoint}"
        );
        let _ = render_frames(&mut core, 50);
        let after = render_frames(&mut core, 10);
        assert!(
            after.iter().all(|sample| sample.abs() < 1.0e-5),
            "outgoing clip must be silent once the crossfade finishes"
        );

        core.play_bgm(None);
        render_frames(&mut core, 120);
        assert!(
            !core.bgm.is_active(),
            "stopped loop should drain its voices"
        );
    }

    #[test]
    fn ambient_replace_and_stop_crossfade_cleanly() {
        let (mut core, _bus) = test_core(1_000, 1);
        let first = constant_clip(1_000, 1, 200, 0.8);
        core.play_ambient(Some(&first));
        let out = render_frames(&mut core, 4);
        assert!((out[0] - 0.8).abs() < 1.0e-5);

        core.play_ambient(None);
        let out = render_frames(&mut core, 2);
        assert!(out.iter().all(|sample| *sample == 0.0));
        assert!(!core.ambient.is_active());
    }

    #[test]
    fn ambient_duck_scales_only_the_ambient_bus() {
        let (mut core, _bus) = test_core(1_000, 1);
        let ambient = constant_clip(1_000, 1, 100, 0.8);
        let bgm = constant_clip(1_000, 1, 100, 0.4);
        core.set_ambient_duck(0.35);
        core.play_ambient(Some(&ambient));
        core.play_bgm(Some(&bgm));
        let out = render_frames(&mut core, 1);
        let expected = 0.8 * 0.35 + 0.4;
        assert!((out[0] - expected).abs() < 1.0e-5);
    }

    #[test]
    fn clip_rate_slows_down_playback_positions() {
        let (mut core, _bus) = test_core(1_000, 1);
        let clip = constant_clip(1_000, 1, 10, 0.5).with_rate(0.5);
        core.play_voice(&clip);
        let out = render_frames(&mut core, 10);
        assert!(out.iter().all(|sample| (sample - 0.5).abs() < 1.0e-5));
        assert!(
            core.is_voice_speaking(),
            "half-rate clip should still have frames after 10 output frames"
        );
        render_frames(&mut core, 12);
        assert!(!core.is_voice_speaking());
    }

    #[test]
    fn render_zero_fills_trailing_partial_frame() {
        let (mut core, _bus) = test_core(1_000, 2);
        let clip = constant_clip(1_000, 2, 10, 0.5);
        core.play_voice(&clip);
        let mut out = vec![9.0_f32; 5];
        core.render(&mut out);
        assert_eq!(out[0], 0.5);
        assert_eq!(out[1], 0.5);
        assert_eq!(out[2], 0.5);
        assert_eq!(out[3], 0.5);
        assert_eq!(out[4], 0.0, "partial trailing frame is zeroed");
    }

    #[test]
    fn clip_playback_duration_scales_inversely_with_rate() {
        let clip = constant_clip(1_000, 1, 100, 0.5);
        assert_eq!(clip.duration_ms(), 100);
        assert_eq!(clip.playback_duration_ms(), 100);

        let slow = clip.with_rate(0.5);
        assert_eq!(slow.playback_duration_ms(), 200);

        let asmr = constant_clip(1_000, 1, 1_000, 0.5).with_rate(0.93);
        assert_eq!(asmr.playback_duration_ms(), 1_076);

        let ignored = constant_clip(1_000, 1, 100, 0.5).with_rate(0.0);
        assert_eq!(ignored.rate(), 1.0);
        assert_eq!(ignored.playback_duration_ms(), 100);
    }
}
