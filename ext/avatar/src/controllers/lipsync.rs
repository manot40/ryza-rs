//! Mouth openness from `shared::LipSyncBus` (port of
//! `legacy/src/lib/avatar/engine/lipsync.ts`).
//!
//! The level maps through a dB floor/ceiling to a target that is scaled, attack/release
//! smoothed, dip-held for `minHoldMs`, and scrubs the mouth clip on track 4
//! (`timeScale = 0`, `trackTime = openness × duration`).
//!
//! Legacy used recorded `.env.json` envelopes as openness directly, but they hold the clip's
//! RMS (about 0.05 on average), so the mouth barely moved; both sources share the dB map here.
//!
//! # Rust
//!
//! Legacy owned the envelope clock and called `onStopTalking` when it ran out; here the bus
//! times the envelope and falls back to Voice RMS when it ends, and talk state is owned by
//! the engine.

use shared::LipSyncLevel;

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

/// Maps a voice RMS to a `0..=1` openness target via the closure's dB window.
fn openness_target(rms: f32, closure: &LipSyncClosure) -> f32 {
    if closure.openness_mapping_enabled == Some(false) {
        return rms.clamp(0.0, 1.0);
    }
    let db = 20.0 * rms.max(1e-6).log10();
    let lo = closure
        .openness_floor_db
        .filter(|v| *v <= 0.0)
        .unwrap_or(-40.0);
    let hi = closure
        .openness_ceiling_db
        .filter(|v| *v > lo)
        .unwrap_or(-3.0);
    ((db - lo) / (hi - lo)).clamp(0.0, 1.0)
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

    /// Advances one frame from `level` (`None` = not talking), drives [`MOUTH_TRACK`] while
    /// talking, and returns the new openness (`0..=outputScale`).
    pub fn step<T: AnimationTracks + ?Sized>(
        &mut self,
        dt: f32,
        tracks: &mut T,
        level: Option<LipSyncLevel>,
        closure: Option<&LipSyncClosure>,
    ) -> f32 {
        let default_closure = LipSyncClosure::default();
        let closure = closure.unwrap_or(&default_closure);

        let target = level.map_or(0.0, |l| openness_target(l.value(), closure))
            * nonzero_or(closure.openness_output_scale, 1.0);
        let dip = nonzero_or(closure.dip_threshold, 0.1);
        if self.hold > 0.0 && target < self.openness - dip {
            self.hold -= dt;
        } else {
            let ms = if self.openness < target {
                nonzero_or(closure.openness_attack_ms, 20.0)
            } else {
                nonzero_or(closure.openness_release_ms, 60.0)
            };
            self.openness += (target - self.openness) * exp_smoothing(dt, (ms / 1000.0).max(0.008));
            if target >= self.openness {
                self.hold = closure.min_hold_ms.unwrap_or(0.0) / 1000.0;
            }
        }

        if level.is_some()
            && let Some(mouth) = tracks.current(MOUTH_TRACK)
        {
            let (time_scale, time) = if closure.enabled == Some(false) {
                (0.25 + self.openness * 2.2, None)
            } else {
                let time = self.openness * mouth.duration * SCRUB_DURATION_FRACTION;
                (0.0, Some(time))
            };
            tracks.set_current_timing(MOUTH_TRACK, time_scale, time);
        }
        self.openness
    }
}

#[cfg(test)]
mod tests {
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
    fn openness_target_maps_the_db_window_linearly() {
        let closure = LipSyncClosure::default();
        // -40 dB floor, -3 dB ceiling.
        let at_floor = openness_target(10f32.powf(-40.0 / 20.0), &closure);
        let at_ceiling = openness_target(10f32.powf(-3.0 / 20.0), &closure);
        assert!(at_floor.abs() < 1e-4, "floor {at_floor}");
        assert!((at_ceiling - 1.0).abs() < 1e-4, "ceiling {at_ceiling}");
        assert_eq!(openness_target(0.0, &closure), 0.0);
        assert_eq!(openness_target(1.0, &closure), 1.0);
    }

    #[test]
    fn openness_target_is_the_plain_level_without_mapping() {
        let closure = LipSyncClosure {
            openness_mapping_enabled: Some(false),
            ..LipSyncClosure::default()
        };
        assert_eq!(openness_target(0.3, &closure), 0.3);
    }

    #[test]
    fn openness_target_rejects_a_positive_floor() {
        let closure = LipSyncClosure {
            openness_floor_db: Some(5.0),
            ..LipSyncClosure::default()
        };
        let at_floor = openness_target(10f32.powf(-40.0 / 20.0), &closure);
        assert!(at_floor.abs() < 1e-4, "{at_floor}");
    }

    #[test]
    fn recorded_and_live_speech_open_the_mouth_equally() {
        let open =
            |level| LipSyncController::new().step(0.05, &mut mouth_tracks(1.0), Some(level), None);
        let recorded = open(LipSyncLevel::Envelope(0.05));
        assert_eq!(recorded, open(LipSyncLevel::Voice(0.05)));
        assert!(recorded > 0.3, "average speech opened only {recorded}");
    }

    #[test]
    fn full_level_scrubs_the_mouth_clip_on_track_four() {
        let mut lip = LipSyncController::new();
        let mut tracks = mouth_tracks(2.0);
        let openness = lip.step(0.05, &mut tracks, Some(LipSyncLevel::Envelope(1.0)), None);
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
    fn not_talking_releases_without_touching_track() {
        let mut lip = LipSyncController::new();
        let mut tracks = mouth_tracks(1.0);
        lip.step(0.05, &mut tracks, Some(LipSyncLevel::Envelope(1.0)), None);
        tracks.ops.clear();
        let before = lip.openness;
        let after = lip.step(0.05, &mut tracks, None, None);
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
                &mut tracks,
                Some(LipSyncLevel::Envelope(1.0)),
                Some(&closure),
            );
        }
        assert!((lip.openness - 0.5).abs() < 1e-4, "{}", lip.openness);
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
                &mut tracks,
                Some(LipSyncLevel::Envelope(1.0)),
                Some(&closure),
            );
        }
        let open = lip.openness;
        lip.step(
            0.05,
            &mut tracks,
            Some(LipSyncLevel::Envelope(0.0)),
            Some(&closure),
        );
        assert_eq!(lip.openness, open, "first dip frame must hold");
        lip.step(
            0.05,
            &mut tracks,
            Some(LipSyncLevel::Envelope(0.0)),
            Some(&closure),
        );
        assert_eq!(
            lip.openness, open,
            "second dip frame still within 100 ms hold"
        );
        lip.step(
            0.05,
            &mut tracks,
            Some(LipSyncLevel::Envelope(0.0)),
            Some(&closure),
        );
        assert!(lip.openness < open, "hold expired");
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
            &mut tracks,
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
                    &mut tracks,
                    Some(LipSyncLevel::Envelope(0.8)),
                    None,
                );
            }
            lip.openness
        };
        let (a, b) = (run(60.0), run(120.0));
        assert!((a - b).abs() < 1e-4, "60 Hz {a} vs 120 Hz {b}");
    }
}
