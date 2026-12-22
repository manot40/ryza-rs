//! Which clips play: route BGM, stage ambience and UI sound effects
//! (`legacy/src/lib/audio/sound.ts`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use shared::TimeOfDay;

use super::mixer::{LoopBus, MixerControl, mixer_control};

/// Ambient volume multiplier while the world map is open.
const WORLD_AMBIENT_DUCK: f32 = 0.35;

/// Number of ambience recordings (`amb_001` ..= `amb_047`).
const AMBIENT_CLIPS: usize = 47;

/// Resolves a named UI SFX clip (`quest_clear`, `skin_change`, `touch_start`)
/// to its `AssetStore` relative path.
#[must_use]
pub fn sfx_asset_path(name: &str) -> Option<&'static str> {
    match name.trim().to_ascii_lowercase().as_str() {
        "quest_clear" => Some("audio/se/se_quest_clear.m4a"),
        "skin_change" => Some("audio/se/se_skin_change.m4a"),
        "touch_start" => Some("audio/se/se_touch_start.m4a"),
        _ => None,
    }
}

/// BGM path for a TSX route; `None` on the talk view, which only has ambience.
fn bgm_path(route: &str) -> Option<&'static str> {
    match route {
        "title" | "prologue" => Some("audio/bgm/bgm_opening.m4a"),
        "world" => Some("audio/bgm/bgm_world_map.m4a"),
        _ => None,
    }
}

/// Ambience clips for `stage`, best first: the recording numbered like the
/// stage's background scene in the sorted scene list, at night for `Eve` and
/// `Ngt`, then its day version (18 clips have no night recording).
///
/// `backgrounds` is `_index/stage_background_map.json` (stage id → scene id).
fn ambient_paths(
    backgrounds: &BTreeMap<String, String>,
    stage: &str,
    tod: TimeOfDay,
) -> Vec<String> {
    let scenes: BTreeSet<&String> = backgrounds.values().collect();
    let Some(index) = backgrounds
        .get(stage)
        .and_then(|scene| scenes.iter().position(|known| *known == scene))
    else {
        return Vec::new();
    };
    let clip = |band| {
        format!(
            "audio/ambient/amb_{:03}_{band}.m4a",
            index % AMBIENT_CLIPS + 1
        )
    };
    match tod {
        TimeOfDay::Eve | TimeOfDay::Ngt => vec![clip("night"), clip("day")],
        TimeOfDay::Mor | TimeOfDay::Aft => vec![clip("day")],
    }
}

/// The bundled stage → background scene map, read once (empty when missing).
fn stage_backgrounds() -> &'static BTreeMap<String, String> {
    static MAP: OnceLock<BTreeMap<String, String>> = OnceLock::new();
    MAP.get_or_init(|| {
        shared::default_asset_store()
            .read("_index/stage_background_map.json")
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    })
}

/// The clip a loop bus was last asked to play.
#[derive(Default)]
struct Track {
    path: Option<String>,
    /// Bumped per switch, so a slow decode never replaces a newer choice.
    generation: u64,
}

#[derive(Default)]
struct Playing {
    bgm: Track,
    ambient: Track,
    ducked: bool,
}

impl Playing {
    fn track(&mut self, bus: LoopBus) -> &mut Track {
        match bus {
            LoopBus::Bgm => &mut self.bgm,
            LoopBus::Ambient => &mut self.ambient,
        }
    }
}

static PLAYING: Mutex<Option<Playing>> = Mutex::new(None);

fn lock_playing() -> MutexGuard<'static, Option<Playing>> {
    PLAYING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Forgets what plays, so the next sync starts every track again (the output
/// device was reopened).
pub(super) fn forget_playing() {
    *lock_playing() = None;
}

/// Plays the looping BGM and ambience of `route`, `stage` and `tod`; a no-op
/// for tracks that already play.
pub(super) fn sync_scene_audio(route: &str, stage: &str, tod: TimeOfDay) {
    let Some(control) = mixer_control() else {
        return;
    };
    let ambient = if matches!(route, "title" | "prologue") {
        None
    } else {
        let store = shared::default_asset_store();
        ambient_paths(stage_backgrounds(), stage, tod)
            .into_iter()
            .find(|path| store.exists(path))
    };
    let ducked = route == "world";
    {
        let mut playing = lock_playing();
        let playing = playing.get_or_insert_default();
        if playing.ducked != ducked {
            playing.ducked = ducked;
            let duck = if ducked { WORLD_AMBIENT_DUCK } else { 1.0 };
            let _ = control.set_ambient_duck(duck);
        }
    }
    let bgm = bgm_path(route).map(str::to_owned);
    switch_loop(&control, LoopBus::Bgm, bgm);
    switch_loop(&control, LoopBus::Ambient, ambient);
}

/// Crossfades `bus` to `path`, decoding it off the engine thread. A clip that
/// does not decode fades the old one out.
fn switch_loop(control: &Arc<MixerControl>, bus: LoopBus, path: Option<String>) {
    let generation = {
        let mut playing = lock_playing();
        let track = playing.get_or_insert_default().track(bus);
        if track.path == path {
            return;
        }
        track.path.clone_from(&path);
        track.generation += 1;
        if path.is_none() {
            let _ = control.play_loop(bus, None);
        }
        track.generation
    };
    let (Some(path), Some(runtime)) = (path, crate::ai::llm::shared_runtime()) else {
        return;
    };
    let control = Arc::clone(control);
    runtime.spawn_blocking(move || {
        let clip = control
            .load_clip(shared::default_asset_store().as_ref(), &path)
            .inspect_err(|error| tracing::warn!(%error, %path, "loop failed to decode"))
            .ok();
        // Held while queueing: a newer switch must not slip in between.
        let mut playing = lock_playing();
        let current = playing
            .as_mut()
            .is_some_and(|playing| playing.track(bus).generation == generation);
        if current {
            let _ = control.play_loop(bus, clip);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn backgrounds(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(stage, scene)| ((*stage).to_owned(), (*scene).to_owned()))
            .collect()
    }

    #[test]
    fn ambience_follows_the_stages_background_scene() {
        let map = backgrounds(&[
            ("stage_01_001_01", "stage_01_001_01"),
            ("stage_01_003_01", "stage_01_003_03"),
            ("stage_01_003_03", "stage_01_003_03"),
        ]);
        let day = |stage| ambient_paths(&map, stage, TimeOfDay::Mor);
        assert_eq!(day("stage_01_001_01"), ["audio/ambient/amb_001_day.m4a"]);
        assert_eq!(day("stage_01_003_03"), ["audio/ambient/amb_002_day.m4a"]);
        assert_eq!(
            day("stage_01_003_01"),
            day("stage_01_003_03"),
            "stages sharing a background sound alike"
        );
        assert!(day("stage_99_999_01").is_empty());
    }

    #[test]
    fn evening_and_night_prefer_the_night_recording_then_the_day_one() {
        let map = backgrounds(&[("s", "s")]);
        for tod in [TimeOfDay::Eve, TimeOfDay::Ngt] {
            assert_eq!(
                ambient_paths(&map, "s", tod),
                [
                    "audio/ambient/amb_001_night.m4a",
                    "audio/ambient/amb_001_day.m4a"
                ]
            );
        }
    }

    #[test]
    #[ignore = "requires local .assets/"]
    fn every_bundled_stage_but_one_has_ambience_day_and_night() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../.assets");
        let json = std::fs::read(format!("{root}/_index/stage_background_map.json")).expect("map");
        let map: BTreeMap<String, String> = serde_json::from_slice(&json).expect("json");
        for tod in [TimeOfDay::Mor, TimeOfDay::Ngt] {
            let silent: Vec<&String> = map
                .keys()
                .filter(|stage| {
                    !ambient_paths(&map, stage, tod)
                        .iter()
                        .any(|path| std::path::Path::new(root).join(path).exists())
                })
                .collect();
            assert_eq!(silent, ["stage_01_014_01"], "amb_023 was never bundled");
        }
    }
}
