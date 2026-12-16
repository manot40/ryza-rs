//! Mouth openness from `shared::LipSyncBus` (port of
//! `legacy/src/lib/avatar/engine/lipsync.ts`).
//!
//! Recorded `.env.json` envelopes map linearly; live Voice RMS maps through a dB
//! floor/ceiling. The target is scaled, attack/release smoothed, dip-held for `minHoldMs`,
//! and scrubs the mouth clip on track 4 (`timeScale = 0`, `trackTime = openness × duration`).
//!
//! # Rust
//!
//! Legacy owned the envelope clock and called `onStopTalking` when it ran out; here the bus
//! times the envelope and falls back to Voice RMS when it ends, and talk state is owned by
//! the engine.

use shared::{LipSyncBus, LipSyncLevel};

use super::{AnimationTracks, exp_smoothing};
use crate::types::{LipSyncClosure, nonzero_or};

/// Spine track carrying the mouth scrub clip.
pub const MOUTH_TRACK: usize = 4;
/// Fraction of the clip duration reached at full openness (avoids wrapping to frame 0).
pub const SCRUB_DURATION_FRACTION: f32 = 0.98;

/// Smoothed mouth openness state.
#[derive(Debug, Clone, Default)]
pub struct LipSyncController {
    openness: f32,
    hold: f32,
}

/// Maps a live Voice RMS to a `0..1` openness target via the closure's dB window.
#[must_use]
pub fn voice_target(rms: f32, closure: &LipSyncClosure) -> f32 {
    if closure.openness_mapping_enabled == Some(false) {
        return 0.0;
    }
    let db = 20.0 * rms.max(1e-6).log10();
    // Legacy: `if (!(lo < 0) && lo !== 0) lo = -40` — keeps 0 and negatives.
    let lo = match closure.openness_floor_db {
        Some(v) if v <= 0.0 => v,
        _ => -40.0,
    };
    let hi = match closure.openness_ceiling_db {
        Some(v) if v > lo => v,
        _ => -3.0,
    };
    (db - lo) / (hi - lo)
}

impl LipSyncController {
    /// Creates a closed-mouth controller.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Resets openness and hold (legacy `reset`).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Current smoothed openness (`0..=outputScale`).
    #[must_use]
    pub fn openness(&self) -> f32 {
        self.openness
    }

    /// Reads the bus (only while talking) and advances one frame; see [`Self::step`].
    pub fn update<T: AnimationTracks + ?Sized>(
        &mut self,
        dt: f32,
        tracks: Option<&mut T>,
        talking: bool,
        closure: Option<&LipSyncClosure>,
        bus: &LipSyncBus,
    ) -> f32 {
        let level = talking.then(|| bus.read());
        self.step(dt, tracks, level, closure)
    }

    /// Advances one frame from an explicit level (`None` = not talking) and drives
    /// [`MOUTH_TRACK`]. Returns the new openness. Does nothing while `tracks` is `None`.
    pub fn step<T: AnimationTracks + ?Sized>(
        &mut self,
        dt: f32,
        tracks: Option<&mut T>,
        level: Option<LipSyncLevel>,
        closure: Option<&LipSyncClosure>,
    ) -> f32 {
        let Some(tracks) = tracks else {
            return self.openness;
        };
        let default_closure = LipSyncClosure::default();
        let closure = closure.unwrap_or(&default_closure);

        let raw = match level {
            Some(LipSyncLevel::Envelope(amp)) => amp.max(0.0),
            Some(LipSyncLevel::Voice(rms)) => voice_target(rms, closure),
            None => 0.0,
        };
        let target = raw.clamp(0.0, 1.0) * nonzero_or(closure.openness_output_scale, 1.0);

        let opening = self.openness < target;
        let ms = nonzero_or(
            if opening {
                closure.openness_attack_ms
            } else {
                closure.openness_release_ms
            },
            if opening { 20.0 } else { 60.0 },
        );
        let k = exp_smoothing(dt, (ms / 1000.0).max(0.008));

        let min_hold_ms = closure.min_hold_ms.filter(|v| *v != 0.0);
        let dip = nonzero_or(closure.dip_threshold, 0.1);
        if min_hold_ms.is_some() && target < self.openness - dip && self.hold > 0.0 {
            self.hold -= dt;
        } else {
            self.openness += (target - self.openness) * k;
            if target >= self.openness {
                self.hold = min_hold_ms.unwrap_or(50.0) / 1000.0;
            }
        }

        if level.is_none() {
            return self.openness;
        }
        let Some(mouth) = tracks.current(MOUTH_TRACK) else {
            return self.openness;
        };
        if closure.enabled == Some(false) {
            tracks.set_current_timing(MOUTH_TRACK, 0.25 + self.openness * 2.2, None);
        } else {
            let time = self.openness * mouth.duration * SCRUB_DURATION_FRACTION;
            tracks.set_current_timing(MOUTH_TRACK, 0.0, Some(time));
        }
        self.openness
    }
}

#[cfg(test)]
mod tests {
    use shared::Envelope;

    use super::*;
    use crate::controllers::TrackStatus;
    use crate::controllers::test_support::{FakeTracks, TrackOp};

    fn mouth_tracks(duration: f32) -> FakeTracks {
        let mut tracks = FakeTracks::default();
        tracks.status.insert(
            MOUTH_TRACK,
            TrackStatus {
                duration,
                ..TrackStatus::default()
            },
        );
        tracks
    }

    #[test]
    fn voice_target_maps_db_window_linearly() {
        let closure = LipSyncClosure::default();
        // -40 dB floor, -3 dB ceiling.
        let at_floor = voice_target(10f32.powf(-40.0 / 20.0), &closure);
        let at_ceiling = voice_target(10f32.powf(-3.0 / 20.0), &closure);
        assert!(at_floor.abs() < 1e-4, "floor {at_floor}");
        assert!((at_ceiling - 1.0).abs() < 1e-4, "ceiling {at_ceiling}");
    }

    #[test]
    fn voice_target_respects_disabled_mapping() {
        let closure = LipSyncClosure {
            openness_mapping_enabled: Some(false),
            ..LipSyncClosure::default()
        };
        assert_eq!(voice_target(1.0, &closure), 0.0);
    }

    #[test]
    fn voice_target_rejects_positive_floor() {
        let closure = LipSyncClosure {
            openness_floor_db: Some(5.0),
            ..LipSyncClosure::default()
        };
        let at_floor = voice_target(10f32.powf(-40.0 / 20.0), &closure);
        assert!(at_floor.abs() < 1e-4, "{at_floor}");
    }

    #[test]
    fn envelope_level_drives_mouth_scrub_on_track_four() {
        let bus = LipSyncBus::new();
        bus.set_envelope(Envelope::new(60_000, vec![1.0]));
        let mut lip = LipSyncController::new();
        let mut tracks = mouth_tracks(2.0);
        let openness = lip.update(0.05, Some(&mut tracks), true, None, &bus);
        let expected = 1.0 - (-0.05f32 / 0.02).exp();
        assert!((openness - expected).abs() < 1e-5, "openness {openness}");
        assert_eq!(
            tracks.ops,
            vec![TrackOp::Timing {
                track: MOUTH_TRACK,
                time_scale: 0.0,
                track_time: Some(openness * 2.0 * SCRUB_DURATION_FRACTION),
            }]
        );
    }

    #[test]
    fn silent_voice_keeps_mouth_closed() {
        let bus = LipSyncBus::new();
        let mut lip = LipSyncController::new();
        let mut tracks = mouth_tracks(1.0);
        let openness = lip.update(0.016, Some(&mut tracks), true, None, &bus);
        assert_eq!(openness, 0.0);
    }

    #[test]
    fn not_talking_releases_without_touching_track() {
        let mut lip = LipSyncController::new();
        let mut tracks = mouth_tracks(1.0);
        lip.step(
            0.05,
            Some(&mut tracks),
            Some(LipSyncLevel::Envelope(1.0)),
            None,
        );
        tracks.ops.clear();
        let before = lip.openness();
        let after = lip.step(0.05, Some(&mut tracks), None, None);
        assert!(after < before, "{after} !< {before}");
        assert_eq!(tracks.ops, Vec::new());
    }

    #[test]
    fn output_scale_multiplies_target() {
        let closure = LipSyncClosure {
            openness_output_scale: Some(0.5),
            openness_attack_ms: Some(0.001),
            ..LipSyncClosure::default()
        };
        let mut lip = LipSyncController::new();
        let mut tracks = mouth_tracks(1.0);
        for _ in 0..50 {
            lip.step(
                0.05,
                Some(&mut tracks),
                Some(LipSyncLevel::Envelope(1.0)),
                Some(&closure),
            );
        }
        assert!((lip.openness() - 0.5).abs() < 1e-4, "{}", lip.openness());
    }

    #[test]
    fn min_hold_delays_dip_closure() {
        let closure = LipSyncClosure {
            min_hold_ms: Some(100.0),
            ..LipSyncClosure::default()
        };
        let mut lip = LipSyncController::new();
        let mut tracks = mouth_tracks(1.0);
        for _ in 0..20 {
            lip.step(
                0.05,
                Some(&mut tracks),
                Some(LipSyncLevel::Envelope(1.0)),
                Some(&closure),
            );
        }
        let open = lip.openness();
        lip.step(
            0.05,
            Some(&mut tracks),
            Some(LipSyncLevel::Envelope(0.0)),
            Some(&closure),
        );
        assert_eq!(lip.openness(), open, "first dip frame must hold");
        lip.step(
            0.05,
            Some(&mut tracks),
            Some(LipSyncLevel::Envelope(0.0)),
            Some(&closure),
        );
        assert_eq!(
            lip.openness(),
            open,
            "second dip frame still within 100 ms hold"
        );
        lip.step(
            0.05,
            Some(&mut tracks),
            Some(LipSyncLevel::Envelope(0.0)),
            Some(&closure),
        );
        assert!(lip.openness() < open, "hold expired");
    }

    #[test]
    fn disabled_closure_uses_time_scale_mode() {
        let closure = LipSyncClosure {
            enabled: Some(false),
            ..LipSyncClosure::default()
        };
        let mut lip = LipSyncController::new();
        let mut tracks = mouth_tracks(1.0);
        let openness = lip.step(
            0.016,
            Some(&mut tracks),
            Some(LipSyncLevel::Envelope(0.5)),
            Some(&closure),
        );
        assert_eq!(
            tracks.ops,
            vec![TrackOp::Timing {
                track: MOUTH_TRACK,
                time_scale: 0.25 + openness * 2.2,
                track_time: None,
            }]
        );
    }

    #[test]
    fn openness_curve_matches_at_60_and_120_hz() {
        let run = |hz: f32| {
            let mut lip = LipSyncController::new();
            let mut tracks = mouth_tracks(1.0);
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "test frames"
            )]
            let frames = (0.2 * hz).round() as usize;
            for _ in 0..frames {
                lip.step(
                    1.0 / hz,
                    Some(&mut tracks),
                    Some(LipSyncLevel::Envelope(0.8)),
                    None,
                );
            }
            lip.openness()
        };
        let (a, b) = (run(60.0), run(120.0));
        assert!((a - b).abs() < 1e-4, "60 Hz {a} vs 120 Hz {b}");
    }

    #[test]
    fn without_tracks_state_is_untouched() {
        let mut lip = LipSyncController::new();
        let out = lip.step::<FakeTracks>(0.05, None, Some(LipSyncLevel::Envelope(1.0)), None);
        assert_eq!(out, 0.0);
    }
}
