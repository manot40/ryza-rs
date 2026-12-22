//! Microphone input: capture stream, level meter, echo gate and voice
//! activity detection (`legacy/src/lib/audio/stt.ts`,
//! `legacy/src/lib/audio/voice-input.svelte.ts`).
//!
//! The `cpal` input callback only downmixes to mono and pushes samples into a
//! lock-free ring buffer; resampling, metering and detection run on the
//! capture thread ([`run_capture`]).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, StreamConfig};
use nsh_core::prelude::{AnimatedRef, Stop, spawn, timer};
use ringbuf::traits::{Consumer, Producer, Split};
use ringbuf::{HeapCons, HeapProd, HeapRb};

use super::listen::ListenError;
use super::mixer::stream_lost;

/// Sample rate of detected utterances and STT uploads.
pub const TARGET_RATE: u32 = 16_000;
/// Samples per 50 ms analysis frame at [`TARGET_RATE`].
const FRAME_SAMPLES: usize = 800;
/// Onset threshold before any noise baseline exists.
const BOOTSTRAP_ONSET: f32 = 0.35;
/// Lower clamp for the adaptive onset threshold.
const MIN_ONSET: f32 = 0.20;
/// Upper clamp for the adaptive onset threshold.
const MAX_ONSET: f32 = 0.65;
/// Exponential moving average factor for the noise baseline.
const BASELINE_ALPHA: f32 = 0.05;
/// Consecutive voiced frames that start an utterance (200 ms after the first).
const ONSET_FRAMES: usize = 5;
/// Consecutive silent frames that end an utterance (400 ms after the first).
const CLOSE_FRAMES: usize = 9;
/// Audio kept from before the first voiced frame: 700 ms.
const PRE_ROLL_FRAMES: usize = 14;
/// Longest utterance (30 s, Whisper's window). Steady noise that starts
/// mid-speech never reads as silence and would otherwise record forever.
const MAX_UTTERANCE_FRAMES: usize = 600;
/// Frames ignored after the Voice bus falls silent: 800 ms of echo tail.
const ECHO_TAIL_FRAMES: usize = 16;

/// Android runtime-permission hooks for `android.permission.RECORD_AUDIO`.
///
/// Placeholder until the Phase 5 JNI wiring: NSH has no runtime permission
/// API, so these two stand in for `checkSelfPermission` and
/// `requestPermissions`.
#[cfg(target_os = "android")]
mod android_permission {
    /// Whether the permission is already granted.
    pub fn check_record_audio() -> bool {
        false
    }

    /// Asks the user for the permission; `true` when granted.
    pub fn request_record_audio() -> bool {
        false
    }
}

/// Opens the default microphone, asking for permission on first use. Returns
/// the live stream, its mono samples and their rate. `running` is cleared when
/// the device goes away.
pub(super) fn open_mic(
    running: &Arc<AtomicBool>,
) -> Result<(cpal::Stream, HeapCons<f32>, u32), ListenError> {
    #[cfg(target_os = "android")]
    if !android_permission::check_record_audio() && !android_permission::request_record_audio() {
        return Err(ListenError::PermissionDenied);
    }
    let device = cpal::default_host()
        .default_input_device()
        .ok_or_else(|| ListenError::Device("no default input device".to_owned()))?;
    let supported = device.default_input_config().map_err(mic_error)?;
    let format = supported.sample_format();
    let config = supported.config();
    let rate = config.sample_rate;
    let (producer, consumer) = HeapRb::new((rate as usize / 2).max(4096)).split();
    let build = match format {
        SampleFormat::F32 => build_input::<f32>,
        SampleFormat::F64 => build_input::<f64>,
        SampleFormat::I16 => build_input::<i16>,
        SampleFormat::U16 => build_input::<u16>,
        SampleFormat::I32 => build_input::<i32>,
        other => {
            return Err(ListenError::Device(format!(
                "unsupported input sample format: {other}"
            )));
        }
    };
    let stream = build(&device, config, producer, Arc::clone(running)).map_err(mic_error)?;
    stream.play().map_err(mic_error)?;
    Ok((stream, consumer, rate))
}

fn mic_error(error: cpal::Error) -> ListenError {
    match error.kind() {
        cpal::ErrorKind::PermissionDenied => ListenError::PermissionDenied,
        _ => ListenError::Device(error.to_string()),
    }
}

/// Builds the input stream that downmixes each frame into `producer`.
fn build_input<T>(
    device: &cpal::Device,
    config: StreamConfig,
    mut producer: HeapProd<f32>,
    running: Arc<AtomicBool>,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels.max(1));
    device.build_input_stream(
        config,
        move |data: &[T], _info: &cpal::InputCallbackInfo| {
            for frame in data.chunks_exact(channels) {
                let sum: f32 = frame.iter().map(|&sample| sample.to_sample::<f32>()).sum();
                // Drops samples when the capture thread falls behind.
                let _ = producer.try_push(sum / channels as f32);
            }
        },
        move |error| {
            tracing::warn!(%error, "microphone stream error");
            if stream_lost(error.kind()) {
                running.store(false, Ordering::Release);
            }
        },
        None,
    )
}

/// Meters and segments microphone samples until `running` clears, handing
/// each finished utterance (mono, [`TARGET_RATE`]) to `on_utterance`.
pub(super) fn run_capture(
    mut samples: HeapCons<f32>,
    rate: u32,
    voice_speaking: &AtomicBool,
    running: &AtomicBool,
    on_utterance: impl Fn(Vec<f32>),
) {
    let mut resampler = Resampler::new(rate);
    let mut detector = UtteranceDetector::default();
    let mut input = vec![0.0_f32; 2048];
    let mut pending: Vec<f32> = Vec::with_capacity(FRAME_SAMPLES * 4);
    while running.load(Ordering::Acquire) {
        let read = samples.pop_slice(&mut input);
        if read == 0 {
            std::thread::sleep(Duration::from_millis(5));
            continue;
        }
        resampler.process(&input[..read], &mut pending);
        let whole = pending.len() / FRAME_SAMPLES * FRAME_SAMPLES;
        for frame in pending.as_chunks::<FRAME_SAMPLES>().0 {
            set_mic_level(frame_level(frame));
            if let Some(utterance) =
                detector.push_frame(frame, voice_speaking.load(Ordering::Acquire))
            {
                on_utterance(utterance);
            }
        }
        pending.drain(..whole);
    }
    set_mic_level(0.0);
}

/// Loudness of a frame, `0.0..=1.0`: RMS scaled so a full-scale sine is `1.0`
/// (legacy `frameLevel`).
fn frame_level(frame: &[f32]) -> f32 {
    let energy: f32 = frame.iter().map(|sample| sample * sample).sum();
    (energy / frame.len().max(1) as f32 * 2.0).sqrt().min(1.0)
}

/// Streaming mono resampler to [`TARGET_RATE`].
///
/// Downsampling averages the input samples each output spans, which damps the
/// highs a plain interpolation would fold back into the speech band.
// ponytail: a box filter, about -6 dB at 10 kHz; a windowed-sinc FIR if
// sibilants ever hurt recognition.
struct Resampler {
    rate: u32,
    /// Output progress, in units of `1 / rate` output samples.
    phase: u32,
    sum: f32,
    count: u32,
    previous: f32,
}

impl Resampler {
    fn new(rate: u32) -> Self {
        Self {
            rate: rate.max(1),
            phase: 0,
            sum: 0.0,
            count: 0,
            previous: 0.0,
        }
    }

    /// Appends the resampled `input` to `out`.
    fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        for &sample in input {
            if self.rate >= TARGET_RATE {
                self.sum += sample;
                self.count += 1;
                self.phase += TARGET_RATE;
                if self.phase >= self.rate {
                    self.phase -= self.rate;
                    out.push(self.sum / self.count as f32);
                    (self.sum, self.count) = (0.0, 0);
                }
            } else {
                // Headset mics run at 8 kHz: interpolate up to `sample`.
                while self.phase < TARGET_RATE {
                    let t = self.phase as f32 / TARGET_RATE as f32;
                    out.push(self.previous + (sample - self.previous) * t);
                    self.phase += self.rate;
                }
                self.phase -= TARGET_RATE;
                self.previous = sample;
            }
        }
    }
}

/// Adaptive-threshold voice activity detector behind an echo gate.
///
/// A moving noise baseline sets the threshold; [`ONSET_FRAMES`] voiced frames
/// start an utterance (with [`PRE_ROLL_FRAMES`] of lead-in) and
/// [`CLOSE_FRAMES`] silent ones end it. Nothing is heard while the Voice bus
/// speaks and for [`ECHO_TAIL_FRAMES`] after, so Ryza never answers herself.
#[derive(Debug, Default)]
struct UtteranceDetector {
    baseline: f32,
    speaking: bool,
    /// Consecutive frames that contradict `speaking`.
    streak: usize,
    /// The utterance so far, or the pre-roll while silent.
    audio: Vec<f32>,
    muted_frames: usize,
}

impl UtteranceDetector {
    /// Feeds one frame; returns the utterance it completes, if any.
    fn push_frame(&mut self, frame: &[f32], voice_speaking: bool) -> Option<Vec<f32>> {
        if voice_speaking {
            self.muted_frames = ECHO_TAIL_FRAMES;
        }
        if self.muted_frames > 0 {
            self.muted_frames -= usize::from(!voice_speaking);
            self.take_audio();
            return None;
        }

        let level = frame_level(frame);
        if !self.speaking || level < self.baseline {
            self.baseline += (level - self.baseline) * BASELINE_ALPHA;
        }
        let threshold = if self.baseline > 0.0 {
            (self.baseline * 2.2).clamp(MIN_ONSET, MAX_ONSET)
        } else {
            BOOTSTRAP_ONSET
        };
        let voiced = level >= threshold;
        self.streak = if voiced == self.speaking {
            0
        } else {
            self.streak + 1
        };
        self.audio.extend_from_slice(frame);

        if self.speaking {
            let done = self.streak >= CLOSE_FRAMES
                || self.audio.len() >= MAX_UTTERANCE_FRAMES * FRAME_SAMPLES;
            return done.then(|| self.take_audio());
        }
        if self.streak >= ONSET_FRAMES {
            self.speaking = true;
            self.streak = 0;
        } else {
            let keep = (PRE_ROLL_FRAMES + ONSET_FRAMES - 1) * FRAME_SAMPLES;
            self.audio.drain(..self.audio.len().saturating_sub(keep));
        }
        None
    }

    /// Goes back to silence (keeping the learned baseline), handing over what
    /// was recorded.
    fn take_audio(&mut self) -> Vec<f32> {
        self.speaking = false;
        self.streak = 0;
        std::mem::take(&mut self.audio)
    }
}

/// Latest microphone loudness as `f32` bits, written by the capture thread.
static MIC_LEVEL: AtomicU32 = AtomicU32::new(0);

fn set_mic_level(level: f32) {
    MIC_LEVEL.store(level.to_bits(), Ordering::Relaxed);
}

/// Drives `target` with the microphone level at ~60 Hz on the NSH engine
/// thread until the returned [`Stop`] runs.
#[must_use]
pub fn bind_mic_level(target: AnimatedRef) -> Stop {
    let task = spawn(async move {
        // Write only on change: every `set` is engine work, and a value written
        // each frame keeps the engine from going quiet even when it is constant.
        let mut last: Option<u32> = None;
        loop {
            let bits = MIC_LEVEL.load(Ordering::Relaxed);
            if last != Some(bits) {
                target.set(f32::from_bits(bits));
                last = Some(bits);
            }
            timer(Duration::from_millis(16)).await;
        }
    });
    // `AnimatedRef::stop` touches the reactive graph and panics when the JS
    // cleanup runs outside the engine's reactive runtime; cancelling the task
    // is enough to end the updates.
    Stop::new(move || task.cancel())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hz: f32, rate: u32, samples: usize, level: f32) -> Vec<f32> {
        (0..samples)
            .map(|index| level * (std::f32::consts::TAU * hz * index as f32 / rate as f32).sin())
            .collect()
    }

    fn speech(level: f32) -> Vec<f32> {
        tone(440.0, TARGET_RATE, FRAME_SAMPLES, level)
    }

    /// Feeds `frame` `count` times with a silent Voice bus.
    fn feed(detector: &mut UtteranceDetector, frame: &[f32], count: usize) -> Vec<Vec<f32>> {
        (0..count)
            .filter_map(|_| detector.push_frame(frame, false))
            .collect()
    }

    const SILENCE: [f32; FRAME_SAMPLES] = [0.0; FRAME_SAMPLES];

    #[test]
    fn an_utterance_has_pre_roll_and_closes_after_trailing_silence() {
        let mut detector = UtteranceDetector::default();
        feed(&mut detector, &SILENCE, 20);
        feed(&mut detector, &speech(0.9), 4);
        assert!(!detector.speaking, "150 ms is not speech yet");
        feed(&mut detector, &speech(0.9), 1);
        assert!(detector.speaking);

        assert!(feed(&mut detector, &SILENCE, 8).is_empty());
        let utterances = feed(&mut detector, &SILENCE, 1);
        assert_eq!(utterances.len(), 1);
        let audio = &utterances[0];
        assert_eq!(audio.len(), (14 + 5 + 9) * FRAME_SAMPLES);
        assert_eq!(frame_level(&audio[..14 * FRAME_SAMPLES]), 0.0, "pre-roll");
        assert!(frame_level(&audio[14 * FRAME_SAMPLES..15 * FRAME_SAMPLES]) > 0.8);
    }

    #[test]
    fn the_next_utterance_does_not_repeat_the_end_of_the_last_one() {
        let mut detector = UtteranceDetector::default();
        feed(&mut detector, &speech(0.9), 10);
        assert_eq!(feed(&mut detector, &SILENCE, 9).len(), 1);
        feed(&mut detector, &speech(0.6), 5);
        let next = feed(&mut detector, &SILENCE, 9).remove(0);
        assert_eq!(next.len(), (5 + 9) * FRAME_SAMPLES);
    }

    #[test]
    fn clicks_shorter_than_the_onset_are_ignored() {
        let mut detector = UtteranceDetector::default();
        feed(&mut detector, &SILENCE, 10);
        for _ in 0..3 {
            feed(&mut detector, &speech(0.9), 4);
            assert!(feed(&mut detector, &SILENCE, 10).is_empty());
        }
        assert!(!detector.speaking);
    }

    #[test]
    fn steady_noise_raises_the_onset_threshold() {
        let mut detector = UtteranceDetector::default();
        feed(&mut detector, &speech(0.36), 5);
        assert!(detector.speaking, "loud enough in a quiet room");

        let mut detector = UtteranceDetector::default();
        feed(&mut detector, &speech(0.18), 120);
        feed(&mut detector, &speech(0.36), 5);
        assert!(!detector.speaking, "not above twice the noise floor");
    }

    #[test]
    fn noise_that_never_falls_silent_is_cut_at_the_longest_utterance() {
        let mut detector = UtteranceDetector::default();
        let utterances = feed(&mut detector, &speech(0.9), MAX_UTTERANCE_FRAMES);
        assert_eq!(utterances.len(), 1);
        assert_eq!(utterances[0].len(), MAX_UTTERANCE_FRAMES * FRAME_SAMPLES);
    }

    #[test]
    fn speech_is_ignored_while_the_voice_bus_speaks_and_for_the_echo_tail() {
        let mut detector = UtteranceDetector::default();
        let loud = speech(0.9);
        feed(&mut detector, &loud, 5);
        assert!(detector.speaking);
        assert_eq!(detector.push_frame(&loud, true), None);
        assert!(!detector.speaking, "Ryza speaking drops the utterance");

        feed(&mut detector, &loud, ECHO_TAIL_FRAMES);
        assert!(detector.audio.is_empty(), "the tail is not recorded");
        feed(&mut detector, &loud, 5);
        assert!(detector.speaking, "heard again after the tail");
    }

    #[test]
    fn resampling_does_not_depend_on_the_chunk_size() {
        for rate in [8_000, 16_000, 44_100, 48_000] {
            let input = tone(440.0, rate, rate as usize / 10, 0.5);
            let mut whole = Vec::new();
            Resampler::new(rate).process(&input, &mut whole);
            let mut resampler = Resampler::new(rate);
            let mut chunked = Vec::new();
            for chunk in input.chunks(37) {
                resampler.process(chunk, &mut chunked);
            }
            assert_eq!(whole, chunked, "{rate} Hz");
            assert!(whole.len().abs_diff(1_600) <= 1, "{rate}: {}", whole.len());
            assert!((frame_level(&whole) - 0.5).abs() < 0.02, "{rate} Hz level");
        }
    }

    #[test]
    fn downsampling_damps_what_would_alias_into_speech() {
        let level = |hz| {
            let mut out = Vec::new();
            Resampler::new(48_000).process(&tone(hz, 48_000, 4_800, 0.5), &mut out);
            frame_level(&out)
        };
        assert!(level(1_000.0) > 0.48, "speech passes");
        assert!(level(15_000.0) < 0.06, "15 kHz would fold to 1 kHz");
    }
}
