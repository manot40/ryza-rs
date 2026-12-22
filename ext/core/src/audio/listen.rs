//! Voice listening for the talk view's `VoiceToggle`: one capture thread whose
//! utterances are transcribed by the configured Whisper-compatible endpoint
//! and fanned out to `RyzaAudio.onTranscript` subscribers.
//!
//! `cpal::Stream` is not `Send`, and on Windows WASAPI its `Drop` accesses
//! `cpal`'s `COM_INITIALIZED` `thread_local!`. Hosting the stream on a
//! dedicated thread's stack (rather than `nsh-engine`'s TLS) prevents the
//! TLS-destruction-order panic (`0xc0000409`) when the engine thread exits.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

use nsh_core::prelude::*;
use tokio::sync::mpsc;

use super::capture::{open_mic, run_capture};
use super::stt::SttClient;
use crate::state::config::Settings;

/// The capture thread, which runs until its flag clears.
struct Capture {
    running: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

static CAPTURE: Mutex<Option<Capture>> = Mutex::new(None);

fn lock_capture() -> MutexGuard<'static, Option<Capture>> {
    CAPTURE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Live transcript subscribers: `(id, sender)`.
type Subscribers = Vec<(u64, mpsc::UnboundedSender<String>)>;

static SUBSCRIBERS: Mutex<Subscribers> = Mutex::new(Vec::new());
static NEXT_SUBSCRIBER_ID: AtomicU64 = AtomicU64::new(1);

fn lock_subscribers() -> MutexGuard<'static, Subscribers> {
    SUBSCRIBERS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Sends `text` to every transcript subscriber, dropping closed ones.
fn broadcast_transcript(text: &str) {
    lock_subscribers().retain(|(_, tx)| tx.send(text.to_owned()).is_ok());
}

/// Why listening could not start.
#[derive(Debug, thiserror::Error)]
pub enum ListenError {
    /// No speech-to-text endpoint is configured.
    #[error("no-stt")]
    NoStt,
    /// Microphone permission was denied.
    #[error("mic-denied")]
    PermissionDenied,
    /// No input device or stream could be opened.
    #[error("mic-unavailable: {0}")]
    Device(String),
}

/// Starts listening with the STT endpoint of `settings`. A no-op when
/// already listening.
///
/// # Errors
///
/// [`ListenError::NoStt`] without an STT endpoint,
/// [`ListenError::PermissionDenied`] when the microphone is refused, and
/// [`ListenError::Device`] when no input stream opens.
pub fn start_listening(settings: &Settings) -> Result<(), ListenError> {
    if is_listening() {
        return Ok(());
    }
    let client = SttClient::from_settings(settings)
        .map_err(|error| ListenError::Device(error.to_string()))?
        .ok_or(ListenError::NoStt)?;
    let runtime = crate::ai::llm::shared_runtime()
        .ok_or_else(|| ListenError::Device("runtime unavailable".to_owned()))?;
    let transcribe = move |samples: Vec<f32>| {
        let client = client.clone();
        runtime.spawn(async move {
            match client.transcribe(&samples).await {
                Ok(text) if !text.is_empty() => broadcast_transcript(&text),
                Ok(_) => {}
                Err(error) => tracing::warn!(%error, "speech-to-text failed"),
            }
        });
    };
    let running = Arc::new(AtomicBool::new(true));
    let thread_running = Arc::clone(&running);
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(1);
    let thread = std::thread::Builder::new()
        .name("ryza-mic-capture".to_owned())
        .spawn(move || match open_mic(&thread_running) {
            Ok((stream, samples, rate)) => {
                let _ = ready_tx.send(Ok(()));
                let voice_speaking = super::voice_speaking();
                run_capture(samples, rate, &voice_speaking, &thread_running, transcribe);
                drop(stream);
            }
            Err(error) => {
                let _ = ready_tx.send(Err(error));
            }
        })
        .map_err(|error| ListenError::Device(format!("capture thread spawn failed: {error}")))?;
    ready_rx
        .recv()
        .map_err(|_| ListenError::Device("capture thread exited early".to_owned()))??;
    *lock_capture() = Some(Capture { running, thread });
    Ok(())
}

/// Stops listening (a no-op when idle).
pub fn stop_listening() {
    let capture = lock_capture().take();
    if let Some(Capture { running, thread }) = capture {
        running.store(false, Ordering::Release);
        let _ = thread.join();
    }
}

/// Whether the microphone is open.
#[must_use]
pub fn is_listening() -> bool {
    lock_capture()
        .as_ref()
        .is_some_and(|capture| capture.running.load(Ordering::Acquire))
}

/// Subscribes `cb` to transcripts; the returned [`Stop`] unsubscribes.
pub fn on_transcript(cb: Callback<String>) -> Stop {
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let id = NEXT_SUBSCRIBER_ID.fetch_add(1, Ordering::Relaxed);
    lock_subscribers().push((id, tx));
    // As `RyzaAi::on_stream`: the engine-thread forwarder must outlive the
    // subscription, so its handle lives in the `Stop` closure.
    let forwarder = spawn(async move {
        while let Some(text) = rx.recv().await {
            cb.post(text);
        }
    });
    Stop::new(move || {
        lock_subscribers().retain(|(existing, _)| *existing != id);
        forwarder.cancel();
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_listening_without_stt_is_rejected_before_touching_the_mic() {
        let settings = Settings::default();
        assert!(matches!(
            start_listening(&settings),
            Err(ListenError::NoStt)
        ));
        assert!(!is_listening());
    }

    #[test]
    fn transcripts_reach_only_live_subscribers() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        lock_subscribers().push((u64::MAX, tx));
        broadcast_transcript("hello");
        assert_eq!(rx.try_recv().ok().as_deref(), Some("hello"));
        drop(rx);
        broadcast_transcript("again");
        assert!(
            lock_subscribers().iter().all(|(id, _)| *id != u64::MAX),
            "closed subscriber is pruned"
        );
    }
}
