//! Voice listening for the talk view's `VoiceToggle`: one dedicated-thread
//! [`MicCapture`] whose utterances are transcribed by the configured
//! Whisper-compatible endpoint and fanned out to `RyzaAudio.onTranscript`
//! subscribers.
//!
//! `cpal::Stream` is not `Send`, and on Windows WASAPI its `Drop` accesses
//! `cpal`'s `COM_INITIALIZED` `thread_local!`. Hosting `MicCapture` on a
//! dedicated thread's stack (rather than `nsh-engine`'s TLS) prevents the
//! TLS-destruction-order panic (`0xc0000409`) when the engine thread exits.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nsh_core::prelude::*;
use tokio::sync::mpsc;

use super::capture::{CaptureError, MicCapture, SttClient, SttEndpoint};
use super::shared_voice_speaking;
use crate::state::config::{Settings, SttConfig};

/// STT upload timeout.
const STT_TIMEOUT: Duration = Duration::from_secs(60);

struct CaptureHandle {
    running: Arc<AtomicBool>,
    stop_tx: Option<std::sync::mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl CaptureHandle {
    fn stop(&mut self) {
        self.running.store(false, Ordering::Release);
        self.stop_tx.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

static CAPTURE: Mutex<Option<CaptureHandle>> = Mutex::new(None);

fn lock_capture() -> std::sync::MutexGuard<'static, Option<CaptureHandle>> {
    match CAPTURE.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Live transcript subscribers: `(id, sender)`.
static SUBSCRIBERS: Mutex<Vec<(u64, mpsc::UnboundedSender<String>)>> = Mutex::new(Vec::new());
static NEXT_SUBSCRIBER_ID: AtomicU64 = AtomicU64::new(1);

fn lock_subscribers() -> std::sync::MutexGuard<'static, Vec<(u64, mpsc::UnboundedSender<String>)>> {
    match SUBSCRIBERS.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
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

impl From<CaptureError> for ListenError {
    fn from(error: CaptureError) -> Self {
        match error {
            CaptureError::PermissionDenied => Self::PermissionDenied,
            other => Self::Device(other.to_string()),
        }
    }
}

/// Owned STT endpoint captured when listening starts.
#[derive(Debug, Clone)]
struct OwnedEndpoint {
    base_url: String,
    api_key: String,
    model: String,
    language: String,
}

impl OwnedEndpoint {
    fn from_settings(stt: &SttConfig, settings: &Settings) -> Option<Self> {
        let base_url = stt.base_url.trim();
        if base_url.is_empty() {
            return None;
        }
        let lang = settings.voice.lang.trim();
        let language = if lang.is_empty() || lang.eq_ignore_ascii_case("auto") {
            String::new()
        } else {
            // Whisper takes ISO-639-1 codes; `zh-tw`/`pt-br` keep their base.
            lang.split('-').next().unwrap_or_default().to_owned()
        };
        Some(Self {
            base_url: base_url.to_owned(),
            api_key: stt.api_key.trim().to_owned(),
            model: stt.model.trim().to_owned(),
            language,
        })
    }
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
    let endpoint =
        OwnedEndpoint::from_settings(&settings.stt, settings).ok_or(ListenError::NoStt)?;
    let runtime = crate::ai::llm::shared_runtime()
        .ok_or_else(|| ListenError::Device("runtime unavailable".to_owned()))?;
    let client = SttClient::new(STT_TIMEOUT).map_err(ListenError::from)?;
    let handle = runtime.handle().clone();
    let running = Arc::new(AtomicBool::new(false));
    let thread_running = Arc::clone(&running);
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<(), ListenError>>(1);
    let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
    let thread = std::thread::Builder::new()
        .name("ryza-audio-capture".to_owned())
        .spawn(move || {
            // The capture worker hands each finished utterance over as a 16 kHz mono WAV.
            let mut capture =
                MicCapture::new(shared_voice_speaking()).with_utterance_sink(move |wav| {
                    let client = client.clone();
                    let endpoint = endpoint.clone();
                    handle.spawn(async move {
                        let request = SttEndpoint {
                            base_url: &endpoint.base_url,
                            api_key: &endpoint.api_key,
                            model: &endpoint.model,
                            language: Some(endpoint.language.as_str()),
                        };
                        match client.transcribe(&request, &wav).await {
                            Ok(text) if !text.trim().is_empty() => {
                                broadcast_transcript(text.trim());
                            }
                            Ok(_) => {}
                            Err(error) => tracing::warn!(%error, "speech-to-text failed"),
                        }
                    });
                });
            match capture.start() {
                Ok(()) => {
                    thread_running.store(true, Ordering::Release);
                    let _ = ready_tx.send(Ok(()));
                    // Keep `capture` on this thread's stack until `stop_listening`;
                    // dropping it here runs before this thread's COM TLS tears down.
                    let _ = stop_rx.recv();
                    capture.stop();
                    thread_running.store(false, Ordering::Release);
                }
                Err(error) => {
                    let _ = ready_tx.send(Err(ListenError::from(error)));
                }
            }
        })
        .map_err(|error| ListenError::Device(format!("capture thread spawn failed: {error}")))?;
    match ready_rx.recv() {
        Ok(Ok(())) => {
            *lock_capture() = Some(CaptureHandle {
                running,
                stop_tx: Some(stop_tx),
                thread: Some(thread),
            });
            Ok(())
        }
        Ok(Err(error)) => {
            let _ = thread.join();
            Err(error)
        }
        Err(_) => {
            let _ = thread.join();
            Err(ListenError::Device(
                "capture thread exited before starting".to_owned(),
            ))
        }
    }
}

/// Stops listening (a no-op when idle).
pub fn stop_listening() {
    let capture = lock_capture().take();
    if let Some(mut capture) = capture {
        capture.stop();
    }
}

/// Whether the microphone is open.
#[must_use]
pub fn is_listening() -> bool {
    lock_capture()
        .as_ref()
        .is_some_and(|handle| handle.running.load(Ordering::Acquire))
}

/// Subscribes `cb` to transcripts; the returned [`Stop`] unsubscribes.
pub fn on_transcript(cb: Callback<String>) -> Stop {
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let id = NEXT_SUBSCRIBER_ID.fetch_add(1, Ordering::Relaxed);
    lock_subscribers().push((id, tx));
    // As `RyzaAi::on_stream`: the engine-thread forwarder must outlive the
    // subscription, so its handle lives in the `Stop` closure.
    let forwarder = std::rc::Rc::new(RefCell::new(Some(spawn(async move {
        while let Some(text) = rx.recv().await {
            cb.post(text);
        }
    }))));
    Stop::new(move || {
        lock_subscribers().retain(|(existing, _)| *existing != id);
        if let Some(task) = forwarder.borrow_mut().take() {
            task.cancel();
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_requires_a_base_url() {
        let settings = Settings::default();
        assert!(OwnedEndpoint::from_settings(&settings.stt, &settings).is_none());
    }

    #[test]
    fn endpoint_language_drops_the_region() {
        let mut settings = Settings::default();
        settings.stt.base_url = "http://localhost:9000/v1".to_owned();
        settings.voice.lang = "pt-br".to_owned();
        let endpoint = OwnedEndpoint::from_settings(&settings.stt, &settings).expect("endpoint");
        assert_eq!(endpoint.language, "pt");
    }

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
