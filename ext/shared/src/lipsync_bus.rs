//! Lock-free Voice-bus loudness between `core` (writer) and `avatar`
//! (reader at 60 Hz). Only the Voice bus may write here, so BGM/SFX can
//! never move the avatar's mouth.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

/// Recorded `.env.json` loudness envelope for a bundled voice clip.
#[derive(Debug, Clone)]
pub struct Envelope {
    /// Milliseconds per sample point.
    pub frame_ms: u32,
    /// RMS values in `0.0..=1.0`, one per `frame_ms`.
    pub samples: Vec<f32>,
}

impl Envelope {
    /// Creates an envelope, sanitizing samples to finite `0.0..=1.0`.
    #[must_use]
    pub fn new(frame_ms: u32, samples: Vec<f32>) -> Self {
        Self {
            frame_ms: frame_ms.max(1),
            samples: samples
                .into_iter()
                .map(|s| {
                    if s.is_finite() {
                        s.clamp(0.0, 1.0)
                    } else {
                        0.0
                    }
                })
                .collect(),
        }
    }

    /// Sample at `elapsed_ms`; `0.0` past the end.
    #[must_use]
    pub fn sample_at(&self, elapsed_ms: u64) -> f32 {
        if self.frame_ms == 0 || self.samples.is_empty() {
            return 0.0;
        }
        let idx = (elapsed_ms / u64::from(self.frame_ms)) as usize;
        self.samples.get(idx).copied().unwrap_or(0.0)
    }

    /// Total envelope duration in milliseconds (`samples.len() * frame_ms`).
    #[must_use]
    pub fn duration_ms(&self) -> u64 {
        (self.samples.len() as u64).saturating_mul(u64::from(self.frame_ms))
    }

    /// True when there are no samples.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }
}

/// One lip-sync reading: which source currently drives the mouth, and its level.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LipSyncLevel {
    /// A recorded `.env.json` envelope is playing; amplitude in `0.0..=1.0`.
    Envelope(f32),
    /// Live Voice-bus RMS in `0.0..=1.0`.
    Voice(f32),
}

impl LipSyncLevel {
    /// The level regardless of source.
    #[must_use]
    pub fn value(self) -> f32 {
        match self {
            Self::Envelope(v) | Self::Voice(v) => v,
        }
    }
}

/// Process-wide loudness bus. Cheap to clone; all clones share the cell.
///
/// The RMS path is a single atomic store/load (safe to call from the audio
/// callback thread). Envelope lookup takes a mutex, so it is used on the
/// render/clip thread only, never inside the `cpal` callback.
#[derive(Debug, Clone)]
pub struct LipSyncBus {
    rms_bits: Arc<AtomicU32>,
    envelope: Arc<Mutex<Option<Envelope>>>,
    envelope_started: Arc<Mutex<Option<Instant>>>,
}

impl Default for LipSyncBus {
    fn default() -> Self {
        Self::new()
    }
}

impl LipSyncBus {
    /// Creates a silent bus with no envelope.
    #[must_use]
    pub fn new() -> Self {
        Self {
            rms_bits: Arc::new(AtomicU32::new(0.0f32.to_bits())),
            envelope: Arc::new(Mutex::new(None)),
            envelope_started: Arc::new(Mutex::new(None)),
        }
    }

    /// The app-wide bus: `core`'s Voice bus writes it and `avatar`'s lip-sync reads it.
    ///
    /// Lives here rather than in `core` so `avatar` shares it without depending on `core`.
    #[must_use]
    pub fn global() -> &'static Self {
        static BUS: OnceLock<LipSyncBus> = OnceLock::new();
        BUS.get_or_init(Self::new)
    }

    /// Publishes Voice-bus RMS. NaN/inf become `0.0`; values clamp to `0..=1`.
    pub fn set_rms(&self, rms: f32) {
        let value = if rms.is_finite() {
            rms.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.rms_bits.store(value.to_bits(), Ordering::Relaxed);
    }

    /// Latest published RMS (`0.0..=1.0`).
    #[must_use]
    pub fn rms(&self) -> f32 {
        f32::from_bits(self.rms_bits.load(Ordering::Relaxed))
    }

    /// Installs a recorded-clip envelope and restarts its timeline.
    pub fn set_envelope(&self, envelope: Envelope) {
        let mut slot = self
            .envelope
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *slot = Some(envelope);
        let mut started = self
            .envelope_started
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *started = Some(Instant::now());
    }

    /// Drops any installed envelope.
    pub fn clear_envelope(&self) {
        let mut slot = self
            .envelope
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *slot = None;
        let mut started = self
            .envelope_started
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *started = None;
    }

    /// Envelope loudness at `elapsed_ms` offset if one is installed and has
    /// not yet finished; returns `None` past `duration_ms()` so live Voice
    /// RMS resumes automatically after a recorded clip ends.
    #[must_use]
    pub fn envelope_rms_at(&self, elapsed_ms: u64) -> Option<f32> {
        let slot = self
            .envelope
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        slot.as_ref().and_then(|env| {
            (!env.is_empty() && elapsed_ms < env.duration_ms()).then(|| env.sample_at(elapsed_ms))
        })
    }

    /// Current mouth driver: the live envelope (timed from its start) while a recorded clip
    /// plays, otherwise live Voice RMS.
    #[must_use]
    pub fn read(&self) -> LipSyncLevel {
        let started = *self
            .envelope_started
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(started_at) = started
            && let Some(value) = self.envelope_rms_at(
                u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX),
            )
        {
            return LipSyncLevel::Envelope(value);
        }
        LipSyncLevel::Voice(self.rms())
    }

    /// Effective loudness for the mouth: live envelope (from its start)
    /// wins over live RMS while a recorded clip plays.
    #[must_use]
    pub fn effective_rms(&self) -> f32 {
        self.read().value()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn global_bus_clones_share_one_cell() {
        let writer = LipSyncBus::global().clone();
        writer.set_rms(0.25);
        assert_eq!(LipSyncBus::global().rms(), 0.25);
        writer.set_rms(0.0);
    }

    #[test]
    fn set_rms_clamps_to_unit_range() {
        let bus = LipSyncBus::new();
        bus.set_rms(1.5);
        assert_eq!(bus.rms(), 1.0);
        bus.set_rms(-0.25);
        assert_eq!(bus.rms(), 0.0);
    }

    #[test]
    fn envelope_expires_past_duration_and_falls_back_to_live_rms() {
        let bus = LipSyncBus::new();
        bus.set_rms(0.6);
        bus.set_envelope(Envelope::new(20, vec![0.9, 0.4]));
        assert_eq!(bus.envelope_rms_at(0), Some(0.9));
        assert_eq!(bus.envelope_rms_at(20), Some(0.4));
        assert_eq!(bus.envelope_rms_at(40), None);
    }

    #[test]
    fn set_rms_treats_non_finite_as_silence() {
        let bus = LipSyncBus::new();
        bus.set_rms(f32::NAN);
        assert_eq!(bus.rms(), 0.0);
        bus.set_rms(f32::INFINITY);
        assert_eq!(bus.rms(), 0.0);
    }

    #[test]
    fn clones_share_the_same_cell() {
        let bus = LipSyncBus::new();
        let clone = bus.clone();
        clone.set_rms(0.4);
        assert!((bus.rms() - 0.4).abs() < f32::EPSILON);
    }

    #[test]
    fn envelope_sample_picks_frame_and_clamps_past_end() {
        let env = Envelope::new(100, vec![0.2, 0.8]);
        assert_eq!(env.sample_at(0), 0.2);
        assert_eq!(env.sample_at(150), 0.8);
        assert_eq!(env.sample_at(500), 0.0);
    }

    #[test]
    fn read_reports_envelope_while_clip_plays_and_voice_otherwise() {
        let bus = LipSyncBus::new();
        bus.set_rms(0.3);
        assert_eq!(bus.read(), LipSyncLevel::Voice(0.3));
        bus.set_envelope(Envelope::new(60_000, vec![0.7]));
        assert_eq!(bus.read(), LipSyncLevel::Envelope(0.7));
        bus.clear_envelope();
        assert_eq!(bus.read(), LipSyncLevel::Voice(0.3));
    }

    #[test]
    fn envelope_rms_at_returns_none_without_envelope() {
        let bus = LipSyncBus::new();
        assert_eq!(bus.envelope_rms_at(0), None);
        bus.set_envelope(Envelope::new(50, vec![0.5]));
        assert_eq!(bus.envelope_rms_at(0), Some(0.5));
    }
}
