//! Cross-platform 4-bus audio mixer, decoder, voice player, mic capture,
//! route/stage/SFX asset path resolution, and the `RyzaAudio` NSH module.

pub mod capture;
pub mod decoder;
pub mod listen;
pub mod mixer;
pub mod voice_player;

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};

use nsh_core::prelude::*;
use shared::{LipSyncBus, TimeOfDay};

use self::capture::MicLevelMeter;

/// Ambient volume duck multiplier applied while on the world-map route
/// (matching `legacy/src/lib/audio/sound.ts`).
pub const WORLD_AMBIENT_DUCK: f32 = 0.35;

/// High-level screen route driving BGM selection (`legacy/src/lib/audio/sound.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AudioRoute {
    /// Title / landing screen (`bgm_opening.m4a`).
    Title,
    /// Active talk view (no BGM, ambient loop only).
    Talk,
    /// World map (`bgm_world_map.m4a`, ambient ducked to [`WORLD_AMBIENT_DUCK`]).
    World,
    /// Intro prologue (`bgm_opening.m4a`).
    Prologue,
}

/// Resolves the relative `AssetStore` BGM path for `route` (`None` on `Talk`).
#[must_use]
pub fn bgm_asset_path(route: AudioRoute) -> Option<&'static str> {
    match route {
        AudioRoute::Title | AudioRoute::Prologue => Some("audio/bgm/bgm_opening.m4a"),
        AudioRoute::World => Some("audio/bgm/bgm_world_map.m4a"),
        AudioRoute::Talk => None,
    }
}

/// Resolves the ambient loop `AssetStore` path for `stage_id` and `tod`
/// (`audio/ambient/amb_{nnn}_{day|night}.m4a`), or `None` if `stage_id` lacks
/// a numeric index.
#[must_use]
pub fn ambient_asset_path(stage_id: &str, tod: TimeOfDay) -> Option<String> {
    let digits = stage_id
        .split('_')
        .rfind(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))?;
    let num: u32 = digits.parse().ok()?;
    let bucket = match tod {
        TimeOfDay::Ngt => "night",
        TimeOfDay::Mor | TimeOfDay::Aft | TimeOfDay::Eve => "day",
    };
    Some(format!("audio/ambient/amb_{num:03}_{bucket}.m4a"))
}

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

/// Shared lock-free lip-sync bus driven strictly by the Voice bus.
#[must_use]
pub fn shared_lip_sync_bus() -> Arc<LipSyncBus> {
    // Wraps `LipSyncBus::global()` so the avatar stage (which depends on `shared`, not
    // `core`) reads the same cells the Voice bus writes.
    static BUS: OnceLock<Arc<LipSyncBus>> = OnceLock::new();
    Arc::clone(BUS.get_or_init(|| Arc::new(LipSyncBus::global().clone())))
}

/// Shared lock-free Voice-bus speaking flag read by mic echo suppression.
#[must_use]
pub fn shared_voice_speaking() -> Arc<AtomicBool> {
    static SPEAKING: OnceLock<Arc<AtomicBool>> = OnceLock::new();
    Arc::clone(SPEAKING.get_or_init(|| Arc::new(AtomicBool::new(false))))
}

/// Shared lock-free microphone RMS meter bridged to NSH `AnimatedRef`.
#[must_use]
pub fn shared_mic_meter() -> &'static MicLevelMeter {
    static METER: OnceLock<MicLevelMeter> = OnceLock::new();
    METER.get_or_init(MicLevelMeter::new)
}

/// Set by [`HeadlessAudio`] when the headless driver (`nsh test`) runs the
/// app: the mixer then never opens an output device (a real `cpal` stream
/// owned by the engine thread outlives the test's thread-local teardown).
static HEADLESS: AtomicBool = AtomicBool::new(false);
static SFX_REQUESTS: AtomicU32 = AtomicU32::new(0);
static VOICE_REQUESTS: AtomicU32 = AtomicU32::new(0);

/// True while the headless driver runs the app (no audio device is opened).
#[must_use]
pub fn headless() -> bool {
    HEADLESS.load(Ordering::Relaxed)
}

/// Counts a celebration-sound request (`sfx` or `voice`) for the headless fake.
pub(crate) fn note_request(voice: bool) {
    let counter = if voice {
        &VOICE_REQUESTS
    } else {
        &SFX_REQUESTS
    };
    counter.fetch_add(1, Ordering::Relaxed);
}

/// The `ryza-audio` fake for headless runs: disables the output device and
/// answers `counts` with the celebration sounds requested since install
/// (`{"sfx": n, "voice": n}`).
#[derive(Debug, Default)]
pub struct HeadlessAudio;

impl nsh_core::fake::Fake for HeadlessAudio {
    fn install(&self) {
        HEADLESS.store(true, Ordering::Relaxed);
        SFX_REQUESTS.store(0, Ordering::Relaxed);
        VOICE_REQUESTS.store(0, Ordering::Relaxed);
    }

    fn call(&self, method: &str, _args: &[serde_json::Value]) -> Result<serde_json::Value, String> {
        match method {
            "counts" => Ok(serde_json::json!({
                "sfx": SFX_REQUESTS.load(Ordering::Relaxed),
                "voice": VOICE_REQUESTS.load(Ordering::Relaxed),
            })),
            other => Err(format!("ryza-audio has no fake method {other:?}")),
        }
    }
}

/// The `RyzaAudio` NSH module: zero-JS-turn mic meter binding and lock-free
/// Voice/lip-sync status reads.
#[module]
pub struct RyzaAudio;

#[module]
impl RyzaAudio {
    /// Binds a TSX `AnimatedValue` (`AnimatedRef`) to the 60 Hz microphone
    /// RMS meter on the NSH engine thread, returning a [`Stop`] handle.
    pub fn bind_mic_level(target: AnimatedRef, _cx: &mut ModuleCx) -> Stop {
        shared_mic_meter().bind(target)
    }

    /// Instantaneous normalized microphone input level (`0.0..=1.0`).
    pub fn mic_level() -> f32 {
        shared_mic_meter().rms()
    }

    /// Whether the Voice bus is currently playing speech (used by echo gating).
    pub fn is_voice_speaking() -> bool {
        shared_voice_speaking().load(Ordering::Relaxed)
    }

    /// Instantaneous Voice-bus lip-sync level (`0.0..=1.0`).
    pub fn lip_sync_level() -> f32 {
        shared_lip_sync_bus().effective_rms()
    }

    /// Opens the microphone (asking for permission on first use) and starts transcribing utterances with the configured speech-to-text endpoint; transcripts arrive on `RyzaAudio.onTranscript`. A no-op while already listening.
    ///
    /// # Errors
    ///
    /// Rejects with `no-stt` when no speech-to-text endpoint is configured,
    /// `mic-denied` when microphone access is refused, or
    /// `mic-unavailable: ...` when no input device can be opened.
    pub fn start_listening(_cx: &mut ModuleCx) -> Result<(), String> {
        crate::nsh_exports::ensure_initialized();
        let settings = global::<crate::state::config::Settings>().with(Clone::clone);
        listen::start_listening(&settings).map_err(|error| error.to_string())
    }

    /// Closes the microphone (a no-op while idle).
    pub fn stop_listening() {
        listen::stop_listening();
    }

    /// Whether the microphone is open.
    #[must_use]
    pub fn is_listening() -> bool {
        listen::is_listening()
    }

    /// Subscribes to speech-to-text transcripts of the player's utterances. Returns a function that stops listening for them; it also runs when the subscribing component unmounts.
    pub fn on_transcript(#[args(text)] cb: Callback<String>, _cx: &mut ModuleCx) -> Stop {
        listen::on_transcript(cb)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headless_audio_fake_disables_output_and_counts_celebration_requests() {
        use nsh_core::fake::Fake as _;
        let fake = HeadlessAudio;
        fake.install();
        assert!(headless(), "install switches to the headless driver");
        note_request(false);
        note_request(false);
        note_request(true);
        let counts = fake.call("counts", &[]).expect("counts");
        assert_eq!(counts, serde_json::json!({"sfx": 2, "voice": 1}));
        assert!(fake.call("bogus", &[]).is_err());
    }

    #[test]
    fn route_bgm_and_sfx_paths_match_legacy_sound_catalog() {
        assert_eq!(
            bgm_asset_path(AudioRoute::Title),
            Some("audio/bgm/bgm_opening.m4a")
        );
        assert_eq!(
            bgm_asset_path(AudioRoute::Prologue),
            Some("audio/bgm/bgm_opening.m4a")
        );
        assert_eq!(
            bgm_asset_path(AudioRoute::World),
            Some("audio/bgm/bgm_world_map.m4a")
        );
        assert_eq!(bgm_asset_path(AudioRoute::Talk), None);

        assert_eq!(
            sfx_asset_path("quest_clear"),
            Some("audio/se/se_quest_clear.m4a")
        );
        assert_eq!(
            sfx_asset_path("skin_change"),
            Some("audio/se/se_skin_change.m4a")
        );
        assert_eq!(
            sfx_asset_path("touch_start"),
            Some("audio/se/se_touch_start.m4a")
        );
        assert_eq!(sfx_asset_path("unknown"), None);
    }

    #[test]
    fn ambient_asset_path_maps_stage_and_day_night_buckets() {
        assert_eq!(
            ambient_asset_path("stage_01_001_01", TimeOfDay::Aft).as_deref(),
            Some("audio/ambient/amb_001_day.m4a")
        );
        assert_eq!(
            ambient_asset_path("stage_01_001_01", TimeOfDay::Ngt).as_deref(),
            Some("audio/ambient/amb_001_night.m4a")
        );
        assert_eq!(ambient_asset_path("invalid", TimeOfDay::Mor), None);
    }

    #[test]
    fn mic_capture_new_writes_into_shared_ryza_audio_meter() {
        let capture = capture::MicCapture::new(shared_voice_speaking());
        capture.meter().set_rms(0.42);
        assert!((RyzaAudio::mic_level() - 0.42).abs() < 1e-6);
        capture.meter().set_rms(0.0);
    }
}
