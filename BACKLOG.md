# BACKLOG — ryza-rs

Deferred work that is out of the current phase plans. Each entry records why it was deferred,
what would trigger it, and the evidence gathered so far, so it can be picked up without
re-investigating.

---

## B-001 · Present `<AvatarStage/>` through `nsh-gpu` instead of our own `platform/` layer

- **Status:** Deferred (evaluated 2026-12-17, NSH 0.10.1, `wgpu` 24.0.5 in `ext/avatar`).
- **Trigger:** Pick this up if profiling on real Windows hardware shows that the frame readback
  path costs too much (frame time, GPU→CPU bandwidth, latency, or power). Also pick it up if
  we decide to drop our per-OS presentation code for maintenance reasons.
- **Prerequisite:** [B-002](#b-002--upgrade-ext-avatar-to-wgpu-30), the `wgpu` 30 upgrade.
  `nsh-gpu` 0.10 hands renderers `wgpu` 30 types.

### What `nsh-gpu` is (and is not)

`nsh-gpu` (crate `nsh-gpu` 0.10.1; runtime in `nsh-engine-0.10.1/src/gpu.rs`, presenters in
`nsh-platform-*-0.10.1/src/gpu*.rs`) is a **host** for app-written `wgpu` renderers. It does not
render anything itself. An app implements:

```rust
pub trait GpuRenderer: Send + 'static {
    fn prepare(&mut self, cx: &GpuContext<'_>) {}                    // build pipelines once
    fn set_prop(&mut self, name: &str, value: Option<&JsonValue>) {} // TSX props
    fn set_animated_number(&mut self, name: &str, value: f64) {}     // AnimatedValue-bound props
    fn set_animated_color(&mut self, name: &str, color: Rgba) {}
    fn animating(&self) -> bool { false }                            // true ⇒ render every display frame
    fn render(&mut self, frame: &mut GpuFrame<'_>);                  // encode into frame.target()
}
```

- The app registers it with `registry.gpu_renderer("ryza/avatarStage", Make::new)` in the
  `#[native_module]` fn, and TSX declares it with `gpuView("ryza/avatarStage", { props, events })`
  from `nsh`.
- `GpuFrame` exposes `device`, `queue`, `target` (`TextureView`), `format`, `width`/`height`
  (pixels), `scale`, `time`, `encoder`, `emit(name, json)` (→ `on<Name>` events) and
  `on_gpu_done(cb)`. `GpuContext::waker()` returns a `GpuWaker` that can request a frame from
  any thread.
- Renderers run on **one render thread per surface (window)**. That thread owns a single
  high-performance device that all GPU views share. The main thread only asks for frames on
  the display clock, and a late frame is skipped rather than waited for.
- The target format is 8-bit unorm, **RGBA or BGRA depending on the platform**. Output is
  sRGB-encoded with premultiplied alpha. Pipelines must be rebuilt if the format changes.
- A view out of sight (hidden, scrolled away, window minimized) renders nothing until it shows
  again.

So **all of `ext/avatar/src/renderer/` stays as it is**: `SpineBatcher`, the PMA two-color
WGSL, MSAA, and the rim passes (`rim.wgsl`). `nsh-gpu` could replace only
`ext/avatar/src/platform/`, which is about 2.75k LoC without `tests.rs`: `mod.rs` 886,
`offscreen.rs` 390, `surface.rs` 212, `windows.rs` 269, `linux.rs` 243, `macos.rs` 286 and
`android.rs` 465.

### Comparison with our current `platform/` layer (Phase 3.4)

| Platform | Ours today | `nsh-gpu` 0.10 | Net |
|---|---|---|---|
| **Windows** | Offscreen `wgpu` (DX12/Vulkan) → double-buffered staging **readback to CPU** → `ID2D1Bitmap1` in `NativeComponent::draw` (`FramePresenter`). At 1920×1080 that is about 8.3 MB/frame, or about 500 MB/s at 60 fps, plus 1–2 frames of latency. | A DX12 frame texture is **shared with the window's D3D11 device** (shared fence) and drawn as a D2D bitmap. No pixel leaves the GPU. If the texture can't be opened (another adapter, or a driver without shared fences), it falls back to readback. Bitmaps are rebuilt after a device loss. | **Real gain:** zero-copy and lower latency. This is the main reason to do the migration. |
| **macOS** | Direct `wgpu::Surface` on the `NSView`/`CAMetalLayer` (`PresentMode::Fifo`) | Frames go to an **IOSurface** set as a sublayer's contents, which the window server composites without a copy. Falls back to a `CGImage` readback. | Small gain: better compositing with sibling views (rounded clipping, z-order under children). |
| **Linux (GTK 4)** | Readback → `GdkMemoryTexture` on a `gtk::Picture` | Readback → `GdkMemoryTexture` | **No gain.** It is the same technique. |
| **Android** | `SurfaceView` pinned behind the NSH views (`setZOrderOnTop(false)`). `surfaceDestroyed` drops the surface and keeps the device. `ANativeWindow_setFrameRate` is called via `dlsym`. | **`TextureView`** placed as a child under the box's children, with its window/surface lifecycle handled by NSH. Frames come on the `NshView` `Choreographer` ticks and stop while the window is hidden. | Mixed: tidier lifecycle and clipping, but `TextureView` costs an extra HWUI composition compared with a `SurfaceView` (a little more GPU/power). It also has no frame-rate hint. |

Other gains:

- **A shared device per window.** This removes, by design, the class of bug fixed by
  `renderer::shared_instance()` (the Vulkan loader `vkSetDebugUtilsObjectNameEXT` vs
  `VkInstance` create/destroy race).
- **Visibility-driven pausing for free.** Rendering stops for hidden, concealed or minimized
  views.
- **First-class TSX component.** `gpuView` supports typed props, events and `AnimatedValue`
  bindings without a JS turn. It replaces `nativeComponent("ryza.avatarStage")` and its JSON
  props.
- **Less code to maintain.** Most of the four per-OS presenters (`FramePresenter`,
  `SurfacePresenter`, the `offscreen.rs` readback and the Android surface lifecycle) become
  upstream's responsibility.

### Blockers and costs

1. **`GpuRenderer: Send + 'static` vs non-`Send` Spine.**
   - `rusty_spine` skeleton state is not `Send`. That is why `StageHandle` runs one dedicated
     render thread per stage today (`ext/avatar/src/platform/mod.rs`, "Spine state is not
     `Send`").
   - `unsafe impl Send` is ruled out by `AGENTS.md`.
   - Workable design: keep `AvatarEngine` (Spine plus controllers) on its own thread, and have
     it produce a `Send` per-frame snapshot (the batched `SpineVertex`/index ranges,
     `CamParams`, light and rim state) into a double buffer or `ArcSwap`. The `GpuRenderer`
     owns only the GPU half of `AvatarRenderer` (pipelines, atlas textures, grow-only buffers)
     and uploads and encodes the latest snapshot. The engine thread calls
     `GpuWaker::wake()` when a new snapshot is ready.
   - Cost: up to one frame of added latency, one vertex-data copy per frame (small: a few
     thousand vertices × 24 B), and a new sync primitive.
   - Atlas uploads (about 44–52 MB RGBA8 each) must move to the render thread. The single-outfit
     VRAM eviction rule for Android still applies.
2. **No imperative methods or input on a GPU view.** A `GpuRenderer` only gets props and
   emits events.
   - Commands (`triggerMotion`, `zoomBy`, `zoomReset`, `panBy`, `setGazeTarget`, `tapAt`; today
     dispatched in `platform/mod.rs` ~L199–260) would go through a `RyzaAvatar` module method
     into the engine thread's channel. That needs a stage id to address the instance.
   - Pointer input: today `PointerTracker` lives in `platform/mod.rs` behind `takes_pointer()`.
     It would come from a TSX gesture/pointer handler on the `gpuView` box, forwarded through
     the same module channel. Hit-testing (`hit_test.rs`) stays on the engine thread, and
     `tapZone` comes back as a `GpuFrame::emit` event or a module event.
3. **No frame-rate cap.**
   - While `animating()` is true, NSH renders on every display frame. The `maxFps` setting
     (`60 | 120 | native`; 60 by default on Android, `FramePacer` with 10% slack) would have to
     be emulated. The renderer would re-encode the previous snapshot, or return `animating()
     == false` and drive frames with `GpuWaker::wake()` from the engine thread's own pacer.
   - On Android, the `ANativeWindow_setFrameRate` hint is lost, because NSH owns the window.
4. **Target format and colors.**
   - Our pipelines assume `Rgba8Unorm` (`renderer::DEFAULT_TARGET_FORMAT =
     ATLAS_TEXTURE_FORMAT`). With `nsh-gpu`, the format can be BGRA, so `AvatarRenderer` must
     build its pipelines for `frame.format()` and rebuild them if it changes.
   - The color contract (sRGB-encoded, premultiplied) matches what we already output.
   - MSAA is unaffected: we render into our own MSAA attachment and resolve into
     `frame.target()`.
5. **Device ownership.**
   - NSH chooses the adapter: high-performance, with all features and limits. Our software
     fallback adapter (`GpuContext` with its fallback path) and the MSAA 4/2 probing would have
     to work with whatever device it gives.
   - Our headless GPU tests can keep using `renderer::GpuContext`. `nsh_gpu::GpuContext::new`
     and `GpuFrame::new` also let tests drive a renderer directly.
6. **Requires `wgpu` 30.** See B-002.

### Suggested plan when triggered

1. Do **B-002** first, as its own commit.
2. **Spike** (time-boxed, about 1–2 days) on Windows and Android hardware:
   - Split `AvatarEngine` into an engine-thread half that produces a `Send` `FrameSnapshot`
     and a GPU half (`AvatarGpuRenderer: GpuRenderer`).
   - Register it with `registry.gpu_renderer("ryza/avatarStage", …)`. Mount it in a test page
     with `gpuView`, side by side with the current `nativeComponent` path.
   - Route commands and pointer input through `RyzaAvatar` module methods. Emulate `maxFps`
     with the waker-driven pacer.
3. **Measure** both paths with the same scene and skin at 1080p and 1440p:
   - frame time (CPU and GPU)
   - input-to-photon latency (tap → gaze)
   - GPU→CPU bandwidth on Windows
   - power/thermal on Android, where `TextureView` and `SurfaceView` differ
4. **Decide:**
   - If the Windows gain is material and Android is no worse, migrate. Delete
     `offscreen.rs`/`surface.rs`/per-OS presenters, keep `renderer/` and the engine thread, and
     update `AGENTS.md` (architecture section: the Windows D2D airspace, `FramePresenter`,
     Android `SurfaceView` invariants).
   - Otherwise keep the current layer and record the numbers here.

### References

- `~/.cargo/registry/src/index.crates.io-*/nsh-gpu-0.10.1/src/lib.rs`: the `GpuRenderer`,
  `GpuFrame`, `GpuContext` and `GpuWaker` API.
- `nsh-engine-0.10.1/src/gpu.rs`: the render thread, frame scheduling and `FrameTarget`.
- `nsh-platform-windows-0.10.1/src/gpu_view.rs`: D3D12→D3D11 shared textures and D2D drawing.
- `nsh-platform-macos-0.10.1/src/gpu_view.rs`: IOSurface layer contents.
- `nsh-platform-linux-0.10.1/src/gpu.rs`: readback → `GdkMemoryTexture`.
- `nsh-platform-android-0.10.1/src/gpu.rs`: `TextureView`, window lifecycle and `Choreographer`
  ticks.
- `.agents/skills/nsh/references/mixed.md` (GPU view) and `references/tooling.md`
  (`gpuView`).

---

## B-002 · Upgrade `ext/avatar` to `wgpu` 30

- **Status:** Deferred (evaluated 2026-12-17). `wgpu` 31.0.1 is already out; NSH 0.10 uses 30.
- **Trigger:** The first step of B-001. Also do it if a `wgpu` bug fix or feature is needed.
- **Why not now:** Little benefit on its own. Our lockfile has only `wgpu` 24.0.5 (we don't
  depend on `nsh-gpu`), so there is no duplicate copy to remove. Nothing is blocked on 24. The
  Vulkan loader race is already fixed by `shared_instance()`.

### Measured impact

A trial bump of `wgpu = "=30.0.2"` and `naga = "30"` (reverted) resolved cleanly but gave
**31 compile errors (lib) / 38 (lib + tests)**, all inside `ext/avatar`:

| Change | ≈Errors | Where | Effort |
|---|---|---|---|
| New required fields: `RenderPassColorAttachment::depth_slice`, `RenderPassDescriptor::multiview_mask`, `SurfaceConfiguration::color_space`, `InstanceDescriptor::{display, memory_budget_thresholds}`, `RequestAdapterOptions::apply_limit_buckets`, `DeviceDescriptor::{experimental_features, trace}` | 14 | `renderer/*`, `platform/surface.rs` | Trivial |
| `RenderPipelineDescriptor::multiview` → `multiview_mask`; `PipelineLayoutDescriptor::push_constant_ranges` removed (immediates); `bind_group_layouts` / vertex `buffers` now `Option<…>`; `SamplerDescriptor::mipmap_filter` is `MipmapFilterMode` | 10 | `spine_pass.rs`, `rim.rs`, `texture.rs` | Trivial |
| `wgpu::Maintain` → the new poll API; the `map_async` callback signature changed; `BufferSlice::get_mapped_range` returns `Result<BufferView, MapRangeError>` | 5 | `renderer/mod.rs`, `platform/offscreen.rs` (frame readback) | Small, but on the hot readback path |
| `Surface::get_current_texture` returns a `CurrentSurfaceTexture` enum; `wgpu::SurfaceError` and `SurfaceTexture::present` removed | 6 | `platform/surface.rs` (macOS/Android presentation) | Medium; it can't be run on this Linux host |
| `Device::pop_error_scope` removed (error-scope API changed) | 3 | `renderer/tests.rs` | Small |

### Plan

1. Bump `wgpu` and the dev-dependency `naga` together, then fix the errors above.
2. Re-check macOS and Android with the nightly `-Zbuild-std` cross-clippy recipe in `AGENTS.md`
   (Phase 3.4), using a separate `CARGO_TARGET_DIR`.
3. Run the avatar lib tests 10–25 times in a row to confirm the Vulkan race (see `AGENTS.md`,
   "Shared `wgpu::Instance`") doesn't come back.
4. Check for new duplicate `windows`-crate versions against `cpal` 0.18 and
   `nsh-platform-windows`.
5. Update the `wgpu` version mentions in `AGENTS.md`.
