//! Cross-platform 4-bus audio mixer, decoder, voice player, mic capture,
//! and the `RyzaAudio` NSH module.

pub mod capture;
pub mod decoder;
pub mod mixer;
pub mod voice_player;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use nsh_core::prelude::*;
use shared::LipSyncBus;

use self::capture::MicLevelMeter;

/// Shared lock-free lip-sync bus driven strictly by the Voice bus.
#[must_use]
pub fn shared_lip_sync_bus() -> Arc<LipSyncBus> {
    static BUS: OnceLock<Arc<LipSyncBus>> = OnceLock::new();
    Arc::clone(BUS.get_or_init(|| Arc::new(LipSyncBus::new())))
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
}
