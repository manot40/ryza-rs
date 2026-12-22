//! Cross-platform audio: the 4-bus mixer and its decoder, scene loops, mic
//! capture with speech-to-text, and the `RyzaAudio` NSH module.

pub mod capture;
pub mod decoder;
pub mod listen;
pub mod mixer;
pub mod scene;
pub mod stt;

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, LazyLock};

use nsh_core::prelude::*;
use shared::TimeOfDay;

/// Lock-free Voice-bus speaking flag: the mixer writes it, the mic's echo
/// gate reads it.
pub(crate) fn voice_speaking() -> Arc<AtomicBool> {
    static SPEAKING: LazyLock<Arc<AtomicBool>> = LazyLock::new(Arc::default);
    Arc::clone(&SPEAKING)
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

/// The microphone (level meter, listening, transcripts) and the scene's looping audio.
#[module]
pub struct RyzaAudio;

#[module]
impl RyzaAudio {
    /// Binds a TSX `AnimatedValue` (`AnimatedRef`) to the 60 Hz microphone
    /// RMS meter on the NSH engine thread, returning a [`Stop`] handle.
    pub fn bind_mic_level(target: AnimatedRef, _cx: &mut ModuleCx) -> Stop {
        capture::bind_mic_level(target)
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
        global::<crate::state::config::Settings>()
            .with(listen::start_listening)
            .map_err(|error| error.to_string())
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

    /// Synchronizes looping BGM, stage ambient audio and world-map ambient ducking for the active route, stage and time of day. No-op when tracks are unchanged or in headless test mode.
    pub fn sync_scene_audio(route: String, stage_id: String, tod: String, _cx: &mut ModuleCx) {
        crate::nsh_exports::ensure_initialized();
        scene::sync_scene_audio(&route, &stage_id, TimeOfDay::parse(&tod));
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
}
