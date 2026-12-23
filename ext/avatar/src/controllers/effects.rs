//! Facial effect overlays: blush, tears, sweat (port of
//! `legacy/src/lib/avatar/engine/effects.ts`).

use rusty_spine::Skeleton;

use super::{AnimationTracks, EntryParams, RandomSource, pick_anim, weighted};
use crate::types::{IntensityProfile, ProjectConfig};

/// Primary effect overlay track.
pub const FX_TRACK: usize = 5;
/// Extra effect overlay tracks.
pub const FX_EXTRA_TRACKS: [usize; 3] = [7, 15, 16];
/// Crossfade for effect changes.
pub const FX_MIX: f32 = 0.28;
/// Fallback "blush off" clip.
pub const FX_OFF_FALLBACK: &str = "facial_add_blush_000_off";

/// Slot is always hidden (`nose_hi`, `cheek_line`) or hidden while effects are off.
#[must_use]
pub fn is_fx_slot_hidden(slot_name: &str, keep_on: bool) -> bool {
    if slot_name.contains("nose_hi") || slot_name.contains("cheek_line") {
        return true;
    }
    !keep_on
        && [
            "face_cheek",
            "face_pale",
            "face_tear",
            "face_sweat",
            "mouth_drool",
        ]
        .iter()
        .any(|p| slot_name.contains(p))
}

/// Clears attachments of effect slots that should be hidden (legacy `hideFxSlots`, run
/// before world transforms each frame).
pub fn hide_fx_slots(skeleton: &mut Skeleton, keep_on: bool) {
    for mut slot in skeleton.slots_mut() {
        if is_fx_slot_hidden(slot.data().name(), keep_on) {
            // SAFETY: clearing to `None` attaches nothing, so no foreign attachment can be
            // bound to this slot.
            #[expect(
                unsafe_code,
                reason = "rusty_spine exposes Slot::set_attachment as unsafe"
            )]
            unsafe {
                slot.set_attachment(None);
            }
        }
    }
}

/// Emotion inputs for [`EffectsController::sync_fx`].
#[derive(Debug, Clone, Copy)]
pub struct FxContext<'a> {
    /// Current emotion id.
    pub emotion: &'a str,
    /// Current tension band.
    pub band: &'a str,
    /// Active intensity tables.
    pub intensity: Option<&'a IntensityProfile>,
    /// Project configuration (`fxOnAnimNames` / `fxOffAnimNames`).
    pub project: Option<&'a ProjectConfig>,
}

/// Facial effect overlay state (legacy `EffectsController`).
#[derive(Debug, Clone, Default)]
pub struct EffectsController {
    fx_on: bool,
    fx_key: String,
    memo_key: String,
    memo_names: Option<Vec<String>>,
}

/// Fallback facial effects when a rig ships `fxOnAnimNames` (blush/tear/sweat clips) but
/// leaves `effectSets` empty (e.g. the bundled standing rig `crf_skn_002_0001_99`).
fn fallback_effect_names(emotion: &str, band: &str, pc: Option<&ProjectConfig>) -> Vec<String> {
    let Some(pc) = pc else {
        return Vec::new();
    };
    let candidates: &[&str] = match emotion {
        "shy" | "cuddle" => &["blush001"],
        "crying" => &["tear001", "blush001"],
        "sad" if band == "strong" => &["tear001"],
        _ => &[],
    };
    candidates
        .iter()
        .filter(|name| pc.fx_on_anim_names.contains_key(**name))
        .map(|name| (*name).to_owned())
        .collect()
}

impl EffectsController {
    /// Creates a controller with effects off.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Resets state (legacy `reset`).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Effect overlays are currently on.
    #[must_use]
    pub fn fx_on(&self) -> bool {
        self.fx_on
    }

    /// Effect names for `emotion|band`, rolled once and memoized (legacy `effectNames`).
    pub fn effect_names(
        &mut self,
        emotion: &str,
        band: &str,
        intensity: Option<&IntensityProfile>,
        rng: &mut impl RandomSource,
    ) -> &[String] {
        let key = format!("{emotion}|{band}");
        if self.memo_names.is_none() || self.memo_key != key {
            let sets = intensity.map_or(&[][..], |i| i.effect_sets.as_slice());
            let live: Vec<_> = sets
                .iter()
                .filter(|s| !s.names.is_empty() && s.weight.is_none_or(|w| w > 0.0))
                .collect();
            let names = weighted(&live, |s| s.weight.filter(|w| *w > 0.0).unwrap_or(1.0), rng)
                .map_or_else(Vec::new, |s| s.names.clone());
            self.memo_key = key;
            self.memo_names = Some(names);
        }
        self.memo_names.as_deref().unwrap_or(&[])
    }

    /// Applies effect overlays for the current emotion (legacy `syncFx`).
    ///
    /// No-op when the effect set is unchanged unless `immediate`.
    pub fn sync_fx<T: AnimationTracks + ?Sized>(
        &mut self,
        immediate: bool,
        tracks: &mut T,
        ctx: &FxContext<'_>,
        rng: &mut impl RandomSource,
    ) {
        let pc = ctx.project;
        let names = if ctx.intensity.is_none_or(|i| i.effect_sets.is_empty()) {
            fallback_effect_names(ctx.emotion, ctx.band, pc)
        } else {
            self.effect_names(ctx.emotion, ctx.band, ctx.intensity, rng)
                .to_vec()
        };
        let mut sorted: Vec<&str> = names.iter().map(String::as_str).collect();
        sorted.sort_unstable();
        let key = sorted.join(",");
        if key == self.fx_key && !immediate {
            return;
        }
        self.fx_key = key;

        let mix = if immediate { 0.0 } else { FX_MIX };
        let on_map = pc.map(|c| &c.fx_on_anim_names);
        let off_map = pc.map(|c| &c.fx_off_anim_names);

        if names.is_empty() {
            self.fx_on = false;
            let off_name = off_map.and_then(|m| m.get("blush001")).map(String::as_str);
            let clip = pick_anim(tracks, off_name)
                .or_else(|| pick_anim(tracks, Some(FX_OFF_FALLBACK)))
                .map(std::borrow::Cow::into_owned);
            match clip {
                Some(clip) => {
                    tracks.set_animation(FX_TRACK, &clip, false, EntryParams::mix(mix));
                }
                None => tracks.set_empty_animation(FX_TRACK, mix),
            }
            for track in FX_EXTRA_TRACKS {
                tracks.set_empty_animation(track, mix);
            }
            return;
        }

        self.fx_on = true;
        let resolve = |tracks: &T, name: &str| {
            let mapped = on_map
                .and_then(|m| m.get(name))
                .map_or(name, String::as_str);
            pick_anim(tracks, Some(mapped)).map(std::borrow::Cow::into_owned)
        };
        match resolve(tracks, &names[0]) {
            Some(clip) => {
                tracks.set_animation(FX_TRACK, &clip, true, EntryParams::mix(mix));
            }
            None => tracks.set_empty_animation(FX_TRACK, mix),
        }
        for (i, track) in FX_EXTRA_TRACKS.into_iter().enumerate() {
            match names.get(i + 1).and_then(|n| resolve(tracks, n)) {
                Some(clip) => {
                    tracks.set_animation(track, &clip, true, EntryParams::mix(mix));
                }
                None => tracks.set_empty_animation(track, mix),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controllers::test_support::{FakeTracks, SeqRandom, TrackOp};
    use crate::types::EffectSet;

    #[test]
    fn fx_slot_rules_match_legacy_patterns() {
        assert!(is_fx_slot_hidden("face_nose_hi", true));
        assert!(is_fx_slot_hidden("cheek_line_L", true));
        assert!(is_fx_slot_hidden("face_tear_L", false));
        assert!(!is_fx_slot_hidden("face_tear_L", true));
        assert!(!is_fx_slot_hidden("arm_L", false));
    }

    fn intensity_with(sets: Vec<EffectSet>) -> IntensityProfile {
        IntensityProfile {
            effect_sets: sets,
            ..IntensityProfile::default()
        }
    }

    #[test]
    fn effect_names_are_memoized_per_emotion_band() {
        let ip = intensity_with(vec![
            EffectSet {
                weight: Some(1.0),
                names: vec!["tear001".into()],
            },
            EffectSet {
                weight: Some(1.0),
                names: vec!["blush001".into()],
            },
        ]);
        let mut fx = EffectsController::new();
        let first = fx
            .effect_names("sad", "low", Some(&ip), &mut SeqRandom::constant(0.1))
            .to_vec();
        let again = fx
            .effect_names("sad", "low", Some(&ip), &mut SeqRandom::constant(0.9))
            .to_vec();
        assert_eq!(first, again);
        let other = fx
            .effect_names("sad", "high", Some(&ip), &mut SeqRandom::constant(0.9))
            .to_vec();
        assert_eq!(other, vec!["blush001".to_owned()]);
    }

    #[test]
    fn sync_fx_without_effects_plays_off_clip_and_clears_extras() {
        let mut tracks = FakeTracks::with_animations(&[FX_OFF_FALLBACK]);
        let mut fx = EffectsController::new();
        let ctx = FxContext {
            emotion: "neutral",
            band: "low",
            intensity: None,
            project: None,
        };
        fx.sync_fx(true, &mut tracks, &ctx, &mut SeqRandom::constant(0.5));
        assert!(!fx.fx_on());
        assert_eq!(
            tracks.ops,
            vec![
                TrackOp::Set {
                    track: FX_TRACK,
                    name: FX_OFF_FALLBACK.into(),
                    looping: false,
                    params: EntryParams::mix(0.0),
                },
                TrackOp::SetEmpty { track: 7, mix: 0.0 },
                TrackOp::SetEmpty {
                    track: 15,
                    mix: 0.0
                },
                TrackOp::SetEmpty {
                    track: 16,
                    mix: 0.0
                },
            ]
        );
    }

    #[test]
    fn sync_fx_maps_effect_names_and_skips_unchanged_sets() {
        let ip = intensity_with(vec![EffectSet {
            weight: None,
            names: vec!["tear001".into(), "blush001".into()],
        }]);
        let mut pc = ProjectConfig::default();
        pc.fx_on_anim_names
            .insert("tear001".into(), "facial_add_tear_001_on".into());
        let mut tracks = FakeTracks::with_animations(&["facial_add_tear_001_on", "blush001"]);
        let mut fx = EffectsController::new();
        let mut rng = SeqRandom::constant(0.5);
        let ctx = FxContext {
            emotion: "sad",
            band: "low",
            intensity: Some(&ip),
            project: Some(&pc),
        };
        fx.sync_fx(false, &mut tracks, &ctx, &mut rng);
        assert!(fx.fx_on());
        assert_eq!(
            tracks.ops[..2],
            [
                TrackOp::Set {
                    track: FX_TRACK,
                    name: "facial_add_tear_001_on".into(),
                    looping: true,
                    params: EntryParams::mix(FX_MIX),
                },
                TrackOp::Set {
                    track: 7,
                    name: "blush001".into(),
                    looping: true,
                    params: EntryParams::mix(FX_MIX),
                },
            ]
        );
        assert_eq!(tracks.ops.len(), 4);
        tracks.ops.clear();
        fx.sync_fx(false, &mut tracks, &ctx, &mut rng);
        assert_eq!(
            tracks.ops,
            Vec::new(),
            "unchanged effect set must not requeue"
        );
    }

    #[test]
    fn sync_fx_falls_back_when_effect_sets_are_empty_but_rig_ships_fx() {
        let mut pc = ProjectConfig::default();
        pc.fx_on_anim_names
            .insert("blush001".into(), "facial_add_blush_on".into());
        pc.fx_on_anim_names
            .insert("tear001".into(), "facial_add_tear_on".into());
        let mut tracks =
            FakeTracks::with_animations(&["facial_add_blush_on", "facial_add_tear_on"]);
        let mut fx = EffectsController::new();
        let mut rng = SeqRandom::constant(0.5);
        let ctx = FxContext {
            emotion: "crying",
            band: "normal",
            intensity: None,
            project: Some(&pc),
        };
        fx.sync_fx(true, &mut tracks, &ctx, &mut rng);
        assert!(fx.fx_on());
        assert_eq!(
            tracks.ops[..2],
            [
                TrackOp::Set {
                    track: FX_TRACK,
                    name: "facial_add_tear_on".into(),
                    looping: true,
                    params: EntryParams::mix(0.0),
                },
                TrackOp::Set {
                    track: 7,
                    name: "facial_add_blush_on".into(),
                    looping: true,
                    params: EntryParams::mix(0.0),
                },
            ]
        );
    }
}
