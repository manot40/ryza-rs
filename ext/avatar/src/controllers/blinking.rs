//! Natural blinking on Spine track 2 (port of `legacy/src/lib/avatar/engine/blinking.ts`).
//!
//! Each cycle picks a weighted [`BlinkMode`] from the tension profile, plays `eyeClosed`
//! then queues `eyeOpen` back (held shut for `closed` mode), and schedules the next blink
//! from the mode's interval ± jitter.

use super::{AnimationTracks, EntryParams, RandomSource, weighted};
use crate::types::{BlinkMode, EyeModeEntry, TensionProfile, positive_or};

/// Spine track that carries the eyelid clips.
pub const BLINK_TRACK: usize = 2;

/// Per-frame inputs for [`BlinkingController::update`].
#[derive(Debug, Clone, Copy, Default)]
pub struct BlinkInputs<'a> {
    /// Open-eye clip (current expression).
    pub eye_open: Option<&'a str>,
    /// Closed-eye clip (current expression).
    pub eye_closed: Option<&'a str>,
    /// A one-shot gesture is playing on track 1.
    pub one_shot_busy: bool,
    /// Active tension profile.
    pub profile: Option<&'a TensionProfile>,
}

/// Blink timer and closed-eye hold state.
#[derive(Debug, Clone, Default)]
pub struct BlinkingController {
    blink_timer: f32,
    mode: BlinkMode,
    closed_duration: f32,
    closed_hold: f32,
}

impl BlinkingController {
    /// Creates a controller that blinks on the first eligible frame (legacy initial state).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Resets to the initial state (legacy `reset`).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Seconds until the next blink attempt.
    #[must_use]
    pub fn blink_timer(&self) -> f32 {
        self.blink_timer
    }

    /// Mode chosen for the most recent blink.
    #[must_use]
    pub fn mode(&self) -> BlinkMode {
        self.mode
    }

    /// Remaining closed-eye hold seconds (blinks are suppressed while positive).
    #[must_use]
    pub fn closed_hold(&self) -> f32 {
        self.closed_hold
    }

    /// Picks the next blink mode and returns the gap in seconds (legacy `nextBlinkGap`).
    pub fn next_blink_gap(
        &mut self,
        profile: Option<&TensionProfile>,
        rng: &mut impl RandomSource,
    ) -> f32 {
        let entries = profile.map_or(&[][..], TensionProfile::eye_mode_entries);
        let candidates: Vec<&EyeModeEntry> = entries
            .iter()
            .filter(|e| {
                e.weight.unwrap_or(0.0) > 0.0
                    && matches!(
                        e.mode,
                        BlinkMode::Blink | BlinkMode::BlinkFast | BlinkMode::Closed
                    )
            })
            .collect();
        let pick = weighted(&candidates, |e| e.weight.unwrap_or(0.0), rng).copied();

        self.mode = pick.map_or(BlinkMode::Blink, |p| p.mode);
        self.closed_duration = match pick {
            Some(p) if p.mode == BlinkMode::Closed => positive_or(p.duration_seconds, 1.5),
            _ => 0.0,
        };

        let Some(pick) = pick else {
            return 2.4 + rng.next_f32() * 3.2;
        };

        let interval = positive_or(
            pick.interval_seconds,
            match pick.mode {
                BlinkMode::BlinkFast => 1.4,
                BlinkMode::Closed => 5.5,
                _ => 3.0,
            },
        );
        let jitter = positive_or(
            pick.jitter_seconds,
            if pick.mode == BlinkMode::Closed {
                1.5
            } else {
                0.0
            },
        );
        let mut gap = interval + (rng.next_f32() * 2.0 - 1.0) * jitter;
        if pick.mode == BlinkMode::BlinkFast {
            gap *= 0.55;
        }
        gap.max(0.45)
    }

    /// Advances timers and, when due, queues a blink on [`BLINK_TRACK`].
    ///
    /// `tracks` is `None` while the avatar is not ready. Blinks are skipped while a one-shot
    /// is busy, while a closed-eye hold is active, or when either eye clip is missing.
    pub fn update<T: AnimationTracks + ?Sized>(
        &mut self,
        dt: f32,
        tracks: Option<&mut T>,
        inputs: &BlinkInputs<'_>,
        rng: &mut impl RandomSource,
    ) {
        let BlinkInputs {
            eye_open,
            eye_closed,
            one_shot_busy,
            profile,
        } = *inputs;
        if self.closed_hold > 0.0 {
            self.closed_hold -= dt;
        }
        self.blink_timer -= dt;

        let (Some(tracks), Some(eye_open), Some(eye_closed)) = (
            tracks,
            eye_open.filter(|s| !s.is_empty()),
            eye_closed.filter(|s| !s.is_empty()),
        ) else {
            return;
        };
        if self.blink_timer > 0.0 || one_shot_busy || self.closed_hold > 0.0 {
            return;
        }

        self.blink_timer = self.next_blink_gap(profile, rng);
        let fast = self.mode == BlinkMode::BlinkFast;
        tracks.set_animation(
            BLINK_TRACK,
            eye_closed,
            false,
            EntryParams::mix(if fast { 0.03 } else { 0.04 }),
        );

        let shut = if self.mode == BlinkMode::Closed {
            if self.closed_duration > 0.0 {
                self.closed_duration
            } else {
                1.5
            }
        } else {
            0.0
        };
        let back_mix = if fast { 0.06 } else { 0.08 };
        tracks.add_animation(
            BLINK_TRACK,
            eye_open,
            true,
            shut,
            EntryParams::mix(back_mix),
        );
        if shut > 0.0 {
            self.closed_hold = shut + back_mix;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controllers::test_support::{FakeTracks, SeqRandom, TrackOp};
    use crate::types::TensionGaze;

    fn profile(entries: Vec<EyeModeEntry>) -> TensionProfile {
        TensionProfile {
            gaze: Some(TensionGaze {
                eye_mode_entries: entries,
                ..TensionGaze::default()
            }),
            ..TensionProfile::default()
        }
    }

    fn entry(mode: BlinkMode, weight: f32) -> EyeModeEntry {
        EyeModeEntry {
            mode,
            weight: Some(weight),
            ..EyeModeEntry::default()
        }
    }

    fn eyes() -> FakeTracks {
        FakeTracks::with_animations(&["eye_open", "eye_closed"])
    }

    fn inputs(profile: Option<&TensionProfile>, busy: bool) -> BlinkInputs<'_> {
        BlinkInputs {
            eye_open: Some("eye_open"),
            eye_closed: Some("eye_closed"),
            one_shot_busy: busy,
            profile,
        }
    }

    #[test]
    fn gap_without_profile_uses_legacy_random_range() {
        let mut blink = BlinkingController::new();
        let gap = blink.next_blink_gap(None, &mut SeqRandom::constant(0.5));
        assert!((gap - (2.4 + 0.5 * 3.2)).abs() < 1e-6, "gap {gap}");
        assert_eq!(blink.mode(), BlinkMode::Blink);
    }

    #[test]
    fn gap_for_blink_fast_scales_default_interval() {
        let mut blink = BlinkingController::new();
        let p = profile(vec![entry(BlinkMode::BlinkFast, 1.0)]);
        let gap = blink.next_blink_gap(Some(&p), &mut SeqRandom::constant(0.5));
        assert!((gap - 1.4 * 0.55).abs() < 1e-6, "gap {gap}");
    }

    #[test]
    fn gap_never_drops_below_floor() {
        let mut blink = BlinkingController::new();
        let mut e = entry(BlinkMode::Blink, 1.0);
        e.interval_seconds = Some(0.1);
        let gap = blink.next_blink_gap(Some(&profile(vec![e])), &mut SeqRandom::constant(0.5));
        assert_eq!(gap, 0.45);
    }

    #[test]
    fn unknown_and_zero_weight_modes_are_never_picked() {
        let mut blink = BlinkingController::new();
        let p = profile(vec![
            entry(BlinkMode::Other, 5.0),
            entry(BlinkMode::Closed, 0.0),
            entry(BlinkMode::BlinkFast, 1.0),
        ]);
        blink.next_blink_gap(Some(&p), &mut SeqRandom::constant(0.99));
        assert_eq!(blink.mode(), BlinkMode::BlinkFast);
    }

    #[test]
    fn first_update_queues_close_then_open_on_track_two() {
        let mut blink = BlinkingController::new();
        let mut tracks = eyes();
        blink.update(
            0.016,
            Some(&mut tracks),
            &inputs(None, false),
            &mut SeqRandom::constant(0.5),
        );
        assert_eq!(
            tracks.ops,
            vec![
                TrackOp::Set {
                    track: BLINK_TRACK,
                    name: "eye_closed".into(),
                    looping: false,
                    params: EntryParams::mix(0.04),
                },
                TrackOp::Add {
                    track: BLINK_TRACK,
                    name: "eye_open".into(),
                    looping: true,
                    delay: 0.0,
                    params: EntryParams::mix(0.08),
                },
            ]
        );
    }

    #[test]
    fn closed_mode_holds_eyes_shut_and_suppresses_blinks() {
        let mut blink = BlinkingController::new();
        let mut tracks = eyes();
        let mut closed = entry(BlinkMode::Closed, 1.0);
        closed.duration_seconds = Some(2.0);
        let p = profile(vec![closed]);
        let mut rng = SeqRandom::constant(0.5);
        blink.update(0.016, Some(&mut tracks), &inputs(Some(&p), false), &mut rng);
        assert!(matches!(tracks.ops[1], TrackOp::Add { delay, .. } if (delay - 2.0).abs() < 1e-6));
        assert!((blink.closed_hold() - 2.08).abs() < 1e-6);

        // Force the timer due; the hold must still suppress a new blink.
        blink.blink_timer = 0.0;
        tracks.ops.clear();
        blink.update(0.5, Some(&mut tracks), &inputs(Some(&p), false), &mut rng);
        assert_eq!(tracks.ops, Vec::new(), "ops: {:?}", tracks.ops);
    }

    #[test]
    fn one_shot_busy_defers_blink() {
        let mut blink = BlinkingController::new();
        let mut tracks = eyes();
        blink.update(
            0.016,
            Some(&mut tracks),
            &inputs(None, true),
            &mut SeqRandom::constant(0.5),
        );
        assert_eq!(tracks.ops, Vec::new());
    }

    #[test]
    fn missing_eye_clip_skips_blink_but_timer_still_runs() {
        let mut blink = BlinkingController::new();
        let mut tracks = eyes();
        let no_open = BlinkInputs {
            eye_open: None,
            ..inputs(None, false)
        };
        blink.update(
            0.25,
            Some(&mut tracks),
            &no_open,
            &mut SeqRandom::constant(0.5),
        );
        assert_eq!(tracks.ops, Vec::new());
        assert_eq!(blink.blink_timer(), -0.25);
    }

    #[test]
    fn blink_cadence_is_identical_at_60_and_120_hz() {
        let count_blinks = |hz: f32, frames: usize| {
            let mut blink = BlinkingController::new();
            let mut tracks = eyes();
            let mut rng = SeqRandom::new(&[0.2, 0.7, 0.4, 0.9]);
            for _ in 0..frames {
                blink.update(1.0 / hz, Some(&mut tracks), &inputs(None, false), &mut rng);
            }
            tracks.ops.len() / 2
        };
        assert_eq!(count_blinks(60.0, 1800), count_blinks(120.0, 3600));
    }
}
