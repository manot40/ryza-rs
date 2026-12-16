//! Framerate-independent procedural controllers ported from `legacy/src/lib/avatar/engine/`.
//!
//! Every controller advances with a clamped frame `dt` ([`clamp_frame_dt`], legacy
//! `renderFrame`'s `Math.min(rawDt, 0.05)`) and exponential smoothing
//! ([`exp_smoothing`] = `1 - e^(-dt/tau)`), so 60/120/144 Hz produce the same curves.
//!
//! Controllers talk to Spine through two narrow seams so they stay unit-testable without
//! `.assets/`: [`AnimationTracks`] (track queue) and [`SkeletonBones`] (bone world positions
//! and procedural offsets). Both are implemented for `rusty_spine` types here and consumed
//! through generics (static dispatch on the per-frame path).

pub mod blinking;
pub mod camera;
pub mod distance_mix;
pub mod gaze;
pub mod lipsync;
pub mod motion;

use std::borrow::Cow;

use glam::Vec2;
use rusty_spine::{AnimationState, Skeleton};

/// Largest simulation step per frame (legacy `renderFrame`: `Math.min(rawDt, 0.05)`).
pub const MAX_FRAME_DT: f32 = 0.05;

/// Clamps a raw frame delta to `0.0..=MAX_FRAME_DT`; NaN/negative become `0.0`.
#[must_use]
pub fn clamp_frame_dt(raw_dt: f32) -> f32 {
    if raw_dt.is_finite() && raw_dt > 0.0 {
        raw_dt.min(MAX_FRAME_DT)
    } else {
        0.0
    }
}

/// Exponential smoothing factor `1 - e^(-dt/tau)` for a time constant `tau` (seconds).
#[must_use]
pub fn exp_smoothing(dt: f32, tau: f32) -> f32 {
    1.0 - (-dt / tau).exp()
}

/// Exponential smoothing factor `1 - e^(-dt*rate)` for a rate (per second).
#[must_use]
pub fn rate_smoothing(dt: f32, rate: f32) -> f32 {
    1.0 - (-dt * rate).exp()
}

/// Cubic Hermite ease `u²(3 - 2u)` (legacy smoothstep).
#[must_use]
pub fn smoothstep(u: f32) -> f32 {
    u * u * (3.0 - 2.0 * u)
}

// ---------------------------------------------------------------------------
// util.ts ports
// ---------------------------------------------------------------------------

/// Clamps `v` into `lo..=hi`; NaN yields `lo` (legacy `clamp`).
#[must_use]
pub fn clamp(v: f32, lo: f32, hi: f32) -> f32 {
    if v.is_nan() || v < lo {
        lo
    } else if v > hi {
        hi
    } else {
        v
    }
}

/// Linear interpolation `a + (b - a) * t`.
#[must_use]
pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Zero-pads `floor(n)` to three digits; non-finite input yields `"000"` (legacy `pad3`).
#[must_use]
pub fn pad3(n: f64) -> String {
    let floored = if n.is_finite() { n.floor() } else { 0.0 };
    #[expect(
        clippy::cast_possible_truncation,
        reason = "pad3 formats small asset indices; out-of-range values saturate"
    )]
    let int = floored as i64;
    format!("{int:03}")
}

/// Normalizes a skeleton hash to 16 lowercase hex chars (legacy `hashHex`).
///
/// Accepts plain hex, signed-half form (`-2a81ab33-1db7ab26`), or separated bytes; returns
/// `""` for empty or hex-free input.
#[must_use]
pub fn hash_hex(raw: &str) -> String {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        return String::new();
    }
    if let Some(signed) = parse_signed_halves(&s) {
        return signed;
    }
    let hex: String = s.chars().filter(char::is_ascii_hexdigit).collect();
    if hex.is_empty() {
        return String::new();
    }
    if hex.len() >= 16 {
        hex[hex.len() - 16..].to_owned()
    } else {
        format!("{hex:0>16}")
    }
}

/// `^(-?)([0-9a-f]{8})(-?)([0-9a-f]{8})$` → two's-complement unsigned halves.
fn parse_signed_halves(s: &str) -> Option<String> {
    let (neg_a, rest) = s.strip_prefix('-').map_or((false, s), |r| (true, r));
    let half_a = rest.get(..8)?;
    let rest = rest.get(8..)?;
    let (neg_b, half_b) = rest.strip_prefix('-').map_or((false, rest), |r| (true, r));
    if half_b.len() != 8
        || !half_a.bytes().all(|b| b.is_ascii_hexdigit())
        || !half_b.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    let mut va = u32::from_str_radix(half_a, 16).ok()?;
    let mut vb = u32::from_str_radix(half_b, 16).ok()?;
    if neg_a {
        va = 0u32.wrapping_sub(va);
    }
    if neg_b {
        vb = 0u32.wrapping_sub(vb);
    }
    Some(format!("{va:08x}{vb:08x}"))
}

/// Swaps the two 8-char halves of a normalized hash (legacy `swapHashHalves`).
#[must_use]
pub fn swap_hash_halves(raw: &str) -> String {
    let h = hash_hex(raw);
    if h.len() < 16 {
        return h;
    }
    format!("{}{}", &h[8..], &h[..8])
}

/// Source of uniform random numbers in `0.0..1.0` (legacy `Math.random`).
///
/// Methods that roll dice take `&mut impl RandomSource`, so tests inject deterministic
/// sequences while the engine uses [`SplitMix64`].
pub trait RandomSource {
    /// Next uniform value in `0.0..1.0`.
    fn next_f32(&mut self) -> f32;
}

/// Small, fast, seedable PRNG (`SplitMix64`) for procedural animation.
#[derive(Debug, Clone)]
pub struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    /// Creates a generator from `seed`.
    #[must_use]
    pub fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    /// Creates a generator seeded from the system clock.
    #[must_use]
    pub fn from_time() -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0x9e37_79b9_7f4a_7c15, |d| {
                d.as_secs() ^ u64::from(d.subsec_nanos())
            });
        Self::new(nanos)
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
}

impl RandomSource for SplitMix64 {
    fn next_f32(&mut self) -> f32 {
        // Top 24 bits → exact f32 mantissa in 0..1.
        #[expect(
            clippy::cast_precision_loss,
            reason = "a 24-bit integer is exactly representable in f32"
        )]
        let unit = (self.next_u64() >> 40) as f32 / (1u32 << 24) as f32;
        unit
    }
}

/// Index of a weighted random pick (legacy `weighted`).
///
/// Non-positive weights count as zero; when every weight is zero the pick is uniform.
/// Returns `None` for an empty slice.
pub fn weighted_index<T>(
    items: &[T],
    weight_of: impl Fn(&T) -> f32,
    rng: &mut impl RandomSource,
) -> Option<usize> {
    if items.is_empty() {
        return None;
    }
    let positive = |item: &T| {
        let w = weight_of(item);
        if w > 0.0 { w } else { 0.0 }
    };
    let sum: f32 = items.iter().map(positive).sum();
    // `positive` maps NaN to 0, so `sum` is never NaN here.
    if sum <= 0.0 {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss,
            reason = "uniform index into a small candidate list"
        )]
        let idx = (rng.next_f32() * items.len() as f32).floor() as usize;
        return Some(idx.min(items.len() - 1));
    }
    let mut r = rng.next_f32() * sum;
    for (i, item) in items.iter().enumerate() {
        r -= positive(item);
        if r <= 0.0 {
            return Some(i);
        }
    }
    Some(items.len() - 1)
}

/// Weighted random pick returning the item (see [`weighted_index`]).
pub fn weighted<'a, T>(
    items: &'a [T],
    weight_of: impl Fn(&T) -> f32,
    rng: &mut impl RandomSource,
) -> Option<&'a T> {
    weighted_index(items, weight_of, rng).map(|i| &items[i])
}

/// Uniform random value in `lo..hi` (legacy `a + Math.random() * (b - a)`).
pub fn random_range(lo: f32, hi: f32, rng: &mut impl RandomSource) -> f32 {
    lo + rng.next_f32() * (hi - lo)
}

/// Case-insensitive ASCII substring test without allocation.
#[must_use]
pub fn contains_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    let (h, n) = (haystack.as_bytes(), needle.as_bytes());
    if n.is_empty() {
        return true;
    }
    h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

// ---------------------------------------------------------------------------
// Spine seams
// ---------------------------------------------------------------------------

/// Optional per-entry overrides applied right after queueing an animation.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct EntryParams {
    /// Crossfade seconds from the previous entry.
    pub mix_duration: Option<f32>,
    /// Entry alpha.
    pub alpha: Option<f32>,
    /// Entry time scale.
    pub time_scale: Option<f32>,
}

impl EntryParams {
    /// Params that only set the crossfade duration.
    #[must_use]
    pub fn mix(mix_duration: f32) -> Self {
        Self {
            mix_duration: Some(mix_duration),
            ..Self::default()
        }
    }
}

/// Snapshot of a track's current entry (no allocation; `Copy`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TrackStatus {
    /// Current animation is `<empty>`.
    pub is_empty: bool,
    /// Current animation duration in seconds.
    pub duration: f32,
    /// Entry track time.
    pub track_time: f32,
    /// Entry mix time.
    pub mix_time: f32,
    /// Entry mix duration.
    pub mix_duration: f32,
    /// Entry is crossfading from a previous entry.
    pub mixing_from: bool,
    /// The entry being mixed from is live (non-empty, positive duration).
    pub mixing_from_live: bool,
}

impl TrackStatus {
    /// Legacy `isEntryLive`: non-`<empty>` animation with positive duration.
    #[must_use]
    pub fn is_live(&self) -> bool {
        !self.is_empty && self.duration > 0.0
    }

    /// Legacy `isTrackBusy`: entry or its mix-from entry is live.
    #[must_use]
    pub fn is_busy(&self) -> bool {
        self.is_live() || self.mixing_from_live
    }
}

/// Animation track queue (a Spine `AnimationState` + its skeleton data).
pub trait AnimationTracks {
    /// The skeleton data contains an animation named `name`.
    fn has_animation(&self, name: &str) -> bool;
    /// Replaces `track` with `name`; returns `false` when the animation does not exist.
    fn set_animation(
        &mut self,
        track: usize,
        name: &str,
        looping: bool,
        params: EntryParams,
    ) -> bool;
    /// Queues `name` after the current entry; returns `false` when it does not exist.
    fn add_animation(
        &mut self,
        track: usize,
        name: &str,
        looping: bool,
        delay: f32,
        params: EntryParams,
    ) -> bool;
    /// Fades `track` to the empty animation.
    fn set_empty_animation(&mut self, track: usize, mix_duration: f32);
    /// Queues an empty animation on `track`.
    fn add_empty_animation(&mut self, track: usize, mix_duration: f32, delay: f32);
    /// Status of the current entry on `track`.
    fn current(&self, track: usize) -> Option<TrackStatus>;
    /// Stops looping the current entry and ends it `delay` seconds from now.
    fn end_current_after(&mut self, track: usize, delay: f32);
    /// Sets the current entry's time scale and (optionally) track time.
    fn set_current_timing(&mut self, track: usize, time_scale: f32, track_time: Option<f32>);
}

/// Legacy `isTrackBusy(state, idx)`.
pub fn is_track_busy<T: AnimationTracks + ?Sized>(tracks: &T, track: usize) -> bool {
    tracks.current(track).is_some_and(|s| s.is_busy())
}

/// Legacy `pickAnim`: exact name, else `<name>_idle`, `<name>_active`, or the name stripped
/// of an `_idle`/`_active` suffix — whichever the skeleton has first.
pub fn pick_anim<'a, T: AnimationTracks + ?Sized>(
    tracks: &T,
    name: Option<&'a str>,
) -> Option<Cow<'a, str>> {
    let name = name.filter(|n| !n.is_empty())?;
    if tracks.has_animation(name) {
        return Some(Cow::Borrowed(name));
    }
    if !name.ends_with("_idle") {
        let candidate = format!("{name}_idle");
        if tracks.has_animation(&candidate) {
            return Some(Cow::Owned(candidate));
        }
    }
    if !name.ends_with("_active") {
        let candidate = format!("{name}_active");
        if tracks.has_animation(&candidate) {
            return Some(Cow::Owned(candidate));
        }
    }
    let stripped = name
        .strip_suffix("_idle")
        .or_else(|| name.strip_suffix("_active"))?;
    tracks
        .has_animation(stripped)
        .then_some(Cow::Borrowed(stripped))
}

/// Bone world positions and procedural offsets (a Spine `Skeleton`).
pub trait SkeletonBones {
    /// World position of bone `name`.
    fn bone_world(&self, name: &str) -> Option<Vec2>;
    /// Adds `(dx, dy)` to bone `name`'s local translation; `false` when missing.
    fn offset_bone(&mut self, name: &str, dx: f32, dy: f32) -> bool;
    /// Adds `degrees` to bone `name`'s local rotation; `false` when missing.
    fn rotate_bone(&mut self, name: &str, degrees: f32) -> bool;
}

fn is_empty_anim_name(name: &str) -> bool {
    name.get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("<empty>"))
}

fn apply_entry_params(entry: &mut rusty_spine::TrackEntry, params: EntryParams) {
    if let Some(mix) = params.mix_duration {
        entry.set_mix_duration(mix);
    }
    if let Some(alpha) = params.alpha {
        entry.set_alpha(alpha);
    }
    if let Some(scale) = params.time_scale {
        entry.set_timescale(scale);
    }
}

impl AnimationTracks for AnimationState {
    fn has_animation(&self, name: &str) -> bool {
        self.data().skeleton_data().find_animation(name).is_some()
    }

    fn set_animation(
        &mut self,
        track: usize,
        name: &str,
        looping: bool,
        params: EntryParams,
    ) -> bool {
        match self.set_animation_by_name(track, name, looping) {
            Ok(mut entry) => {
                apply_entry_params(&mut entry, params);
                true
            }
            Err(_) => false,
        }
    }

    fn add_animation(
        &mut self,
        track: usize,
        name: &str,
        looping: bool,
        delay: f32,
        params: EntryParams,
    ) -> bool {
        match self.add_animation_by_name(track, name, looping, delay) {
            Ok(mut entry) => {
                apply_entry_params(&mut entry, params);
                true
            }
            Err(_) => false,
        }
    }

    fn set_empty_animation(&mut self, track: usize, mix_duration: f32) {
        let _ = AnimationState::set_empty_animation(self, track, mix_duration);
    }

    fn add_empty_animation(&mut self, track: usize, mix_duration: f32, delay: f32) {
        let _ = AnimationState::add_empty_animation(self, track, mix_duration, delay);
    }

    fn current(&self, track: usize) -> Option<TrackStatus> {
        let entry = self.get_current(track)?;
        let animation = entry.animation();
        let (mixing_from, mixing_from_live) = entry.mixing_from().map_or((false, false), |from| {
            let anim = from.animation();
            (
                true,
                !is_empty_anim_name(anim.name()) && anim.duration() > 0.0,
            )
        });
        Some(TrackStatus {
            is_empty: is_empty_anim_name(animation.name()),
            duration: animation.duration(),
            track_time: entry.track_time(),
            mix_time: entry.mix_time(),
            mix_duration: entry.mix_duration(),
            mixing_from,
            mixing_from_live,
        })
    }

    fn end_current_after(&mut self, track: usize, delay: f32) {
        if let Some(mut entry) = self.track_at_index_mut(track) {
            entry.set_looping(false);
            let end = entry.track_time() + delay;
            entry.set_track_end(end);
        }
    }

    fn set_current_timing(&mut self, track: usize, time_scale: f32, track_time: Option<f32>) {
        if let Some(mut entry) = self.track_at_index_mut(track) {
            entry.set_timescale(time_scale);
            if let Some(t) = track_time {
                entry.set_track_time(t);
            }
        }
    }
}

impl SkeletonBones for Skeleton {
    fn bone_world(&self, name: &str) -> Option<Vec2> {
        self.find_bone(name)
            .map(|bone| Vec2::new(bone.world_x(), bone.world_y()))
    }

    fn offset_bone(&mut self, name: &str, dx: f32, dy: f32) -> bool {
        let Some(mut bone) = self.find_bone_mut(name) else {
            return false;
        };
        let (x, y) = (bone.x(), bone.y());
        bone.set_x(x + dx);
        bone.set_y(y + dy);
        true
    }

    fn rotate_bone(&mut self, name: &str, degrees: f32) -> bool {
        let Some(mut bone) = self.find_bone_mut(name) else {
            return false;
        };
        let rotation = bone.rotation();
        bone.set_rotation(rotation + degrees);
        true
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    //! Deterministic fakes for controller tests.

    use std::collections::{HashMap, HashSet};

    use glam::Vec2;

    use super::{AnimationTracks, EntryParams, RandomSource, SkeletonBones, TrackStatus};

    /// Cycles through a fixed list of random values.
    pub struct SeqRandom {
        values: Vec<f32>,
        next: usize,
    }

    impl SeqRandom {
        pub fn new(values: &[f32]) -> Self {
            Self {
                values: values.to_vec(),
                next: 0,
            }
        }

        pub fn constant(value: f32) -> Self {
            Self::new(&[value])
        }
    }

    impl RandomSource for SeqRandom {
        fn next_f32(&mut self) -> f32 {
            let v = self.values[self.next % self.values.len()];
            self.next += 1;
            v
        }
    }

    /// One recorded track operation.
    #[derive(Debug, Clone, PartialEq)]
    pub enum TrackOp {
        Set {
            track: usize,
            name: String,
            looping: bool,
            params: EntryParams,
        },
        Add {
            track: usize,
            name: String,
            looping: bool,
            delay: f32,
            params: EntryParams,
        },
        SetEmpty {
            track: usize,
            mix: f32,
        },
        AddEmpty {
            track: usize,
            mix: f32,
            delay: f32,
        },
        EndAfter {
            track: usize,
            delay: f32,
        },
        Timing {
            track: usize,
            time_scale: f32,
            track_time: Option<f32>,
        },
    }

    /// Records track operations against a fixed animation catalog.
    #[derive(Default)]
    pub struct FakeTracks {
        pub animations: HashSet<String>,
        pub ops: Vec<TrackOp>,
        pub status: HashMap<usize, TrackStatus>,
    }

    impl FakeTracks {
        pub fn with_animations(names: &[&str]) -> Self {
            Self {
                animations: names.iter().map(|n| (*n).to_owned()).collect(),
                ..Self::default()
            }
        }
    }

    impl AnimationTracks for FakeTracks {
        fn has_animation(&self, name: &str) -> bool {
            self.animations.contains(name)
        }

        fn set_animation(
            &mut self,
            track: usize,
            name: &str,
            looping: bool,
            params: EntryParams,
        ) -> bool {
            if !self.has_animation(name) {
                return false;
            }
            self.ops.push(TrackOp::Set {
                track,
                name: name.to_owned(),
                looping,
                params,
            });
            true
        }

        fn add_animation(
            &mut self,
            track: usize,
            name: &str,
            looping: bool,
            delay: f32,
            params: EntryParams,
        ) -> bool {
            if !self.has_animation(name) {
                return false;
            }
            self.ops.push(TrackOp::Add {
                track,
                name: name.to_owned(),
                looping,
                delay,
                params,
            });
            true
        }

        fn set_empty_animation(&mut self, track: usize, mix_duration: f32) {
            self.ops.push(TrackOp::SetEmpty {
                track,
                mix: mix_duration,
            });
        }

        fn add_empty_animation(&mut self, track: usize, mix_duration: f32, delay: f32) {
            self.ops.push(TrackOp::AddEmpty {
                track,
                mix: mix_duration,
                delay,
            });
        }

        fn current(&self, track: usize) -> Option<TrackStatus> {
            self.status.get(&track).copied()
        }

        fn end_current_after(&mut self, track: usize, delay: f32) {
            self.ops.push(TrackOp::EndAfter { track, delay });
        }

        fn set_current_timing(&mut self, track: usize, time_scale: f32, track_time: Option<f32>) {
            self.ops.push(TrackOp::Timing {
                track,
                time_scale,
                track_time,
            });
        }
    }

    /// Bone table with accumulated offsets/rotations.
    #[derive(Default)]
    pub struct FakeBones {
        pub world: HashMap<String, Vec2>,
        pub offsets: HashMap<String, Vec2>,
        pub rotations: HashMap<String, f32>,
    }

    impl FakeBones {
        pub fn with_bones(names: &[&str]) -> Self {
            let mut bones = Self::default();
            for name in names {
                bones.world.insert((*name).to_owned(), Vec2::ZERO);
                bones.offsets.insert((*name).to_owned(), Vec2::ZERO);
                bones.rotations.insert((*name).to_owned(), 0.0);
            }
            bones
        }
    }

    impl SkeletonBones for FakeBones {
        fn bone_world(&self, name: &str) -> Option<Vec2> {
            self.world.get(name).copied()
        }

        fn offset_bone(&mut self, name: &str, dx: f32, dy: f32) -> bool {
            match self.offsets.get_mut(name) {
                Some(offset) => {
                    *offset += Vec2::new(dx, dy);
                    true
                }
                None => false,
            }
        }

        fn rotate_bone(&mut self, name: &str, degrees: f32) -> bool {
            match self.rotations.get_mut(name) {
                Some(rotation) => {
                    *rotation += degrees;
                    true
                }
                None => false,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{FakeTracks, SeqRandom};
    use super::*;

    #[test]
    fn clamp_frame_dt_caps_long_frames_and_rejects_garbage() {
        assert_eq!(clamp_frame_dt(0.2), MAX_FRAME_DT);
        assert_eq!(clamp_frame_dt(0.016), 0.016);
        assert_eq!(clamp_frame_dt(f32::NAN), 0.0);
        assert_eq!(clamp_frame_dt(-1.0), 0.0);
    }

    #[test]
    fn exp_smoothing_composes_across_split_steps() {
        let whole = exp_smoothing(1.0 / 60.0, 0.12);
        let half = exp_smoothing(1.0 / 120.0, 0.12);
        let composed = 1.0 - (1.0 - half) * (1.0 - half);
        assert!((whole - composed).abs() < 1e-6, "{whole} vs {composed}");
    }

    // ---- util.test.ts: clamp ----

    #[test]
    fn clamp_passes_through_values_within_range() {
        assert_eq!(clamp(5.0, 0.0, 10.0), 5.0);
        assert_eq!(clamp(0.0, 0.0, 10.0), 0.0);
        assert_eq!(clamp(10.0, 0.0, 10.0), 10.0);
        assert_eq!(clamp(3.5, -1.0, 7.0), 3.5);
    }

    #[test]
    fn clamp_returns_lo_below_range() {
        assert_eq!(clamp(-3.0, 0.0, 10.0), 0.0);
        assert_eq!(clamp(-100.0, -5.0, 5.0), -5.0);
    }

    #[test]
    fn clamp_returns_hi_above_range() {
        assert_eq!(clamp(42.0, 0.0, 10.0), 10.0);
        assert_eq!(clamp(999.0, -5.0, 5.0), 5.0);
    }

    #[test]
    fn clamp_coerces_nan_to_lo() {
        assert_eq!(clamp(f32::NAN, 7.0, 20.0), 7.0);
        assert_eq!(clamp(f32::NAN, 2.0, 9.0), 2.0);
    }

    // ---- util.test.ts: lerp ----

    #[test]
    fn lerp_matches_legacy_points() {
        assert_eq!(lerp(2.0, 8.0, 0.0), 2.0);
        assert_eq!(lerp(2.0, 8.0, 1.0), 8.0);
        assert_eq!(lerp(2.0, 8.0, 0.5), 5.0);
        assert_eq!(lerp(2.0, 10.0, 0.25), 4.0);
    }

    // ---- util.test.ts: pad3 ----

    #[test]
    fn pad3_zero_pads_small_integers() {
        assert_eq!(pad3(0.0), "000");
        assert_eq!(pad3(5.0), "005");
        assert_eq!(pad3(42.0), "042");
        assert_eq!(pad3(100.0), "100");
        assert_eq!(pad3(999.0), "999");
    }

    #[test]
    fn pad3_floors_fractions() {
        assert_eq!(pad3(7.9), "007");
        assert_eq!(pad3(99.999), "099");
    }

    #[test]
    fn pad3_coerces_non_finite_to_zero() {
        assert_eq!(pad3(f64::NAN), "000");
        assert_eq!(pad3(f64::INFINITY), "000");
    }

    // ---- util.test.ts: hashHex / swapHashHalves ----

    #[test]
    fn hash_hex_returns_empty_for_blank_input() {
        assert_eq!(hash_hex(""), "");
        assert_eq!(hash_hex("   "), "");
        assert_eq!(hash_hex("xyz"), "");
    }

    #[test]
    fn hash_hex_passes_plain_hex_through() {
        assert_eq!(hash_hex("d57e54cde24854da"), "d57e54cde24854da");
    }

    #[test]
    fn hash_hex_converts_signed_halves() {
        assert_eq!(hash_hex("-2a81ab33-1db7ab26"), "d57e54cde24854da");
        assert_eq!(hash_hex("-2a81ab33e24854da"), "d57e54cde24854da");
    }

    #[test]
    fn hash_hex_strips_separators_and_lowercases() {
        assert_eq!(hash_hex("D5 7E 54 CD E2 48 54 DA"), "d57e54cde24854da");
        assert_eq!(hash_hex("d5:7e:54:cd:e2:48:54:da"), "d57e54cde24854da");
    }

    #[test]
    fn hash_hex_left_pads_short_hex() {
        assert_eq!(hash_hex("abc"), "0000000000000abc");
        assert_eq!(hash_hex("ff"), "00000000000000ff");
    }

    #[test]
    fn swap_hash_halves_swaps_normalized_halves() {
        assert_eq!(swap_hash_halves("d57e54cde24854da"), "e24854dad57e54cd");
        assert_eq!(swap_hash_halves("-2a81ab33-1db7ab26"), "e24854dad57e54cd");
        assert_eq!(
            swap_hash_halves("D5 7E 54 CD E2 48 54 DA"),
            "e24854dad57e54cd"
        );
        assert_eq!(swap_hash_halves(""), "");
    }

    // ---- util.test.ts: weighted ----

    #[test]
    fn weighted_returns_none_for_empty_slice() {
        let items: [f32; 0] = [];
        assert_eq!(
            weighted_index(&items, |w| *w, &mut SeqRandom::constant(0.5)),
            None
        );
    }

    #[test]
    fn weighted_returns_single_item() {
        assert_eq!(
            weighted_index(&[0.0], |w| *w, &mut SeqRandom::constant(0.9)),
            Some(0)
        );
    }

    #[test]
    fn weighted_falls_back_to_uniform_when_all_weights_zero() {
        let items = [0.0, 0.0, 0.0];
        assert_eq!(
            weighted_index(&items, |w| *w, &mut SeqRandom::constant(0.5)),
            Some(1)
        );
        assert_eq!(
            weighted_index(&items, |w| *w, &mut SeqRandom::constant(0.0)),
            Some(0)
        );
    }

    #[test]
    fn weighted_respects_equal_weights_deterministically() {
        let items = ["a", "b", "c"];
        let pick = |r| weighted_index(&items, |_| 1.0, &mut SeqRandom::constant(r));
        assert_eq!(pick(0.1), Some(0));
        assert_eq!(pick(0.5), Some(1));
        assert_eq!(pick(0.9), Some(2));
    }

    #[test]
    fn weighted_uses_item_weights() {
        let items = [0.0, 5.0, 0.0];
        assert_eq!(
            weighted_index(&items, |w| *w, &mut SeqRandom::constant(0.5)),
            Some(1)
        );
    }

    #[test]
    fn weighted_treats_negative_weights_as_zero() {
        let items = [-5.0, 3.0];
        assert_eq!(
            weighted_index(&items, |w| *w, &mut SeqRandom::constant(0.5)),
            Some(1)
        );
    }

    #[test]
    fn split_mix_stays_in_unit_range() {
        let mut rng = SplitMix64::new(7);
        for _ in 0..1000 {
            let v = rng.next_f32();
            assert!((0.0..1.0).contains(&v), "out of range: {v}");
        }
    }

    // ---- motion.ts: pickAnim ----

    #[test]
    fn pick_anim_resolves_suffix_variants() {
        let tracks = FakeTracks::with_animations(&["a", "b_idle", "c_active", "d"]);
        assert_eq!(pick_anim(&tracks, Some("a")).as_deref(), Some("a"));
        assert_eq!(pick_anim(&tracks, Some("b")).as_deref(), Some("b_idle"));
        assert_eq!(pick_anim(&tracks, Some("c")).as_deref(), Some("c_active"));
        assert_eq!(pick_anim(&tracks, Some("d_idle")).as_deref(), Some("d"));
        assert_eq!(pick_anim(&tracks, Some("missing")), None);
        assert_eq!(pick_anim(&tracks, None), None);
        assert_eq!(pick_anim(&tracks, Some("")), None);
    }

    #[test]
    fn track_status_busy_tracks_live_or_mixing_from_live() {
        let live = TrackStatus {
            duration: 1.0,
            ..TrackStatus::default()
        };
        let empty = TrackStatus {
            is_empty: true,
            ..TrackStatus::default()
        };
        let fading = TrackStatus {
            is_empty: true,
            mixing_from_live: true,
            ..TrackStatus::default()
        };
        assert!(live.is_busy());
        assert!(!empty.is_busy());
        assert!(fading.is_busy());
    }

    #[test]
    fn empty_anim_name_detection_is_case_insensitive() {
        assert!(is_empty_anim_name("<empty>"));
        assert!(is_empty_anim_name("<EMPTY>"));
        assert!(!is_empty_anim_name("idle"));
    }

    #[test]
    fn contains_ignore_ascii_case_matches_mixed_case() {
        assert!(contains_ignore_ascii_case("arm_L_IK", "_ik"));
        assert!(contains_ignore_ascii_case("Control_aim", "control_"));
        assert!(!contains_ignore_ascii_case("bone", "roll_"));
    }
}
