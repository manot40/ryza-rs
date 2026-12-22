//! Natural blinking on Spine track 2 (port of `legacy/src/lib/avatar/engine/blinking.ts`).
//!
//! Each cycle picks a weighted [`BlinkMode`] from the tension profile, plays `eyeClosed`
//! then queues `eyeOpen` back (held shut for `closed` mode), and schedules the next blink
//! from the mode's interval ± jitter.

use super::{AnimationTracks, EntryParams, RandomSource, random_range, weighted};
use crate::types::{BlinkMode, TensionProfile, positive_or};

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

/// One rolled blink.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Blink {
    mode: BlinkMode,
    /// Seconds until the next blink.
    gap: f32,
    /// Seconds the eyes stay shut.
    shut: f32,
}

/// Rolls a blink from the profile's weighted modes (legacy `nextBlinkGap`).
fn roll_blink(profile: Option<&TensionProfile>, rng: &mut impl RandomSource) -> Blink {
    let candidates: Vec<_> = profile
        .map_or(&[][..], TensionProfile::eye_mode_entries)
        .iter()
        .filter(|e| e.weight.is_some_and(|w| w > 0.0) && e.mode != BlinkMode::Other)
        .collect();
    let Some(pick) = weighted(&candidates, |e| e.weight.unwrap_or(0.0), rng) else {
        return Blink {
            mode: BlinkMode::Blink,
            gap: random_range(2.4, 5.6, rng),
            shut: 0.0,
        };
    };
    let (interval, jitter, scale, shut) = match pick.mode {
        BlinkMode::BlinkFast => (1.4, 0.0, 0.55, 0.0),
        BlinkMode::Closed => (5.5, 1.5, 1.0, positive_or(pick.duration_seconds, 1.5)),
        BlinkMode::Blink | BlinkMode::Other => (3.0, 0.0, 1.0, 0.0),
    };
    let interval = positive_or(pick.interval_seconds, interval);
    let jitter = positive_or(pick.jitter_seconds, jitter);
    let gap = (interval + random_range(-1.0, 1.0, rng) * jitter) * scale;
    Blink {
        mode: pick.mode,
        gap: gap.max(0.45),
        shut,
    }
}

/// Blink timer and closed-eye hold state.
#[derive(Debug, Clone, Default)]
pub struct BlinkingController {
    /// Seconds until the next blink attempt.
    timer: f32,
    /// Remaining closed-eye seconds; blinks are suppressed while positive.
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

    /// Restarts the wait for the next blink from `profile`, so an emotion change does not
    /// blink by itself.
    pub fn reschedule(&mut self, profile: Option<&TensionProfile>, rng: &mut impl RandomSource) {
        self.timer = roll_blink(profile, rng).gap;
    }

    /// Advances timers and, when due, queues a blink on [`BLINK_TRACK`].
    ///
    /// Blinks wait while a one-shot is busy, while the eyes are held shut, or while either
    /// eye clip is missing.
    pub fn update<T: AnimationTracks + ?Sized>(
        &mut self,
        dt: f32,
        tracks: &mut T,
        inputs: &BlinkInputs<'_>,
        rng: &mut impl RandomSource,
    ) {
        if self.closed_hold > 0.0 {
            self.closed_hold -= dt;
        }
        self.timer -= dt;
        let (Some(eye_open), Some(eye_closed)) = (inputs.eye_open, inputs.eye_closed) else {
            return;
        };
        if self.timer > 0.0 || self.closed_hold > 0.0 || inputs.one_shot_busy {
            return;
        }

        let Blink { mode, gap, shut } = roll_blink(inputs.profile, rng);
        self.timer = gap;
        let (close_mix, open_mix) = if mode == BlinkMode::BlinkFast {
            (0.03, 0.06)
        } else {
            (0.04, 0.08)
        };
        let (close, open) = (EntryParams::mix(close_mix), EntryParams::mix(open_mix));
        tracks.set_animation(BLINK_TRACK, eye_closed, false, close);
        tracks.add_animation(BLINK_TRACK, eye_open, true, shut, open);
        if shut > 0.0 {
            self.closed_hold = shut + open_mix;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controllers::test_support::{FakeTracks, SeqRandom, TrackOp};
    use crate::types::{EyeModeEntry, TensionGaze};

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
        let blink = roll_blink(None, &mut SeqRandom::constant(0.5));
        assert!((blink.gap - (2.4 + 0.5 * 3.2)).abs() < 1e-6, "{blink:?}");
        assert_eq!(blink.mode, BlinkMode::Blink);
    }

    #[test]
    fn gap_for_blink_fast_scales_default_interval() {
        let p = profile(vec![entry(BlinkMode::BlinkFast, 1.0)]);
        let blink = roll_blink(Some(&p), &mut SeqRandom::constant(0.5));
        assert!((blink.gap - 1.4 * 0.55).abs() < 1e-6, "{blink:?}");
    }

    #[test]
    fn gap_never_drops_below_floor() {
        let mut e = entry(BlinkMode::Blink, 1.0);
        e.interval_seconds = Some(0.1);
        let blink = roll_blink(Some(&profile(vec![e])), &mut SeqRandom::constant(0.5));
        assert_eq!(blink.gap, 0.45);
    }

    #[test]
    fn unknown_and_zero_weight_modes_are_never_picked() {
        let p = profile(vec![
            entry(BlinkMode::Other, 5.0),
            entry(BlinkMode::Closed, 0.0),
            entry(BlinkMode::BlinkFast, 1.0),
        ]);
        let blink = roll_blink(Some(&p), &mut SeqRandom::constant(0.99));
        assert_eq!(blink.mode, BlinkMode::BlinkFast);
    }

    #[test]
    fn reschedule_delays_the_next_blink() {
        let mut blink = BlinkingController::new();
        let mut tracks = eyes();
        let mut rng = SeqRandom::constant(0.5);
        blink.reschedule(None, &mut rng);
        blink.update(3.9, &mut tracks, &inputs(None, false), &mut rng);
        assert_eq!(tracks.ops, Vec::new());
        blink.update(0.2, &mut tracks, &inputs(None, false), &mut rng);
        assert_eq!(tracks.ops.len(), 2, "{:?}", tracks.ops);
    }

    #[test]
    fn reschedule_keeps_closed_eyes_shut() {
        let mut blink = BlinkingController {
            timer: 0.0,
            closed_hold: 9.0,
        };
        let mut tracks = eyes();
        let mut rng = SeqRandom::constant(0.5);
        blink.reschedule(None, &mut rng);
        blink.update(5.0, &mut tracks, &inputs(None, false), &mut rng);
        assert_eq!(tracks.ops, Vec::new());
    }

    #[test]
    fn first_update_queues_close_then_open_on_track_two() {
        let mut blink = BlinkingController::new();
        let mut tracks = eyes();
        blink.update(
            0.016,
            &mut tracks,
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
        blink.update(0.016, &mut tracks, &inputs(Some(&p), false), &mut rng);
        assert!(matches!(tracks.ops[1], TrackOp::Add { delay, .. } if (delay - 2.0).abs() < 1e-6));
        assert!((blink.closed_hold - 2.08).abs() < 1e-6);

        // Force the timer due; the hold must still suppress a new blink.
        blink.timer = 0.0;
        tracks.ops.clear();
        blink.update(0.5, &mut tracks, &inputs(Some(&p), false), &mut rng);
        assert_eq!(tracks.ops, Vec::new(), "ops: {:?}", tracks.ops);
    }

    #[test]
    fn one_shot_busy_defers_blink() {
        let mut blink = BlinkingController::new();
        let mut tracks = eyes();
        blink.update(
            0.016,
            &mut tracks,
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
        blink.update(0.25, &mut tracks, &no_open, &mut SeqRandom::constant(0.5));
        assert_eq!(tracks.ops, Vec::new());
        assert_eq!(blink.timer, -0.25);
    }

    #[test]
    fn blink_cadence_is_identical_at_60_and_120_hz() {
        let count_blinks = |hz: f32, frames: usize| {
            let mut blink = BlinkingController::new();
            let mut tracks = eyes();
            let mut rng = SeqRandom::new(&[0.2, 0.7, 0.4, 0.9]);
            for _ in 0..frames {
                blink.update(1.0 / hz, &mut tracks, &inputs(None, false), &mut rng);
            }
            tracks.ops.len() / 2
        };
        assert_eq!(count_blinks(60.0, 1800), count_blinks(120.0, 3600));
    }
}
