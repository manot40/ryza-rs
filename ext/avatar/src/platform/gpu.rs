//! `nsh-gpu` renderer and dedicated `!Send` Spine engine thread for `"ryza.avatarStage"`.
//!
//! `rusty_spine` skeleton state is not `Send`, while [`nsh_gpu::GpuRenderer`] must be
//! `Send + 'static` and runs on NSH's surface render thread. This module bridges the two:
//!
//! - **Engine thread** ([`EngineLoop`]): owns [`AvatarEngine`] (dual Spine 4.2 rigs,
//!   controllers, hit-testing) and uploads atlas textures through the shared
//!   [`AtlasTextureUploader`] (whose `wgpu::Device`/`wgpu::Queue` handles are `Send + Sync`).
//!   Each stepped frame is written into a recycled [`FrameSnapshot`] and published into a
//!   [`FrameMailbox`], waking NSH via [`GpuWaker::wake`].
//! - **GPU thread** ([`AvatarGpuRenderer`]): implements [`nsh_gpu::GpuRenderer`], receives
//!   TSX props, drains events via [`GpuFrame::emit`], and encodes the latest [`FrameSnapshot`]
//!   straight into NSH's zero-copy target (D3D12→D3D11 shared texture on Windows, `IOSurface` on
//!   macOS, `TextureView` on Android, `GdkMemoryTexture` on Linux).
//!
//! Imperative commands (`triggerMotion`, `zoomBy`, `panBy`, …) and pointer/wheel input from
//! TSX reach the engine thread through the process-wide [`StageRegistry`] keyed by `stageId`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use nsh_gpu::{GpuContext as NshGpuContext, GpuFrame, GpuRenderer, GpuWaker};
use serde_json::Value;

use super::{
    FramePacer, PointerAction, PointerInput, PointerTracker, StageCommand, StageEvent, StageProps,
    StageSize,
};
use crate::engine::{AvatarEngine, RigSource};
#[cfg(not(target_os = "android"))]
use crate::renderer::DESKTOP_SAMPLE_COUNT;
use crate::renderer::texture::AtlasTextureUploader;
use crate::renderer::{AvatarRenderer, FrameSnapshot, RendererConfig};
use crate::types::MaxFps;

/// Messages sent from the GPU thread or `RyzaAvatar` module methods to the engine thread.
#[derive(Debug)]
pub enum StageMsg {
    /// GPU device and frame waker became ready on NSH's render thread.
    AttachGpu {
        /// Shared atlas uploader backed by NSH's `wgpu::Device` and `wgpu::Queue`.
        uploader: AtlasTextureUploader,
        /// Wakes NSH's frame clock whenever a new snapshot or event is published.
        waker: GpuWaker,
    },
    /// Prop `name` changed (`None`: removed).
    Prop(String, Option<Value>),
    /// Imperative stage command (`triggerMotion`, `zoomBy`, `zoomReset`, `panBy`,
    /// `setGazeTarget`, `tapAt`).
    Command(String, Value),
    /// The view was laid out or resized.
    Resize(StageSize),
    /// Pointer input over the stage in CSS (point/dp) coordinates.
    Pointer(PointerInput),
    /// Wheel delta along Y (positive downward / zoom out).
    Wheel(f32),
    /// The GPU thread consumed snapshot `seq`; the engine may pace and produce the next frame.
    Consumed(u64),
    /// The view unmounted; stop the engine thread and drop Spine state.
    Shutdown,
}

#[derive(Debug, Default)]
struct MailboxInner {
    ready: Option<FrameSnapshot>,
    spare: Vec<FrameSnapshot>,
    events: Vec<StageEvent>,
}

/// Thread-safe snapshot and event mailbox between the engine thread and [`AvatarGpuRenderer`].
///
/// Recycles up to [`FrameMailbox::MAX_SPARE`] [`FrameSnapshot`] buffers so steady-state frames
/// reuse vertex/index/batch `Vec` capacity.
#[derive(Debug, Default)]
pub struct FrameMailbox {
    inner: Mutex<MailboxInner>,
}

impl FrameMailbox {
    /// Maximum recycled snapshot buffers retained for reuse.
    const MAX_SPARE: usize = 2;

    /// An empty mailbox.
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, MailboxInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Engine thread: pops a recycled snapshot buffer, or creates a fresh empty one.
    pub fn take_spare(&self) -> FrameSnapshot {
        self.lock().spare.pop().unwrap_or_default()
    }

    /// Engine thread: publishes `snapshot` as the newest frame, recycling any unconsumed one.
    pub fn publish(&self, snapshot: FrameSnapshot) {
        let mut inner = self.lock();
        if let Some(mut old) = inner.ready.replace(snapshot) {
            old.scene_pages.clear();
            old.avatar_pages.clear();
            if inner.spare.len() < Self::MAX_SPARE {
                inner.spare.push(old);
            }
        }
    }

    /// Drops any unconsumed snapshot (used on Android skin swaps to release outgoing atlas
    /// bind groups before incoming textures allocate).
    pub fn clear_ready(&self) {
        let mut inner = self.lock();
        if let Some(mut old) = inner.ready.take() {
            old.scene_pages.clear();
            old.avatar_pages.clear();
            if inner.spare.len() < Self::MAX_SPARE {
                inner.spare.push(old);
            }
        }
    }

    /// Engine thread: appends events for the GPU thread to emit via [`GpuFrame::emit`].
    pub fn push_events(&self, events: impl IntoIterator<Item = StageEvent>) {
        self.lock().events.extend(events);
    }

    /// GPU thread: takes the newest published snapshot, if any.
    pub fn take_snapshot(&self) -> Option<FrameSnapshot> {
        self.lock().ready.take()
    }

    /// GPU thread: returns a previously drawn snapshot for buffer reuse, clearing its
    /// `wgpu::BindGroup` handles so replaced atlases are never kept alive.
    pub fn recycle(&self, mut snapshot: FrameSnapshot) {
        snapshot.scene_pages.clear();
        snapshot.avatar_pages.clear();
        let mut inner = self.lock();
        if inner.spare.len() < Self::MAX_SPARE {
            inner.spare.push(snapshot);
        }
    }

    /// GPU thread: drains all queued [`StageEvent`]s, oldest first.
    pub fn drain_events(&self) -> Vec<StageEvent> {
        std::mem::take(&mut self.lock().events)
    }
}

// ---------------------------------------------------------------------------
// Process-wide stage command registry
// ---------------------------------------------------------------------------

struct StageEntry {
    token: u64,
    tx: Sender<StageMsg>,
}

static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);
static STAGE_REGISTRY: LazyLock<Mutex<HashMap<u32, StageEntry>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn register_stage(stage_id: u32, token: u64, tx: Sender<StageMsg>) {
    STAGE_REGISTRY
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(stage_id, StageEntry { token, tx });
}

fn unregister_stage(stage_id: u32, token: u64) {
    let mut map = STAGE_REGISTRY
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if map.get(&stage_id).is_some_and(|entry| entry.token == token) {
        map.remove(&stage_id);
    }
}

/// Forwards `msg` to the mounted stage registered under `stage_id`.
/// Returns `true` when a live stage received the message.
pub fn send_to_stage(stage_id: u32, msg: StageMsg) -> bool {
    let tx = STAGE_REGISTRY
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&stage_id)
        .map(|entry| entry.tx.clone());
    tx.is_some_and(|tx| tx.send(msg).is_ok())
}

// ---------------------------------------------------------------------------
// Spine engine thread
// ---------------------------------------------------------------------------

pub(super) struct EngineLoop<S: RigSource> {
    source: Option<S>,
    engine: Option<AvatarEngine<S>>,
    mailbox: Arc<FrameMailbox>,
    waker: Option<GpuWaker>,
    props: StageProps,
    props_dirty: bool,
    size: Option<StageSize>,
    resized: bool,
    pacer: FramePacer,
    pointer: PointerTracker,
    actions: Vec<PointerAction>,
    published_seq: u64,
    consumed_seq: u64,
}

impl<S: RigSource> EngineLoop<S> {
    pub(super) fn new(source: S, mailbox: Arc<FrameMailbox>) -> Self {
        let props = StageProps::default();
        Self {
            source: Some(source),
            engine: None,
            mailbox,
            waker: None,
            pacer: FramePacer::new(props.max_fps),
            props,
            props_dirty: true,
            size: None,
            resized: false,
            pointer: PointerTracker::default(),
            actions: Vec::with_capacity(4),
            published_seq: 0,
            consumed_seq: 0,
        }
    }

    fn run(mut self, rx: &Receiver<StageMsg>) {
        loop {
            let urgent = self.props_dirty || self.resized;
            let can_produce =
                self.can_draw() && (self.consumed_seq >= self.published_seq || urgent);

            let first = if can_produce {
                let wait = if urgent {
                    Duration::ZERO
                } else {
                    self.pacer.wait_time(Instant::now())
                };
                if wait.is_zero() {
                    match rx.try_recv() {
                        Ok(msg) => Some(msg),
                        Err(mpsc::TryRecvError::Empty) => None,
                        Err(mpsc::TryRecvError::Disconnected) => return,
                    }
                } else {
                    match rx.recv_timeout(wait) {
                        Ok(msg) => Some(msg),
                        Err(RecvTimeoutError::Timeout) => None,
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
            } else {
                // Idle (before GPU attach/layout, or waiting for NSH to consume the
                // published frame while the window is minimized/hidden): 0% CPU.
                match rx.recv() {
                    Ok(msg) => Some(msg),
                    Err(_) => return,
                }
            };

            let mut next = first;
            while let Some(msg) = next {
                if !self.handle(msg) {
                    return;
                }
                next = rx.try_recv().ok();
            }

            let props_applied = self.sync_props();
            self.flush_events();

            if !self.can_draw() {
                self.pacer.reset();
                continue;
            }

            let urgent = props_applied || self.resized;
            if !urgent && self.consumed_seq < self.published_seq {
                continue;
            }
            if !urgent && !self.pacer.wait_time(Instant::now()).is_zero() {
                continue;
            }
            self.resized = false;
            self.step_and_publish();
            self.flush_events();
        }
    }

    fn can_draw(&self) -> bool {
        self.engine.is_some()
            && self
                .size
                .is_some_and(|s| s.physical().iter().all(|&px| px > 0))
    }

    /// Returns `false` on shutdown.
    pub(super) fn handle(&mut self, msg: StageMsg) -> bool {
        match msg {
            StageMsg::Shutdown => return false,
            StageMsg::AttachGpu { uploader, waker } => {
                self.waker = Some(waker);
                if self.engine.is_none()
                    && let Some(source) = self.source.take()
                {
                    let mut engine = AvatarEngine::with_uploader(source, uploader);
                    if let Some(size) = self.size {
                        engine.resize(size.width, size.height);
                    }
                    self.engine = Some(engine);
                    self.props_dirty = true;
                }
            }
            StageMsg::Prop(name, value) => {
                let took_pointer = self.props.takes_pointer();
                self.props_dirty |= self.props.set(&name, value.as_ref());
                if took_pointer && !self.props.takes_pointer() {
                    // Input is dropped from here on, so a held press or hover would
                    // otherwise survive until re-enable (stale gaze; the next Move pans).
                    self.feed_pointer(PointerInput::Leave);
                }
            }
            StageMsg::Command(name, args) => match StageCommand::parse(&name, &args) {
                Ok(command) => {
                    if let Some(engine) = self.engine.as_mut() {
                        engine.command(&command);
                    } else {
                        tracing::debug!(?command, "avatar stage command before GPU init");
                    }
                }
                Err(err) => {
                    self.mailbox.push_events([StageEvent::Error {
                        message: err.to_string(),
                    }]);
                    self.wake();
                }
            },
            StageMsg::Resize(size) => {
                if self.size != Some(size) {
                    self.size = Some(size);
                    self.resized = true;
                    if let Some(engine) = self.engine.as_mut() {
                        engine.resize(size.width, size.height);
                    }
                }
            }
            StageMsg::Pointer(input) => {
                if self.props.takes_pointer() {
                    self.feed_pointer(input);
                }
            }
            StageMsg::Wheel(notches) => {
                if self.props.takes_pointer()
                    && let Some(engine) = self.engine.as_mut()
                {
                    engine.wheel(notches);
                }
            }
            StageMsg::Consumed(seq) => {
                self.consumed_seq = self.consumed_seq.max(seq);
            }
        }
        true
    }

    /// Pointer actions produced by the most recent pointer input or release.
    #[cfg(test)]
    pub(super) fn last_pointer_actions(&self) -> &[PointerAction] {
        &self.actions
    }

    fn feed_pointer(&mut self, input: PointerInput) {
        self.actions.clear();
        self.pointer.feed(input, &mut self.actions);
        if let Some(engine) = self.engine.as_mut() {
            for action in &self.actions {
                engine.pointer(*action);
            }
        }
    }

    fn sync_props(&mut self) -> bool {
        if !self.props_dirty {
            return false;
        }
        let Some(engine) = self.engine.as_mut() else {
            return false;
        };
        self.props_dirty = false;
        self.pacer.set_max_fps(self.props.max_fps);
        engine.apply_props(&self.props);
        true
    }

    fn step_and_publish(&mut self) {
        let Some(engine) = self.engine.as_mut() else {
            return;
        };
        let raw_dt = self.pacer.begin_frame(Instant::now());
        engine.step(raw_dt);
        let next_seq = self.published_seq.wrapping_add(1).max(1);
        let mut snapshot = self.mailbox.take_spare();
        if engine.snapshot_into(next_seq, &mut snapshot) {
            self.published_seq = next_seq;
            self.mailbox.publish(snapshot);
            self.wake();
        } else {
            self.mailbox.recycle(snapshot);
        }
    }

    fn flush_events(&mut self) {
        let Some(engine) = self.engine.as_mut() else {
            return;
        };
        let mut had_events = false;
        let drained: Vec<StageEvent> = engine.drain_events().collect();
        if !drained.is_empty() {
            had_events = true;
            self.mailbox.push_events(drained);
        }
        if had_events {
            self.wake();
        }
    }

    fn wake(&self) {
        if let Some(waker) = &self.waker {
            waker.wake();
        }
    }
}

// ---------------------------------------------------------------------------
// `nsh_gpu::GpuRenderer` implementation
// ---------------------------------------------------------------------------

/// [`nsh_gpu::GpuRenderer`] for `"ryza.avatarStage"`.
///
/// Owns the GPU-side [`AvatarRenderer`] (rebuilt automatically if the surface's pixel format
/// changes) and communicates with the dedicated `!Send` Spine engine thread through
/// [`StageMsg`] and [`FrameMailbox`].
pub struct AvatarGpuRenderer {
    token: u64,
    stage_id: Option<u32>,
    tx: Sender<StageMsg>,
    thread: Option<JoinHandle<()>>,
    mailbox: Arc<FrameMailbox>,
    uploader: Option<AtlasTextureUploader>,
    renderer: Option<AvatarRenderer>,
    current: Option<FrameSnapshot>,
    last_size: Option<StageSize>,
    max_fps: MaxFps,
    #[cfg(target_os = "android")]
    last_skin: Option<String>,
    #[cfg(target_os = "android")]
    last_low_ram_cap: bool,
}

impl std::fmt::Debug for AvatarGpuRenderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AvatarGpuRenderer")
            .field("stage_id", &self.stage_id)
            .field("last_size", &self.last_size)
            .finish_non_exhaustive()
    }
}

impl AvatarGpuRenderer {
    /// Creates a new stage renderer backed by [`crate::default_rig_source`].
    #[must_use]
    pub fn new() -> Self {
        Self::with_source(crate::default_rig_source)
    }

    /// Creates a stage renderer using a custom [`RigSource`] factory (for tests).
    #[must_use]
    pub fn with_source<S, Mk>(make_source: Mk) -> Self
    where
        S: RigSource,
        Mk: FnOnce() -> S + Send + 'static,
    {
        let mailbox = FrameMailbox::new();
        let engine_mailbox = Arc::clone(&mailbox);
        let (tx, rx) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("ryza-avatar-engine".to_owned())
            .spawn(move || {
                let source = make_source();
                EngineLoop::new(source, engine_mailbox).run(&rx);
            })
            .inspect_err(|err| tracing::error!(%err, "failed to spawn avatar engine thread"))
            .ok();
        Self {
            token: NEXT_TOKEN.fetch_add(1, Ordering::Relaxed),
            stage_id: None,
            tx,
            thread,
            mailbox,
            uploader: None,
            renderer: None,
            current: None,
            last_size: None,
            max_fps: MaxFps::platform_default(),
            #[cfg(target_os = "android")]
            last_skin: None,
            #[cfg(target_os = "android")]
            last_low_ram_cap: false,
        }
    }

    fn set_stage_id(&mut self, next: Option<u32>) {
        if self.stage_id == next {
            return;
        }
        if let Some(old) = self.stage_id.take() {
            unregister_stage(old, self.token);
        }
        if let Some(id) = next {
            register_stage(id, self.token, self.tx.clone());
            self.stage_id = Some(id);
        }
    }
}

impl Default for AvatarGpuRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for AvatarGpuRenderer {
    fn drop(&mut self) {
        if let Some(id) = self.stage_id.take() {
            unregister_stage(id, self.token);
        }
        let _ = self.tx.send(StageMsg::Shutdown);
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::error!("avatar engine thread panicked");
        }
    }
}

impl GpuRenderer for AvatarGpuRenderer {
    fn prepare(&mut self, cx: &NshGpuContext<'_>) {
        let uploader = AtlasTextureUploader::new(cx.device().clone(), cx.queue().clone());
        let waker = cx.waker();
        self.uploader = Some(uploader.clone());
        let _ = self.tx.send(StageMsg::AttachGpu { uploader, waker });
    }

    fn set_prop(&mut self, name: &str, value: Option<&Value>) {
        if name == "stageId" {
            let id = value
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok());
            self.set_stage_id(id);
            return;
        }
        if name == "maxFps" {
            self.max_fps = value.map_or_else(MaxFps::platform_default, |v| match v {
                Value::Number(n) => MaxFps::parse(&n.to_string()),
                Value::String(s) => MaxFps::parse(s),
                _ => MaxFps::platform_default(),
            });
        }
        #[cfg(target_os = "android")]
        if name == "skinId" {
            let next_skin = value
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            if self.last_skin != next_skin {
                self.last_skin = next_skin;
                // Strict single-outfit VRAM eviction on Android: release any cached
                // BindGroup references to the outgoing atlas before the engine loads the next.
                self.current = None;
                self.mailbox.clear_ready();
            }
        }
        #[cfg(target_os = "android")]
        if name == "lowRamTextureCap" {
            let next_cap = value.and_then(Value::as_bool).unwrap_or_default();
            if self.last_low_ram_cap != next_cap {
                self.last_low_ram_cap = next_cap;
                self.current = None;
                self.mailbox.clear_ready();
            }
        }
        let _ = self
            .tx
            .send(StageMsg::Prop(name.to_owned(), value.cloned()));
    }

    fn animating(&self) -> bool {
        // When uncapped (`native`), keep the host VSync/Choreographer clock armed directly so
        // frames never stall on a per-frame `GpuWaker`→UI-thread round-trip (NSH still pauses
        // automatically while the view is hidden/minimized). When capped (`60`/`120`), drive
        // frames on demand via `GpuWaker` + `FramePacer` so high-refresh displays do not
        // present duplicate frames between cap intervals.
        self.max_fps == MaxFps::Native
    }

    fn render(&mut self, frame: &mut GpuFrame<'_>) {
        let width_px = frame.width();
        let height_px = frame.height();
        if width_px == 0 || height_px == 0 {
            return;
        }
        let scale = frame.scale().max(0.25);
        #[expect(
            clippy::cast_precision_loss,
            reason = "viewport dimensions fit comfortably within f32 exact integers"
        )]
        let size = StageSize {
            width: width_px as f32 / scale,
            height: height_px as f32 / scale,
            scale,
        };
        if self.last_size != Some(size) {
            self.last_size = Some(size);
            let _ = self.tx.send(StageMsg::Resize(size));
        }

        for event in self.mailbox.drain_events() {
            frame.emit(event.name(), event.data());
        }

        if let Some(next) = self.mailbox.take_snapshot() {
            let seq = next.seq;
            if let Some(old) = self.current.replace(next) {
                self.mailbox.recycle(old);
            }
            let _ = self.tx.send(StageMsg::Consumed(seq));
        }

        let target = frame.target().clone();
        let Some(snapshot) = self.current.as_ref() else {
            AvatarRenderer::clear_only(frame.encoder(), &target);
            return;
        };

        let device = frame.device().clone();
        let queue = frame.queue().clone();
        let format = frame.format();
        // Desktop keeps 4× MSAA when supported; see `ANDROID_SAMPLE_COUNT` for mobile.
        #[cfg(target_os = "android")]
        let sample_count = crate::renderer::ANDROID_SAMPLE_COUNT;
        #[cfg(not(target_os = "android"))]
        let sample_count = if format
            .guaranteed_format_features(device.features())
            .flags
            .sample_count_supported(DESKTOP_SAMPLE_COUNT)
        {
            DESKTOP_SAMPLE_COUNT
        } else {
            1
        };

        let needs_rebuild = self.renderer.as_ref().is_none_or(|r| {
            r.config().target_format != format || r.config().sample_count != sample_count
        });
        if needs_rebuild {
            let uploader = self
                .uploader
                .get_or_insert_with(|| AtlasTextureUploader::new(device.clone(), queue.clone()));
            self.renderer = Some(AvatarRenderer::new(
                &device,
                uploader.layout(),
                RendererConfig {
                    target_format: format,
                    sample_count,
                },
            ));
        }

        if let Some(renderer) = self.renderer.as_mut() {
            renderer.encode_snapshot(
                &device,
                &queue,
                frame.encoder(),
                &target,
                [width_px, height_px],
                snapshot,
            );
        } else {
            AvatarRenderer::clear_only(frame.encoder(), &target);
        }
    }
}
