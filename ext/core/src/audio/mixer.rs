//! Custom 4-bus `cpal` audio mixer (`BGM`, `Ambient`, `SFX`, `Voice`).
//!
//! The mixing math lives in [`MixerCore::render`], an allocation-free kernel
//! that unit tests drive headlessly. [`mixer_control`] opens one output stream
//! on first use and hands out its [`MixerControl`], which moves commands and
//! decoded clips across a lock-free `ringbuf` channel; the `cpal` callback
//! never allocates, frees a clip, locks, or touches disk.
//!
//! Only the **Voice** bus publishes loudness to [`shared::LipSyncBus`]:
//! BGM, ambient, and SFX samples never contribute to the lip-sync RMS.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, StreamConfig};
use futures_util::future::BoxFuture;
use nsh_core::prelude::*;
use ringbuf::traits::{Consumer, Producer, Split};
use ringbuf::{HeapCons, HeapProd, HeapRb};
use shared::{AssetStore, Envelope, LipSyncBus};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use super::decoder::{AudioDecodeError, DecodedAudio, decode_asset, decode_bytes};
use crate::state::config::Settings;

/// Default crossfade duration for BGM/Ambient switches, in milliseconds.
const DEFAULT_CROSSFADE_MS: u32 = 300;

/// Capacity of the lock-free command ring buffer (commands, not frames).
const COMMAND_CAPACITY: usize = 64;

/// Clips that may wait behind the playing voice clip. A long reply makes a
/// handful of beats, but old history entries recorded one clip per sentence.
const VOICE_QUEUE_CAPACITY: usize = 64;

/// Overlap between two queued voice clips, in milliseconds.
const VOICE_CROSSFADE_MS: u32 = 15;

/// Capacity of the callback's [`VoiceEvent`] ring, and how many starts the
/// controller remembers.
const VOICE_EVENT_CAPACITY: usize = 2 * VOICE_QUEUE_CAPACITY;

/// How often [`VoiceSink::wait_voice_started`] looks for its clip.
const VOICE_START_POLL: Duration = Duration::from_millis(5);

/// Maximum number of simultaneous polyphonic SFX voices.
const MAX_SFX_VOICES: usize = 8;

/// Number of output frames rendered per scratch buffer pass in the callback.
const SCRATCH_FRAMES: usize = 512;

/// Time constant of the Voice-bus RMS smoothing, in seconds. Applied per
/// rendered frame count, so the mouth moves alike on every device buffer size.
const VOICE_RMS_TAU: f32 = 0.025;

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
struct BusVolumes {
    buses: [AtomicU32; 4],
    master: AtomicU32,
}

impl BusVolumes {
    /// Every bus and the master at `1.0`.
    fn new() -> Self {
        let unity = || AtomicU32::new(1.0_f32.to_bits());
        Self {
            buses: std::array::from_fn(|_| unity()),
            master: unity(),
        }
    }

    /// Sets one bus gain (`0.0..=1.0`; non-finite values become `0.0`).
    fn set_volume(&self, bus: Bus, volume: f32) {
        self.buses[bus as usize].store(sanitize_gain(volume).to_bits(), Ordering::Relaxed);
    }

    /// Sets the master gain (`0.0..=1.0`; non-finite values become `0.0`).
    fn set_master(&self, volume: f32) {
        self.master
            .store(sanitize_gain(volume).to_bits(), Ordering::Relaxed);
    }

    /// Effective gain applied to `bus` (`master * bus`).
    fn gain(&self, bus: Bus) -> f32 {
        let load = |cell: &AtomicU32| f32::from_bits(cell.load(Ordering::Relaxed));
        load(&self.master) * load(&self.buses[bus as usize])
    }
}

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

/// Decoded audio ready for playback on the mixer.
///
/// The clip holds an `Arc` to the decoded PCM so queueing it across the
/// lock-free command channel never copies sample data.
#[derive(Debug, Clone)]
pub struct Clip {
    audio: Arc<DecodedAudio>,
    fx: PlaybackFx,
    envelope: Option<Envelope>,
}

impl Clip {
    /// Wraps decoded audio with unity gain and playback rate.
    #[must_use]
    pub fn new(audio: DecodedAudio) -> Self {
        Self {
            audio: Arc::new(audio),
            fx: PlaybackFx::default(),
            envelope: None,
        }
    }

    /// Applies a gain (`0.0..=1.0`) and a playback rate; a rate that is not a
    /// positive number keeps the clip at its own speed.
    #[must_use]
    pub fn with_fx(mut self, fx: PlaybackFx) -> Self {
        self.fx = PlaybackFx {
            gain: sanitize_gain(fx.gain),
            rate: if fx.rate.is_finite() && fx.rate > 0.0 {
                fx.rate
            } else {
                1.0
            },
        };
        self
    }

    /// Attaches the recorded loudness that drives the mouth while the clip
    /// plays on the Voice bus (`None` uses the live Voice-bus RMS).
    #[must_use]
    pub fn with_envelope(mut self, envelope: Option<Envelope>) -> Self {
        self.envelope = envelope;
        self
    }

    /// Number of frames in the clip.
    #[must_use]
    pub fn frames(&self) -> usize {
        self.audio.frames()
    }

    /// Playback duration in milliseconds at the clip's playback rate.
    #[must_use]
    pub fn playback_duration_ms(&self) -> u64 {
        (self.audio.duration_ms() as f64 / f64::from(self.fx.rate)).ceil() as u64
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
        let step = (clip_rate / output_rate) * f64::from(clip.fx.rate);
        Self {
            clip: Arc::clone(&clip.audio),
            gain: clip.fx.gain,
            pos: 0.0,
            step,
            looped,
        }
    }

    fn frames(&self) -> usize {
        self.clip.frames()
    }

    /// Output frames left until a non-looping clip ends.
    fn frames_left(&self) -> u32 {
        ((self.frames() as f64 - self.pos) / self.step)
            .max(0.0)
            .ceil() as u32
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

/// What the audio callback reports about queued voice clips.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceEvent {
    /// The clip queued under this id began to play.
    Started(u64),
}

/// The end of a voice clip, overlapping the start of the next one.
struct VoiceFade {
    outgoing: Playback,
    done: u32,
    frames: u32,
}

/// Pure, allocation-free 4-bus mixing kernel owned by the audio callback.
struct MixerCore {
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
    voice_fade: Option<VoiceFade>,
    /// Never grows past its initial capacity: the callback must not allocate.
    voice_queue: VecDeque<(u64, Playback)>,
    voice_events: HeapProd<VoiceEvent>,
    crossfade_frames: u32,
    voice_rms: f32,
}

impl MixerCore {
    /// Creates a silent mixer kernel that publishes the Voice-bus RMS into
    /// `lipsync`, its activity into `voice_speaking` and the queued clips it
    /// starts into `voice_events`.
    fn new(
        sample_rate: u32,
        channels: u16,
        volumes: Arc<BusVolumes>,
        lipsync: LipSyncBus,
        voice_speaking: Arc<AtomicBool>,
        voice_events: HeapProd<VoiceEvent>,
    ) -> Self {
        let fade_frames = fade_frames_for(sample_rate, DEFAULT_CROSSFADE_MS);
        Self {
            sample_rate,
            channels,
            volumes,
            lipsync,
            voice_speaking,
            bgm: LoopChannel::new(fade_frames),
            ambient: LoopChannel::new(fade_frames),
            sfx: std::array::from_fn(|_| None),
            sfx_cursor: 0,
            voice: None,
            voice_fade: None,
            voice_queue: VecDeque::with_capacity(VOICE_QUEUE_CAPACITY),
            voice_events,
            crossfade_frames: fade_frames_for(sample_rate, VOICE_CROSSFADE_MS),
            voice_rms: 0.0,
        }
    }

    fn apply(&mut self, command: MixerCommand) {
        match command {
            MixerCommand::Loop(LoopBus::Bgm, clip) => {
                self.bgm.set(clip.as_ref(), self.sample_rate);
            }
            MixerCommand::Loop(LoopBus::Ambient, clip) => {
                self.ambient.set(clip.as_ref(), self.sample_rate);
            }
            MixerCommand::AmbientDuck(duck) => self.ambient.duck = sanitize_gain(duck),
            MixerCommand::Sfx(clip) => self.play_sfx(&clip),
            MixerCommand::Voice(Some(clip)) => {
                self.clear_voice();
                self.voice = Some(Playback::new(&clip, self.sample_rate, false));
                self.voice_speaking.store(true, Ordering::Release);
            }
            MixerCommand::QueueVoice { id, clip } => {
                if self.voice_queue.len() < VOICE_QUEUE_CAPACITY {
                    let playback = Playback::new(&clip, self.sample_rate, false);
                    self.voice_queue.push_back((id, playback));
                }
                if self.voice.is_none() {
                    self.start_queued_voice();
                }
                self.voice_speaking.store(true, Ordering::Release);
            }
            MixerCommand::Voice(None) => {
                self.clear_voice();
                self.voice_rms = 0.0;
                self.voice_speaking.store(false, Ordering::Release);
                self.lipsync.set_rms(0.0);
            }
        }
    }

    /// Drops the playing voice clip and everything queued behind it.
    fn clear_voice(&mut self) {
        self.voice = None;
        self.voice_fade = None;
        self.voice_queue.clear();
    }

    /// Starts the next queued voice clip, fading out the one still playing.
    fn start_queued_voice(&mut self) {
        let Some((id, next)) = self.voice_queue.pop_front() else {
            return;
        };
        self.voice_fade = self.voice.take().map(|outgoing| VoiceFade {
            frames: outgoing.frames_left().min(next.frames_left()).max(1),
            outgoing,
            done: 0,
        });
        self.voice = Some(next);
        let _ = self.voice_events.try_push(VoiceEvent::Started(id));
    }

    /// Triggers a one-shot, replacing the oldest when all slots are busy.
    fn play_sfx(&mut self, clip: &Clip) {
        let slot = self
            .sfx
            .iter()
            .position(Option::is_none)
            .unwrap_or(self.sfx_cursor);
        self.sfx[slot] = Some(Playback::new(clip, self.sample_rate, false));
        self.sfx_cursor = (slot + 1) % MAX_SFX_VOICES;
    }

    /// Renders interleaved output frames into `out`, replacing its
    /// contents.
    ///
    /// Only Voice-bus samples contribute to the RMS written to
    /// [`shared::LipSyncBus`].
    fn render(&mut self, out: &mut [f32]) {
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
        let elapsed = frames as f32 / self.sample_rate as f32;
        let blend = 1.0 - (-elapsed / VOICE_RMS_TAU).exp();
        let smoothed = self.voice_rms + (rms - self.voice_rms) * blend;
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
        let voice = self
            .voice
            .as_ref()
            .map_or(0.0, |voice| voice.sample(channel));
        self.voice_fade.as_ref().map_or(voice, |fade| {
            let t = (fade.done + 1) as f32 / (fade.frames + 1) as f32;
            fade.outgoing.sample(channel) * (1.0 - t) + voice * t
        })
    }

    fn advance_voice(&mut self) {
        if let Some(fade) = &mut self.voice_fade {
            fade.outgoing.advance();
            fade.done += 1;
            if fade.done >= fade.frames {
                self.voice_fade = None;
            }
        }
        if let Some(voice) = &mut self.voice {
            voice.advance();
        }
        // More than one pass only skips clips without any frames.
        while let Some(voice) = &self.voice {
            if voice.is_finished() {
                self.voice = None;
                self.voice_fade = None;
                self.start_queued_voice();
            } else {
                if self.voice_fade.is_none()
                    && !self.voice_queue.is_empty()
                    && voice.frames_left() <= self.crossfade_frames
                {
                    self.start_queued_voice();
                }
                break;
            }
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

/// A bus that plays one looping clip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopBus {
    /// Route-driven background music.
    Bgm,
    /// Stage + time-of-day ambience.
    Ambient,
}

#[derive(Debug)]
enum MixerCommand {
    Loop(LoopBus, Option<Clip>),
    AmbientDuck(f32),
    Sfx(Clip),
    Voice(Option<Clip>),
    QueueVoice { id: u64, clip: Clip },
}

/// Controller half of the command channel.
struct CommandQueue {
    producer: HeapProd<MixerCommand>,
    /// Every clip handed to the callback, kept until it let go of it: freeing
    /// a two-minute loop (46 MB) takes longer than an audio period.
    in_flight: Vec<Arc<DecodedAudio>>,
}

impl CommandQueue {
    fn push(&mut self, command: MixerCommand) -> AudioMixerResult<()> {
        self.in_flight.retain(|audio| Arc::strong_count(audio) > 1);
        if let MixerCommand::Loop(_, Some(clip))
        | MixerCommand::Sfx(clip)
        | MixerCommand::Voice(Some(clip))
        | MixerCommand::QueueVoice { clip, .. } = &command
        {
            self.in_flight.push(Arc::clone(&clip.audio));
        }
        self.producer
            .try_push(command)
            .map_err(|_| AudioMixerError::QueueFull)
    }
}

/// Output target for voice audio (the mixer in production, a recorder in
/// tests).
pub trait VoiceSink: Send + Sync {
    /// Replaces the current exclusive Voice-bus clip.
    ///
    /// # Errors
    ///
    /// Returns [`AudioMixerError::QueueFull`] when the command queue is full.
    fn play_voice(&self, clip: Clip) -> AudioMixerResult<()>;

    /// Plays `clip` right after the voice clips already playing or queued, or
    /// at once when there are none. `id` names it for
    /// [`Self::wait_voice_started`].
    ///
    /// # Errors
    ///
    /// Returns [`AudioMixerError::QueueFull`] when the command queue is full.
    fn queue_voice(&self, id: u64, clip: Clip) -> AudioMixerResult<()>;

    /// Resolves `true` once queued clip `id` has begun to play, or `false`
    /// when `cancel` fires or the output device is lost before that.
    fn wait_voice_started<'a>(
        &'a self,
        id: u64,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, bool>;

    /// Stops the active voice clip and drops the queued ones immediately.
    fn stop_voice(&self);

    /// True while a voice clip is playing.
    fn is_voice_speaking(&self) -> bool;
}

/// Controller half of the [`VoiceEvent`] channel.
struct VoiceStarts {
    events: HeapCons<VoiceEvent>,
    /// The latest clips that began to play, oldest first.
    ids: VecDeque<u64>,
}

/// Controller-side handle for the live mixer.
///
/// Commands cross into the audio callback through a lock-free ring buffer;
/// the queue mutex is only ever taken on controller threads and is never
/// touched by the callback.
pub struct MixerControl {
    volumes: Arc<BusVolumes>,
    lipsync: LipSyncBus,
    voice_speaking: Arc<AtomicBool>,
    queue: Mutex<CommandQueue>,
    voice_started: Mutex<VoiceStarts>,
    sample_rate: u32,
    /// Set once the output stream died (device unplugged, audio server gone).
    lost: AtomicBool,
}

impl MixerControl {
    /// Mixer output sample rate in Hz (decoded clips are resampled to this).
    #[must_use]
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Applies the master and bus volumes of `settings`.
    pub fn apply_volumes(&self, settings: &Settings) {
        let audio = &settings.audio;
        self.volumes.set_master(settings.app.volume);
        self.volumes.set_volume(Bus::Bgm, audio.bgm);
        self.volumes.set_volume(Bus::Ambient, audio.ambient);
        self.volumes.set_volume(Bus::Voice, audio.voice);
        self.volumes.set_volume(Bus::Sfx, audio.se);
    }

    /// Decodes an asset through `store` at the mixer's output sample rate.
    ///
    /// # Errors
    ///
    /// Returns [`AudioMixerError::Decode`] for asset or decoding failures.
    pub fn load_clip(&self, store: &dyn AssetStore, rel: &str) -> AudioMixerResult<Clip> {
        Ok(Clip::new(decode_asset(store, rel, self.sample_rate)?))
    }

    /// Decodes an in-memory audio buffer at the mixer's output sample rate.
    ///
    /// # Errors
    ///
    /// Returns [`AudioMixerError::Decode`] for malformed or unsupported bytes.
    pub fn load_clip_bytes(&self, bytes: impl Into<Vec<u8>>) -> AudioMixerResult<Clip> {
        Ok(Clip::new(decode_bytes(bytes, None, self.sample_rate)?))
    }

    fn send(&self, command: MixerCommand) -> AudioMixerResult<()> {
        self.queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(command)
    }

    /// Moves the callback's start events into the remembered ids.
    fn collect_started(&self) -> MutexGuard<'_, VoiceStarts> {
        let mut guard = self
            .voice_started
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        while let Some(VoiceEvent::Started(id)) = guard.events.try_pop() {
            if guard.ids.len() >= VOICE_EVENT_CAPACITY {
                guard.ids.pop_front();
            }
            guard.ids.push_back(id);
        }
        guard
    }

    /// Crossfades a looping bus to `clip` (`None` fades it out).
    ///
    /// # Errors
    ///
    /// Returns [`AudioMixerError::QueueFull`] when the command queue is full.
    pub fn play_loop(&self, bus: LoopBus, clip: Option<Clip>) -> AudioMixerResult<()> {
        self.send(MixerCommand::Loop(bus, clip))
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

    /// The output stream is gone for good: nothing plays any more, so release
    /// the mouth and the mic's echo gate, and let [`mixer_control`] reopen.
    fn mark_lost(&self) {
        self.lost.store(true, Ordering::Release);
        self.voice_speaking.store(false, Ordering::Release);
        self.lipsync.set_rms(0.0);
        self.lipsync.clear_envelope();
    }
}

impl VoiceSink for MixerControl {
    fn play_voice(&self, mut clip: Clip) -> AudioMixerResult<()> {
        let envelope = clip.envelope.take();
        self.send(MixerCommand::Voice(Some(clip)))?;
        match envelope {
            Some(envelope) => self.lipsync.set_envelope(envelope),
            None => self.lipsync.clear_envelope(),
        }
        Ok(())
    }

    fn queue_voice(&self, id: u64, mut clip: Clip) -> AudioMixerResult<()> {
        // Nobody may be waiting (a replay), so make room for the new event.
        drop(self.collect_started());
        // Queued clips are synthesized speech and move the mouth by loudness;
        // the callback must also never free an envelope.
        clip.envelope = None;
        self.send(MixerCommand::QueueVoice { id, clip })?;
        self.lipsync.clear_envelope();
        Ok(())
    }

    fn wait_voice_started<'a>(
        &'a self,
        id: u64,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, bool> {
        Box::pin(async move {
            loop {
                if self.collect_started().ids.contains(&id) {
                    return true;
                }
                if cancel.is_cancelled() || self.lost.load(Ordering::Acquire) {
                    return false;
                }
                tokio::select! {
                    () = cancel.cancelled() => return false,
                    () = tokio::time::sleep(VOICE_START_POLL) => {}
                }
            }
        })
    }

    fn stop_voice(&self) {
        self.lipsync.clear_envelope();
        let _ = self.send(MixerCommand::Voice(None));
    }

    fn is_voice_speaking(&self) -> bool {
        self.voice_speaking.load(Ordering::Acquire)
    }
}

/// Builds a controller and the callback side it drives.
fn create_mixer(
    sample_rate: u32,
    channels: u16,
    lipsync: LipSyncBus,
    voice_speaking: Arc<AtomicBool>,
) -> (Arc<MixerControl>, HeapCons<MixerCommand>, MixerCore) {
    let (sample_rate, channels) = (sample_rate.max(1), channels.max(1));
    let volumes = Arc::new(BusVolumes::new());
    let (producer, consumer) = HeapRb::<MixerCommand>::new(COMMAND_CAPACITY).split();
    let (event_producer, events) = HeapRb::<VoiceEvent>::new(VOICE_EVENT_CAPACITY).split();
    let core = MixerCore::new(
        sample_rate,
        channels,
        Arc::clone(&volumes),
        lipsync.clone(),
        Arc::clone(&voice_speaking),
        event_producer,
    );
    let control = Arc::new(MixerControl {
        volumes,
        lipsync,
        voice_speaking,
        queue: Mutex::new(CommandQueue {
            producer,
            in_flight: Vec::new(),
        }),
        voice_started: Mutex::new(VoiceStarts {
            events,
            ids: VecDeque::with_capacity(VOICE_EVENT_CAPACITY),
        }),
        sample_rate,
        lost: AtomicBool::new(false),
    });
    (control, consumer, core)
}

/// True when `kind` means a stream stopped for good; everything else (an
/// xrun, a rerouted default device) leaves it running.
pub(super) fn stream_lost(kind: cpal::ErrorKind) -> bool {
    matches!(
        kind,
        cpal::ErrorKind::DeviceNotAvailable
            | cpal::ErrorKind::HostUnavailable
            | cpal::ErrorKind::StreamInvalidated
    )
}

/// Opens the default output device and starts its stream.
fn open_output() -> AudioMixerResult<(Arc<MixerControl>, cpal::Stream)> {
    let device = cpal::default_host()
        .default_output_device()
        .ok_or_else(|| AudioMixerError::Device("no default output device".to_owned()))?;
    let supported = device
        .default_output_config()
        .map_err(|error| AudioMixerError::Device(error.to_string()))?;
    let format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let (control, consumer, core) = create_mixer(
        config.sample_rate,
        config.channels,
        LipSyncBus::global().clone(),
        super::voice_speaking(),
    );
    let build = match format {
        SampleFormat::F32 => build_stream::<f32>,
        SampleFormat::F64 => build_stream::<f64>,
        SampleFormat::I16 => build_stream::<i16>,
        SampleFormat::U16 => build_stream::<u16>,
        SampleFormat::I32 => build_stream::<i32>,
        SampleFormat::I8 => build_stream::<i8>,
        SampleFormat::U8 => build_stream::<u8>,
        other => return Err(AudioMixerError::UnsupportedSampleFormat(other)),
    };
    let stream = build(&device, config, core, consumer, Arc::clone(&control))?;
    Ok((control, stream))
}

fn build_stream<T>(
    device: &cpal::Device,
    config: StreamConfig,
    mut core: MixerCore,
    mut consumer: HeapCons<MixerCommand>,
    control: Arc<MixerControl>,
) -> AudioMixerResult<cpal::Stream>
where
    T: SizedSample + FromSample<f32>,
{
    let mut scratch = vec![0.0_f32; SCRATCH_FRAMES * usize::from(core.channels)];
    let stream = device
        .build_output_stream(
            config,
            move |data: &mut [T], _info: &cpal::OutputCallbackInfo| {
                while let Some(command) = consumer.try_pop() {
                    core.apply(command);
                }
                for chunk in data.chunks_mut(scratch.len()) {
                    let mixed = &mut scratch[..chunk.len()];
                    core.render(mixed);
                    for (dst, src) in chunk.iter_mut().zip(mixed) {
                        *dst = T::from_sample(*src);
                    }
                }
            },
            move |error| {
                tracing::error!(%error, "audio output stream error");
                if stream_lost(error.kind()) {
                    control.mark_lost();
                }
            },
            None,
        )
        .map_err(|error| AudioMixerError::BuildStream(error.to_string()))?;
    stream
        .play()
        .map_err(|error| AudioMixerError::BuildStream(error.to_string()))?;
    Ok(stream)
}

/// Process-wide handle to the audio mixer thread.
///
/// `cpal::Stream` is `!Send`, and on Windows WASAPI `DefaultDeviceMonitor::drop`
/// touches `cpal`'s `COM_INITIALIZED` `thread_local!`. Hosting the stream on
/// a dedicated thread's stack (never in `nsh-engine`'s TLS) prevents the
/// TLS-destruction-order panic (`0xc0000409`) when the engine thread exits.
struct MixerHandle {
    control: Arc<MixerControl>,
    /// Dropping it ends the thread, and the stream with it.
    _shutdown_tx: std::sync::mpsc::Sender<()>,
}

static MIXER: Mutex<Option<MixerHandle>> = Mutex::new(None);

fn lock_mixer() -> MutexGuard<'static, Option<MixerHandle>> {
    MIXER.lock().unwrap_or_else(PoisonError::into_inner)
}

fn spawn_mixer_thread() -> AudioMixerResult<MixerHandle> {
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(1);
    let (shutdown_tx, shutdown_rx) = std::sync::mpsc::channel::<()>();
    std::thread::Builder::new()
        .name("ryza-audio-mixer".to_owned())
        .spawn(move || match open_output() {
            Ok((control, stream)) => {
                let _ = ready_tx.send(Ok(control));
                let _ = shutdown_rx.recv();
                drop(stream);
            }
            Err(error) => {
                let _ = ready_tx.send(Err(error));
            }
        })
        .map_err(|error| AudioMixerError::Device(error.to_string()))?;
    let control = ready_rx
        .recv()
        .map_err(|_| AudioMixerError::Device("mixer thread exited early".to_owned()))??;
    Ok(MixerHandle {
        control,
        _shutdown_tx: shutdown_tx,
    })
}

/// The mixer's control, opening the default output device on first use and
/// again after the device was lost; `None` when no audio output is available,
/// or under the headless driver ([`super::HeadlessAudio`]).
pub(crate) fn mixer_control() -> Option<Arc<MixerControl>> {
    if super::headless() {
        return None;
    }
    let mut slot = lock_mixer();
    if let Some(handle) = slot.as_ref() {
        if !handle.control.lost.load(Ordering::Acquire) {
            return Some(Arc::clone(&handle.control));
        }
        *slot = None;
        super::scene::forget_playing();
    }
    match spawn_mixer_thread() {
        Ok(handle) => {
            let control = Arc::clone(&handle.control);
            global::<Settings>().with(|settings| control.apply_volumes(settings));
            *slot = Some(handle);
            Some(control)
        }
        Err(error) => {
            tracing::warn!(%error, "audio output unavailable; speech disabled");
            None
        }
    }
}

/// Applies the volumes of `settings` to the mixer when an output device is
/// already open; never opens one.
pub(crate) fn apply_live_volumes(settings: &Settings) {
    if let Some(handle) = lock_mixer().as_ref() {
        handle.control.apply_volumes(settings);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_mixer(
        sample_rate: u32,
        channels: u16,
    ) -> (Arc<MixerControl>, HeapCons<MixerCommand>, MixerCore) {
        create_mixer(
            sample_rate,
            channels,
            LipSyncBus::new(),
            Arc::new(AtomicBool::new(false)),
        )
    }

    fn test_core(sample_rate: u32, channels: u16) -> (MixerCore, LipSyncBus) {
        let (_, _, mut core) = test_mixer(sample_rate, channels);
        core.bgm.fade_frames = 0;
        core.ambient.fade_frames = 0;
        let bus = core.lipsync.clone();
        (core, bus)
    }

    fn speaking(core: &MixerCore) -> bool {
        core.voice_speaking.load(Ordering::Acquire)
    }

    fn with_rate(clip: Clip, rate: f32) -> Clip {
        clip.with_fx(PlaybackFx { rate, gain: 1.0 })
    }

    fn constant_clip(sample_rate: u32, channels: u16, frames: usize, value: f32) -> Clip {
        let samples = vec![value; frames * usize::from(channels)];
        Clip::new(DecodedAudio::new(sample_rate, channels, samples))
    }

    fn render_frames(core: &mut MixerCore, frames: usize) -> Vec<f32> {
        let mut out = vec![0.0_f32; frames * usize::from(core.channels)];
        core.render(&mut out);
        out
    }

    #[test]
    fn bgm_and_ambient_never_write_to_lipsync_bus() {
        let (mut core, bus) = test_core(1_000, 2);
        let clip = constant_clip(1_000, 2, 200, 0.5);

        core.apply(MixerCommand::Loop(LoopBus::Bgm, Some(clip.clone())));
        let out = render_frames(&mut core, 8);
        assert!(out.iter().all(|sample| (sample - 0.5).abs() < 1.0e-5));
        assert_eq!(bus.rms(), 0.0, "BGM must not move LipSyncBus");
        assert!(!speaking(&core));

        core.apply(MixerCommand::Loop(LoopBus::Bgm, None));
        core.apply(MixerCommand::Loop(LoopBus::Ambient, Some(clip)));
        let out = render_frames(&mut core, 8);
        assert!(out.iter().all(|sample| (sample - 0.5).abs() < 1.0e-5));
        assert_eq!(bus.rms(), 0.0, "ambient must not move LipSyncBus");
        assert!(!speaking(&core));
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
        core.apply(MixerCommand::Voice(Some(clip)));
        assert!(speaking(&core));

        let out = render_frames(&mut core, 10);
        assert!(out.iter().all(|sample| (sample - 0.5).abs() < 1.0e-5));
        assert!(
            bus.rms() > 0.0,
            "voice playback must publish positive Lipsync RMS"
        );
        assert!(speaking(&core), "clip still has frames remaining");

        render_frames(&mut core, 50);
        assert!(
            !speaking(&core),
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
        core.apply(MixerCommand::Voice(Some(clip)));
        render_frames(&mut core, 4);
        assert!(bus.rms() > 0.0);

        core.apply(MixerCommand::Voice(None));
        assert!(!speaking(&core));
        assert_eq!(bus.rms(), 0.0);
        let out = render_frames(&mut core, 4);
        assert!(out.iter().all(|sample| *sample == 0.0));
    }

    #[test]
    fn muted_voice_bus_is_heard_as_silence_on_lipsync() {
        let (mut core, bus) = test_core(1_000, 1);
        core.volumes.set_volume(Bus::Voice, 0.0);
        let clip = constant_clip(1_000, 1, 20, 0.5);
        core.apply(MixerCommand::Voice(Some(clip)));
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
        core.volumes.set_volume(Bus::Bgm, 0.5);
        core.volumes.set_volume(Bus::Ambient, 0.0);
        core.volumes.set_volume(Bus::Sfx, 1.0);
        core.volumes.set_volume(Bus::Voice, 0.25);
        core.apply(MixerCommand::Loop(LoopBus::Bgm, Some(bgm)));
        core.apply(MixerCommand::Loop(LoopBus::Ambient, Some(ambient)));
        core.play_sfx(&sfx);
        core.apply(MixerCommand::Voice(Some(voice)));

        let out = render_frames(&mut core, 1);
        let expected = 0.5 * 0.5 + 0.1 + 0.4 * 0.25;
        assert!(
            (out[0] - expected).abs() < 1.0e-5,
            "expected {expected}, got {}",
            out[0]
        );

        core.volumes.set_master(0.5);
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
        assert_eq!(volumes.gain(Bus::Bgm), 1.0);
        volumes.set_volume(Bus::Bgm, f32::NAN);
        assert_eq!(volumes.gain(Bus::Bgm), 0.0);
        volumes.set_master(-1.0);
        assert_eq!(volumes.gain(Bus::Voice), 0.0);
    }

    #[test]
    fn bgm_crossfades_from_outgoing_to_incoming_clip() {
        let (mut core, _bus) = test_core(1_000, 1);
        core.bgm.fade_frames = 100;

        let loud = constant_clip(1_000, 1, 2_000, 1.0);
        let silent = constant_clip(1_000, 1, 2_000, 0.0);
        core.apply(MixerCommand::Loop(LoopBus::Bgm, Some(loud)));
        render_frames(&mut core, 101);
        let steady = render_frames(&mut core, 1);
        assert!(
            (steady[0] - 1.0).abs() < 1.0e-4,
            "old clip fully faded in: {}",
            steady[0]
        );

        core.apply(MixerCommand::Loop(LoopBus::Bgm, Some(silent)));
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

        core.apply(MixerCommand::Loop(LoopBus::Bgm, None));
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
        core.apply(MixerCommand::Loop(LoopBus::Ambient, Some(first)));
        let out = render_frames(&mut core, 4);
        assert!((out[0] - 0.8).abs() < 1.0e-5);

        core.apply(MixerCommand::Loop(LoopBus::Ambient, None));
        let out = render_frames(&mut core, 2);
        assert!(out.iter().all(|sample| *sample == 0.0));
        assert!(!core.ambient.is_active());
    }

    #[test]
    fn ambient_duck_scales_only_the_ambient_bus() {
        let (mut core, _bus) = test_core(1_000, 1);
        let ambient = constant_clip(1_000, 1, 100, 0.8);
        let bgm = constant_clip(1_000, 1, 100, 0.4);
        core.apply(MixerCommand::AmbientDuck(0.35));
        core.apply(MixerCommand::Loop(LoopBus::Ambient, Some(ambient)));
        core.apply(MixerCommand::Loop(LoopBus::Bgm, Some(bgm)));
        let out = render_frames(&mut core, 1);
        let expected = 0.8 * 0.35 + 0.4;
        assert!((out[0] - expected).abs() < 1.0e-5);
    }

    #[test]
    fn clip_rate_slows_down_playback_positions() {
        let (mut core, _bus) = test_core(1_000, 1);
        let clip = with_rate(constant_clip(1_000, 1, 10, 0.5), 0.5);
        core.apply(MixerCommand::Voice(Some(clip)));
        let out = render_frames(&mut core, 10);
        assert!(out.iter().all(|sample| (sample - 0.5).abs() < 1.0e-5));
        assert!(
            speaking(&core),
            "half-rate clip should still have frames after 10 output frames"
        );
        render_frames(&mut core, 12);
        assert!(!speaking(&core));
    }

    #[test]
    fn render_zero_fills_trailing_partial_frame() {
        let (mut core, _bus) = test_core(1_000, 2);
        let clip = constant_clip(1_000, 2, 10, 0.5);
        core.apply(MixerCommand::Voice(Some(clip)));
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
        let clip = constant_clip(1_000, 1, 1_000, 0.5);
        assert_eq!(clip.playback_duration_ms(), 1_000);
        assert_eq!(with_rate(clip.clone(), 0.5).playback_duration_ms(), 2_000);
        assert_eq!(with_rate(clip.clone(), 0.93).playback_duration_ms(), 1_076);
        assert_eq!(with_rate(clip, 0.0).playback_duration_ms(), 1_000);
    }

    #[test]
    fn mode_play_fx_matches_legacy_modifiers() {
        let fx = |rate, gain| PlaybackFx { rate, gain };
        assert_eq!(PlaybackFx::for_mode("asmr"), fx(0.93, 0.82));
        assert_eq!(PlaybackFx::for_mode("immersive"), fx(0.97, 0.95));
        assert_eq!(PlaybackFx::for_mode("story"), PlaybackFx::default());
        assert_eq!(PlaybackFx::for_mode("chat"), PlaybackFx::default());
    }

    #[test]
    fn voice_loudness_smoothing_does_not_depend_on_the_buffer_size() {
        let level_after_40_ms = |frames_per_callback: usize| {
            let (mut core, bus) = test_core(48_000, 1);
            let clip = constant_clip(48_000, 1, 4_800, 0.5);
            core.apply(MixerCommand::Voice(Some(clip)));
            for _ in 0..1_920 / frames_per_callback {
                render_frames(&mut core, frames_per_callback);
            }
            bus.rms()
        };
        let (small, large) = (level_after_40_ms(64), level_after_40_ms(480));
        assert!((small - large).abs() < 1.0e-3, "{small} vs {large}");
    }

    #[test]
    fn the_callback_never_frees_the_last_reference_to_a_clip() {
        let (control, mut consumer, mut core) = test_mixer(1_000, 1);
        let clip = constant_clip(1_000, 1, 4, 0.5);
        let audio = Arc::downgrade(&clip.audio);
        control.play_sfx(clip).expect("queued");
        core.apply(consumer.try_pop().expect("command"));
        render_frames(&mut core, 8);
        assert!(core.sfx.iter().all(Option::is_none), "one-shot finished");
        assert_eq!(audio.strong_count(), 1, "the controller still holds it");

        control.set_ambient_duck(1.0).expect("queued");
        assert_eq!(audio.strong_count(), 0, "the next command frees it");
    }

    #[test]
    fn a_recorded_envelope_drives_the_mouth_until_the_next_voice_clip_or_stop() {
        let (control, _consumer, _core) = test_mixer(1_000, 1);
        let clip = || constant_clip(1_000, 1, 100, 0.5);
        let recorded = || clip().with_envelope(Some(Envelope::new(60_000, vec![0.7])));

        control.play_voice(recorded()).expect("recorded");
        assert_eq!(control.lipsync.envelope_rms_at(0), Some(0.7));
        control.play_voice(clip()).expect("synthesized");
        assert_eq!(control.lipsync.envelope_rms_at(0), None);
        control.play_voice(recorded()).expect("recorded");
        control.stop_voice();
        assert_eq!(control.lipsync.envelope_rms_at(0), None);
    }

    fn queue(core: &mut MixerCore, id: u64, frames: usize, value: f32) {
        let clip = constant_clip(1_000, 1, frames, value);
        core.apply(MixerCommand::QueueVoice { id, clip });
    }

    /// The clip ids the callback reported since the last call.
    fn started(control: &MixerControl) -> Vec<u64> {
        control.collect_started().ids.drain(..).collect()
    }

    #[test]
    fn queued_voice_clips_play_gaplessly_with_crossfade_and_emit_started_events() {
        let (control, _consumer, mut core) = test_mixer(1_000, 1);
        queue(&mut core, 1, 50, 0.2);
        queue(&mut core, 2, 50, 0.8);
        assert_eq!(started(&control), [1], "the first clip starts at once");

        let mut out = render_frames(&mut core, 34);
        assert_eq!(started(&control), [0; 0]);
        out.extend(render_frames(&mut core, 1));
        assert_eq!(started(&control), [2], "reported where the fade begins");
        out.extend(render_frames(&mut core, 49));
        assert!(speaking(&core));
        out.extend(render_frames(&mut core, 16));

        assert!(out[..35].iter().all(|s| (s - 0.2).abs() < 1.0e-5));
        assert!(
            out[34..51].windows(2).all(|pair| pair[0] < pair[1]),
            "{:?}",
            &out[34..51]
        );
        assert!(out[50..85].iter().all(|s| (s - 0.8).abs() < 1.0e-5));
        assert!(out[85..].iter().all(|s| *s == 0.0));
        assert!(!speaking(&core));
    }

    #[test]
    fn queued_clip_after_idle_starts_immediately_and_emits_started() {
        let (control, _consumer, mut core) = test_mixer(1_000, 1);
        queue(&mut core, 1, 20, 0.5);
        render_frames(&mut core, 30);
        assert!(!speaking(&core));
        queue(&mut core, 2, 20, 0.5);
        assert!(speaking(&core));
        assert_eq!(started(&control), [1, 2]);
        let out = render_frames(&mut core, 25);
        assert!(out[..20].iter().all(|s| (s - 0.5).abs() < 1.0e-5));
        assert!(out[20..].iter().all(|s| *s == 0.0));
    }

    #[test]
    fn interrupt_voice_or_stop_clears_pending_voice_queue() {
        // Once before the crossfade and once in the middle of it.
        for frames in [5, 40] {
            for next in [None, Some(constant_clip(1_000, 1, 10, 0.3))] {
                let (control, _consumer, mut core) = test_mixer(1_000, 1);
                queue(&mut core, 1, 50, 0.2);
                queue(&mut core, 2, 50, 0.8);
                queue(&mut core, 3, 50, 0.8);
                render_frames(&mut core, frames);
                started(&control);

                let expected = if next.is_some() { 0.3 } else { 0.0 };
                core.apply(MixerCommand::Voice(next));
                let out = render_frames(&mut core, 120);
                assert!(
                    out[..10].iter().all(|s| (s - expected).abs() < 1.0e-5),
                    "{:?}",
                    &out[..10]
                );
                assert!(out[10..].iter().all(|s| *s == 0.0));
                assert_eq!(started(&control), [0; 0]);
            }
        }
    }

    #[test]
    fn ultra_short_queued_clips_clamp_crossfade_without_underflow() {
        let (control, _consumer, mut core) = test_mixer(1_000, 1);
        for (id, frames) in [(1, 5), (2, 5), (3, 1), (4, 0), (5, 5)] {
            queue(&mut core, id, frames, 0.5);
        }
        let out = render_frames(&mut core, 40);
        assert!(out.iter().all(|s| s.is_finite() && *s <= 0.5 + 1.0e-5));
        assert_eq!(started(&control), [1, 2, 3, 4, 5]);
        assert!(!speaking(&core));
    }

    #[tokio::test]
    async fn a_queued_clip_reaches_its_waiter_even_after_unread_starts() {
        let (control, mut consumer, mut core) = test_mixer(1_000, 1);
        let cancel = CancellationToken::new();
        // Replays never read their events; they must not crowd out later ones.
        for id in 0..200 {
            control
                .queue_voice(id, constant_clip(1_000, 1, 2, 0.5))
                .expect("queued");
            core.apply(consumer.try_pop().expect("command"));
            render_frames(&mut core, 4);
        }
        assert!(control.wait_voice_started(199, &cancel).await);

        control
            .queue_voice(200, constant_clip(1_000, 1, 2, 0.5))
            .expect("queued");
        let stop = cancel.clone();
        let (started, ()) = tokio::join!(control.wait_voice_started(200, &cancel), async move {
            stop.cancel();
        });
        assert!(!started, "cancelled before it played");
    }

    #[tokio::test]
    async fn waiting_for_a_clip_ends_when_the_output_device_is_lost() {
        let (control, _consumer, _core) = test_mixer(1_000, 1);
        control
            .queue_voice(1, constant_clip(1_000, 1, 10, 0.5))
            .expect("queued");
        let cancel = CancellationToken::new();
        let (started, ()) = tokio::join!(control.wait_voice_started(1, &cancel), async {
            tokio::task::yield_now().await;
            control.mark_lost();
        });
        assert!(!started);
        assert!(!cancel.is_cancelled());
    }

    #[test]
    fn a_lost_output_device_releases_the_mouth_and_the_echo_gate() {
        let (control, _consumer, mut core) = test_mixer(1_000, 1);
        core.apply(MixerCommand::Voice(Some(constant_clip(1_000, 1, 100, 0.5))));
        render_frames(&mut core, 10);
        assert!(control.is_voice_speaking());

        control.mark_lost();
        assert!(!control.is_voice_speaking());
        assert_eq!(control.lipsync.effective_rms(), 0.0);
        assert!(stream_lost(cpal::ErrorKind::DeviceNotAvailable));
        assert!(!stream_lost(cpal::ErrorKind::DeviceChanged));
    }
}
