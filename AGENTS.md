# AGENTS.md — ryza-rs

Native Shell (NSH) hybrid Rust + TSX migration of `ryza-ai` (interactive AI companion &
alchemy-themed RPG with Spine 4.2 rendering, streaming LLM chat, TTS/STT, and 4-bus audio)
targeting **Desktop (Windows, macOS, Linux)** and **Android (`arm64-v8a` sideloaded APK)**.

`legacy/` (symlink to `../ryza`, SvelteKit + Bun + Tauri v2) is the behavioural and asset
reference. The migration targets **functional parity**, while prioritizing modernized,
simpler flows: if a cleaner architecture or data format achieves the same functional
parity, prefer it even when it breaks backward compatibility with legacy data formats.
`docs/superpowers/specs/2026-12-15-architecture-design-spec-nsh-hybrid-migration.md`
is authoritative for planned deviations.

## Layout

| Path | What |
|---|---|
| `Cargo.toml` | Rust workspace root (`xtask`, `ext/shared`, `ext/core`, `ext/avatar`) |
| `nsh.json` | Native Shell manifest (`id`, `entry`, `rust`, `window`, `android`, `theme`, `updater`, `watch`) |
| `xtask/` | Pure-Rust tooling: `import-legacy`, `migrate-locales`, `push-assets-android`, `package` |
| `ext/shared/` | Internal Rust path crate (not exported to TSX): `AssetStore`, `LipSyncBus`, shared domain enums |
| `ext/core/` | `#[native_module("core")]`: atomic JSON state stores, AI streaming/parsers, TTS/STT, 4-bus `cpal`+`symphonia` audio |
| `ext/avatar/` | `#[native_module("avatar")]` + `#[native_components(...)]`: `"ryza.avatarStage"`, dual `rusty_spine` 4.2, 2-pass `wgpu` + `rim.wgsl`, `FramePresenter`, `.crf` custom outfits |
| `src/` | NSH TSX UI (`App.tsx`, `ui/` styled controls over `nsh/base`, `state/` ephemeral UI signals, `components/` (`AvatarStage`, `shell/`), `views/` route registry, `testing/` headless shell harness + tests, `i18n/`; `loop/` arrives in Task 4.2) |
| `locales/` | Committed `rust-i18n` YAML catalogs (`en.yml`, `id.yml`, `ja.yml`, `zh.yml`) auto-loaded by `nsh/i18n` |
| `.assets/` | Git-ignored 633.5 MB raw Spine 4.2 rigs/scenes, `.m4a`/`.wav` audio, `.env.json` lip-sync, world maps, `_index/` |
| `Config.toml` | Git-ignored dev-only provider presets (read only under `#[cfg(debug_assertions)]`) |
| `.nsh/` | Auto-generated NSH types (`.nsh/types/`), runners, and build outputs (git-ignored) |
| `.agents/skills/nsh/` | Local Native Shell skill & coding guides — read before editing NSH code or `nsh.json` |
| `legacy/` | Symlink to `../ryza` (reference & one-time `xtask` import source; ignored by `nsh` watch) |
| `docs/superpowers/` | Architecture spec (`specs/`), independent review (`reviews/`), and 5 phase plans (`plans/`) (never commit, it's not gitignored on-purpose) |

## Commands (run at repo root)

```
cargo fmt --all
cargo clippy --workspace --all-targets --all-features --locked
cargo test --workspace --no-fail-fast
nsh check
nsh dev
nsh dev --target android
```

Workspace lints in `Cargo.toml` are the enforcement floor (`clippy::all` +
`clippy::perf` + `redundant_clone` = deny; `pedantic`/`unwrap_used` = warn
advisory, with `allow-unwrap-in-tests` in `clippy.toml`). Do not add bare
`-D warnings`: it would promote advisory pedantic findings (bounded casts,
`# Errors` doc sections) to errors. Fix deny-level findings in code; for a
justified pedantic exception use `#[expect(clippy::lint)]` with a reason
comment, never a blanket `#[allow]`.

- **One-time migration & dev asset sync:**
  - `cargo xtask import-legacy --from ./legacy` — copies `.assets/` (633.5 MB) and starter `Config.toml`.
  - `cargo xtask migrate-locales --from ./legacy` — converts `legacy/src/locales/*.po` to `locales/{en,id,ja,zh}.yml`.
  - `cargo xtask push-assets-android` — one-time `adb push --sync` of `.assets/` to Android `filesDir/assets` (keeps dev APK ~15 MB).
- **Release packaging (offline 633.5 MB assets):**
  - `cargo xtask package --target <windows|macos|linux|android>` — runs `nsh package`, then injects `.assets/**` (`ZIP Stored` 0% compression + `zipalign -p 4` + `apksigner` on Android; side-by-side `assets/` on Desktop).
- **Asset-free tests & CI:** Unit/integration tests in `shared`, `core`, and `avatar` must use small tracked fixtures rather than assuming `.assets/` is present on disk; guard tests that require `.assets/` with an explicit check or `#[ignore]`.
- **Dev provider seeding:** `Config.toml` is only read in debug builds (`#[cfg(debug_assertions)]`) to seed missing providers into `data_dir()/state/config.json`. It is never bundled in releases.
- **Without `--no-fail-fast`**, cargo stops at the first failing test binary and hides later failures.

### Known failing / pending baseline

Compare against this list before blaming a change. Update it as phases land or issues are fixed.

- **Phase 1 & Phase 2 landed (`ext/shared`, `ext/core`, `xtask`, `locales/`):**
  - Phase 1: Workspace (`edition = 2024`, MSRV `rust-version = 1.100`), `xtask` (`import-legacy` + `migrate-locales` at 747 keys/locale), `shared` (`AssetStore`, `LipSyncBus`), `core` 11 domain stores + atomic JSON + save bundle + `RyzaCore` NSH exports, minimal `src/App.tsx`/`src/i18n/index.ts`.
  - Phase 2: `ext/core/src/ai/` (providers, scoped-area prompt compiler, chunk-safe `<think>`/Line-1/`<state>` stream parser, 128-entry LRU translator, `reqwest` `rustls-tls` multi-provider SSE/NDJSON streaming client with non-streaming fallback, `CancellationToken`, and `RyzaAi` `Callback`/`Stop` NSH exports), `ext/core/src/tts/` (TTS provider adapters, emotion mapping, ordered concurrent synthesis queue, SHA-256 disk cache, 6-locale `.m4a`+`.env.json` voicebank), and `ext/core/src/audio/` (`symphonia` decoder, lock-free 4-bus `cpal` mixer with Voice-only `LipSyncBus`, `AudioRoute`/ambient/SFX path resolver, 16 kHz mono mic capture + adaptive VAD + `EchoGate`/`EchoFilter` + multipart STT upload + `RyzaAudio::bind_mic_level` `AnimatedRef` meter).
  - Baseline verification: `cargo test --workspace --no-fail-fast` passes **244 tests** (+2 `#[ignore]` real-`.assets/` tests); `cargo clippy --workspace --all-targets --all-features --locked` has **0 deny-level errors** (~179 advisory `pedantic` warnings); `nsh check` (CLI 0.9.0) passes and generates `src/.nsh/types/core.d.ts` (`RyzaCore`, `RyzaAi`, `RyzaAudio`).
- **Phase 3.1 landed (`ext/avatar`):** dual `rusty_spine` 4.2 rig loader (`spine_rig.rs`), CPU PNG premultiply + optional 2×2 cap + `wgpu` 24 upload (`renderer/texture.rs`, `Rgba8Unorm`), and `.crf` ZIP validator/store (`crfstore.rs`). `rusty_spine` is pinned to upstream commit `1705542a` (PR #44) because 0.8.0 has a heap-buffer-overflow in weighted-mesh parsing on `.assets/spine/`; `core` uses `cpal 0.18` so `wgpu-hal` 24 resolves cleanly with no `windows` crate conflict. Baseline: `cargo test --workspace --no-fail-fast` passes **276 tests** (+3 `#[ignore]` real-`.assets/` tests); `nsh check` passes.
- **Phase 3.2 landed (`ext/avatar`):** `types.rs` (lenient-number serde schema for `_gesture.json` — bundled `MotionGroups` store numbers as strings like `"1.00"`/`""` — plus `posture_camera.json`, scene light, `HitZone`, `MaxFps`), framerate-independent `controllers/` (`blinking`, `gaze` with `VecDeque` look history, `lipsync` reading `shared::LipSyncBus::read()` → `LipSyncLevel::{Envelope,Voice}`, `distance_mix`, `motion`, `camera` incl. `effects.ts`), and `hit_test.rs` (`BB_*` polygons, `BB_head` top-edge extension, `head`-bone fallback). Controllers reach Spine only through the `AnimationTracks`/`SkeletonBones`/`HitGeometry` traits (implemented for `rusty_spine` types) and take `&mut impl RandomSource`, so tests use fakes. Four `#[expect(unsafe_code)]` blocks (with `// SAFETY:`) wrap `rusty_spine` world-vertex/`set_attachment(None)` calls. Baseline: `cargo test --workspace --no-fail-fast` passes **419 tests** (+3 `#[ignore]`); `avatar` has 0 clippy warnings; `nsh check` passes.
- **Phase 3.3 landed (`ext/avatar/src/renderer/`):** `spine_pass.rs` (`SpineBatcher` merges contiguous drawables by rig layer + atlas page + blend into reused `Vec`s; 24-byte `SpineVertex` with `Unorm8x4` light/dark tints; Spine PMA two-color WGSL; PMA blend table for `Normal`/`Additive`/`Multiply`/`Screen`; grow-only power-of-two GPU buffers; Y-up ortho from `CamParams`), `rim.rs` + standalone `rim.wgsl` (48-byte `RimUniforms` mirroring legacy `RimFilter.updateLight` defaults, `0.5×` `Rgba8Unorm` silhouette, additive `One/One` full-screen triangle), and `mod.rs` (`GpuContext` over Vulkan/Metal/DX12 with software-fallback adapter, `AvatarRenderer::encode`/`encode_stage` into a caller-supplied view: Pass 1 MSAA clear `#291c12` → scene → avatar → resolve, Pass 2 avatar silhouette, Pass 3 additive rim; MSAA 4 desktop / 2 Android, falling back to 4 without adapter-specific format features). `encode_stage` feeds `rusty_spine` `combined_renderables()` (which still allocates upstream per frame — follow-up) and binds atlas page 0 (all bundled atlases and `.crf` are single-page). `naga` is a dev-dependency so WGSL validates without a GPU; GPU tests skip when no adapter exists. Baseline: `cargo test --workspace --no-fail-fast` passes **463 tests** (+4 `#[ignore]`); `avatar` has 0 clippy warnings; `nsh check` passes.
- **Phase 3.4 landed (`ext/avatar` stage):** `engine.rs` (`AvatarEngine` owns scene/avatar rigs, controllers and `AvatarRenderer`; diffs `StageProps` → scene/skin reload, in-place nsfw variant swap with `variantMiss`, emotion/pose; commands `triggerMotion`/`zoomBy`/`zoomReset`/`panBy`/`setGazeTarget`/`tapAt`; events `ready`/`tapZone`/`variantMiss`/`error`; `step(raw_dt)` clamps via `clamp_frame_dt`; `AssetRigSource` resolves `_index/skins.json`/`scenes.json` and `.crf` ids; talking is derived from `LipSyncBus` level with a hold) and `platform/` (`StageHandle` runs one render thread per stage because Spine is not `Send`; `FramePacer` caps `maxFps` with 10% slack; `FramePresenter` impls `OffscreenPresenter` — double-buffered staging readback into a `FrameExchange`, paced by the UI taking frames — for Windows `NativeComponent::draw` → `ID2D1Bitmap1` and Linux `gtk::Picture` + `GdkMemoryTexture`, and `SurfacePresenter` (`PresentMode::Fifo`) for macOS `NSView` and Android `SurfaceView` with `surfaceDestroyed` → drop surface/keep device and `ANativeWindow_setFrameRate` via `dlsym`). `lib.rs` registers `"ryza.avatarStage"` per OS and `#[native_module("avatar")]` `RyzaAvatar` (`stageComponentName`, `importCrf`, `listCrfs`, `deleteCrf`) → `src/.nsh/types/avatar.d.ts`. `LipSyncBus::global()` now lives in `shared` so `avatar` never depends on `core`. `avatar/src/lib.rs` sets `#![recursion_limit = "256"]` (Android `SurfaceMsg: Send` evaluation overflows the default). macOS/Android/Linux were cross-checked only (no rustup targets): `cargo +nightly clippy -Zbuild-std=std,panic_abort --target aarch64-linux-android|aarch64-apple-darwin -p avatar --lib` (Android needs NDK `CC/AR_aarch64_linux_android`; macOS needs a stub C compiler), Linux via `--target x86_64-unknown-linux-gnu` with `SYSTEM_DEPS_<LIB>_NO_PKG_CONFIG=1`/`SYSTEM_DEPS_<LIB>_LIB=x` for the GTK stack; use a separate `CARGO_TARGET_DIR`. Baseline: `cargo test --workspace --no-fail-fast` passes **551 tests** (+4 `#[ignore]`); `avatar` has 0 clippy warnings; `nsh check` passes (1 pre-existing `core` dead-code warning: `audio::mixer::create_mixer` in tests).
- **Phase 4.1 landed (`src/ui`, `src/components`, `src/state`, `ext/core/src/nsh_exports.rs`):** app `ui` layer (`Icon` = `nsh-icon` + `nsh-icon-lucide` nshm packages (`nsh add`, listed in `nsh.json` `dependencies` + `nsh.lock`; theme color via `text-*` class, `iconSvg()` decodes the data URI for `nsh/mobile` `TabBar`), `Button`, `Sheet`, `Dialog`); `RyzaCore.shellState()` is a Rust-owned `Signal<ShellSnapshot>` (stamina/gold/stage/stageName/tod/skin/mode/rim/lang; `setTimeOfDay`/`setStage`/`setSkin` persist `config.json` and republish) — TSX keeps only ephemeral signals (`activeView`, `drawerOpen`, `activeSheet`, `activeOverlay`, `toast`, Promise-based `confirmDialog`, `stage` handle). `AppShell` mounts `<AvatarStage/>` once (`absolute inset-0`) under `pointerEvents: "box-none"` overlays; `>= 768` pt = `SideMenu`, else `MobileTabBar` (`nsh/mobile` `TabBar` when `isAvailable`, `nsh/base` fallback otherwise) + `Drawer`. Routes render through `views/registry.tsx` (`registerView`), so later tasks swap placeholders without touching `AppShell`. `ensure_initialized` is per-runtime (`StoresLoaded` global), not a process `Once`, because `global::<T>()` signals belong to one engine. Locale `shell.*` keys were added by hand to all four `locales/*.yml` (re-running `migrate-locales` would drop them). Headless tests (`src/testing/shell.test.tsx`, 11 tests) use real `core` state under `.ryza-data/` (git-ignored); the `Windows` avatar component is registered but tests never assert pixels. Fix Round 1 exposed typed `Signal<T>` snapshots for every domain store (`configState` (no provider secrets), `gameState` (bags/inventory + `stage`/`stageName`/`fieldId`/`areaId`), `questsState`, `memoryState`, `longmemState`, `sessionState`, `alarmState`, `dailyState`, `welcomeState`, `onboardingState`, `nsfwState`), bound in `src/state/app-state.ts`; `publish_snapshot`/`publish_derived` republish them (mutation ops added later must call them). Stage names localize by mapping the canonical Japanese world-index name back to its English msgid via the `ja` entries of `game-content.json` (93 of 120 stages have no catalog entry and keep the Japanese name). `bindCoreState()` applies the persisted `app.lang` via `setLocale` and keeps it synced. `update_settings` is atomic (clone → save → commit). Baseline: `cargo test --workspace --no-fail-fast` passes **559 tests** (+4 `#[ignore]`); `nsh test` passes 546 + 4 skipped (11 TSX); `nsh check`/`nsh build` clean (1 pre-existing `core` dead-code warning).
- **NSH export layer is unconditional, not feature-gated:** `nsh check`/describe and host builds depend on app crates with default features only, so `#[cfg(feature = "nsh")]` registration compiles out and `nsh check` fails. `core` depends on `nsh-core` directly, like `avatar` (retarget the workspace dep if the CLI version changes — NSH requires all `nsh-*` crates from one version).
- **Phase stubs, by design:** `AndroidApkAssetStore` only exists behind `shared`'s `android-apk` feature (enabling it on Desktop warns `ndk-context` unused; JNI wiring is Phase 5); `audio::capture::android_permission` isolates Android `RECORD_AUDIO` JNI hooks (`nsh-core 0.9.0` has no `nsh::permissions::request`, only `nsh_core::mobile::open_app_settings`); `cargo xtask package` errors with a Phase 5 message; `getGameContent` is the Phase 1 msgid lookup (typed category/id resolver is Phase 4); `aarch64-linux-android` rustup target is not installed on this host yet.
- **Advisory clippy:** ~179 `pedantic` warnings (bounded `as` casts in timestamp/math/audio code, missing `# Errors` doc sections, `assert!(x.is_empty())`) are warn-only by policy; deny-level lints (`all`/`perf`/`redundant_clone`) must stay at zero.

## Architecture & domain facts that are easy to get wrong

- **No Web target:** `--target web` (`wasm32`) is intentionally dropped. Do not add `wasm32`, `web-sys`, WebAudio, IndexedDB, or `web.host` code.
- **NSH Rust macro & doc-comment rules:**
  - Native UI views use `#[native_components(windows|macos|linux|android)]` in a `"rust"` crate (NOT `#[nshm::component]`), consumed in TSX via `nativeComponent("ryza.avatarStage")`.
  - Every exported `#[module]`, `#[class]`, `#[component]`, prop, event, and `pub fn` **must** have a doc comment (used to generate `.nsh/types/`).
  - **Never** put doc comments on `#[module]` or `#[class]` `impl` blocks — NSH's proc macro rejects them as a compile error.
- **NSH manifest (`nsh.json`) & i18n rules:**
  - NSH builds Android APKs without Gradle and has **no** `noCompress`, `extensions`, `targets`, `ota.publicKey`, `packageName`, or `minSdk` keys. Keep `nsh.json` strictly schema-valid (`nsh check` must emit zero unknown-key warnings).
  - Omit `capabilities` and set `"android": { "usesCleartextTraffic": true }` so standalone builds can reach LAN `http://` Ollama/Whisper/TTS endpoints without a proxy.
  - `nsh/i18n` auto-loads `locales/*.yml` (`rust-i18n` dot keys + `%{name}` placeholders) and generates `.nsh/types/nsh/translations.d.ts`; there is no `createI18n`.
- **Windows Direct2D airspace & cross-platform `<AvatarStage/>` (`FramePresenter`):**
  - On **Windows**, NSH draws UI with Direct2D; `NativeComponent::window()` (child `HWND`) always sits *above* Direct2D and occludes chat, sheets, and dialogs. Windows **must** render via `NativeComponent::draw(&self, dc: &ID2D1DeviceContext, size)` using public-API double-buffered offscreen `wgpu` → `ID2D1Bitmap`.
  - On **Linux (GTK 4)**, `GtkDrawingArea` has no per-widget `raw-window-handle` for `wgpu::Surface`; present offscreen `wgpu` frames via `GdkMemoryTexture`.
  - Avoid brittle `wgpu_hal` (`D3D11On12`/`dmabuf`) internals; keep Windows/Linux behind the `FramePresenter` trait so zero-copy upgrades stay isolated.
  - On **macOS**, use direct `wgpu::Surface` on `NSView`/`CAMetalLayer`.
  - On **Android**, use `SurfaceView` with `setZOrderOnTop(false)` pinned full-screen behind NSH Views. On `surfaceDestroyed`, immediately drop `wgpu::Surface` and pause the ticker while keeping `wgpu::Device`, `wgpu::Queue`, textures, and Spine state alive; recreate `wgpu::Surface` on `surfaceCreated`.
- **Spine 4.2 & `.assets/` semantics:**
  - Legacy renders **two** Spine 4.2 skeletons: `scene` (background stage providing `sceneCharaRootBone` & `sceneMidBone`) and `avatar` (character rig), both with `Skeleton.yDown = false` (Y-up).
  - `.atlas` files omit `pma:true`, while PixiJS premultiplied straight-alpha PNGs on upload. `ext/avatar` **must premultiply RGB by A on CPU texture upload** and use premultiplied blend states, or dark edge fringes appear.
  - `.crf` is **not** the bundled asset format — it is strictly user-imported custom costume ZIPs (deflate-raw, ≤ 64 MB, single-page `.atlas`/`.png` + Spine `4.2.*` `.skel` + `_gesture.json`) stored under `data_dir()/outfits/`.
  - `nsfw` mode swaps the live atlas texture variant (`<base>.png` ↔ `<base>nsfw.png`) in-place without rebuilding the skeleton, and injects `screenFact()` into the LLM prompt.
- **Rim light (`rim.wgsl`) is a screen-space post-process:** Do not implement rim lighting as a per-mesh character shader. Use Pattern 1 2-pass Additive Overlay: Pass 1 MSAA `scene` + `avatar` → Pass 2 0.5× avatar silhouette into `rim_texture` → Pass 3 full-screen additive (`Src=One, Dst=One`) quad running standalone `rim.wgsl`.
- **633.5 MB asset delivery (`AssetStore`):** Never embed game assets with `include_bytes!` or NSH's `assets!()`, and never unpack APK assets into `cache_dir()` on first boot. Dev uses `FsAssetStore` (`./.assets/` on Desktop, `filesDir/assets` on Android); release Android reads `assets/ryza/**` directly via `AAssetManager` (`ndk_context::android_context()`).
- **Audio & `LipSyncBus`:** Custom 4-bus mixer (`BGM`, `Ambient`, `SFX`, `Voice`) on `cpal` + `symphonia` (`aac`, `isomp4`, `mp3`, `wav`, `vorbis`). Only the **Voice** bus RMS (plus `.env.json` recorded envelopes) writes to `shared::LipSyncBus` (`Arc<AtomicU32>`) so BGM/SFX never move the avatar's mouth. Request Android `RECORD_AUDIO` lazily on first voice activation through `audio::capture::MicPermissionGate` (`android_permission` JNI hooks + `nsh_core::mobile::open_app_settings` fallback; `nsh-core 0.9.0` has no `nsh::permissions::request`).
- **State & stream protocol:** Persist state as atomic versioned JSON files under `data_dir()/state/*.json` (no SQLite, no legacy SvelteKit save-format compat). Expose state to TSX via Rust-owned `Signal<T>` / `Memo<T>` (never a manual `"state:patch"` JSON bus). LLM stream uses unified `<think>` + Line-1 `[emotion:... attitude:...]` + `<state>` JSON delta.

## Rust conventions (best practices, tailored)

Source: Apollo GraphQL Rust Best Practices Handbook. Non-negotiables for this repo:

- **Borrow, don't clone:** parameters take `&str`/`&[T]`/`&T`; small `Copy` domain types (≤24 bytes, e.g. `TimeOfDay`, `AtlasVariant`, `BagSize`) pass by value. Clone only for ownership transfer, `Arc` sharing, or snapshots. No clones in loops — prefer `.iter()`/`.cloned()`/`.copied()` at the iterator end, and lazy `_else` combinators (`ok_or_else`, `unwrap_or_else`) over eager allocation.
- **Errors:** libraries (`shared`, `core`, `avatar`) use `thiserror` enums per module (`AssetError`, `StorageError`, `BundleError`) and propagate with `?`; `anyhow` is **binaries only** (`xtask`). No `unwrap()`/`expect()` outside tests (enforced warn-level by clippy; tests may unwrap freely per `clippy.toml`). Public `Result` functions should carry a `# Errors` doc section.
- **Dispatch:** static (generics) by default — the hot paths (render, audio callback, lip-sync) must stay monomorphized. `dyn Trait` trait objects only at asset/audio boundaries where heterogeneous impls genuinely coexist (`AssetStore` today); box at API boundaries, not internally.
- **Tests:** descriptive sentence names (`roll_pending_keeps_one_turn_overlap`), one behavior per test, shared setup but inline action/assertion (DAMP over DRY). Tests must not require `.assets/` — use `tempfile` dirs and small inline fixtures; guard any future asset-dependent test with `#[ignore]` + reason. Prefer `assert_eq!` with the actual value in the message over bare `assert!`.
- **Docs/comments:** `//` explains *why* (safety, legacy quirks with `legacy/` citations), `///` explains *what* for public API — and on NSH exports it literally becomes the TS type, so keep the first paragraph TS-facing and Rust-only notes under `# Rust`. No doc comments on `#[module]`/`#[class]` impl blocks (NSH rejects them). TODOs need a phase/issue reference, not bare `// TODO`.
- **Pointers/threading:** `unsafe` is warn-level in workspace lints — Phase 3 `wgpu`/platform code that needs it must carry `// SAFETY:` comments and keep `unsafe` out of `core`/`shared` entirely. Types crossing threads (`LipSyncBus`, asset stores) must be `Send + Sync` by construction, not by `unsafe impl`.

## Performance habits

- **Zero per-frame JS↔Native bridge crossings:** Never drive Spine bone transforms, gaze/blink interpolation, lip-sync RMS, or 60 Hz `VoiceToggle` mic meters through JS turns. Use `LipSyncBus` (`AtomicU32`) inside Rust and NSH `AnimatedRef` / `AnimatedValue` for 60 Hz UI meters.
- **Render hot path & frame pacing (`ext/avatar`):** Avoid per-frame heap allocations in vertex/index batching and draw-order submission; reuse vertex/index staging buffers across frames. Always pace to VSync (`PresentMode::Fifo` / compositor frame clock) with configurable `maxFps` (`60 | 120 | native`, default `native` on Desktop and `60` on Android via `ANativeWindow_setFrameRate` on API 30+) — never run uncapped (`PresentMode::Immediate`). Keep all controllers strictly `dt`-independent (`dt.min(0.05)`, exponential decay `1.0 - (-dt / tau).exp()`, `VecDeque` for gaze history).
- **Audio callback thread (`ext/core/src/audio/`):** Never allocate, lock a contended mutex, or do disk/network I/O inside the `cpal` output/input callback; communicate via lock-free ring buffers and atomics.
- **Android VRAM & RSS budget (`< 250 MB`):** Character atlases are `4096 × 2648..3148` (~44–52 MB RGBA8 each). On Android, enforce strict **single-outfit VRAM eviction** (unload outgoing atlas before uploading the next) and apply the optional **2048px cap** (in-pass 2×2 box downsample during CPU alpha-premultiply) on < 6 GB RAM devices.

## Rules

- **NEVER work or spawn subagents in a git worktree** — git-ignored `.assets/` (633.5 MB), `Config.toml`, and the `legacy/` symlink will be missing or broken there.
- **Never commit** `docs/superpowers/`, `.assets/`, `Config.toml`, `.nsh/`, release signing keys, or user runtime data.
- **Prefer modernized, simpler flows:** Aim for functional parity with `legacy/`, not data-format compatibility. Adopting cleaner schemas or simplified flows that invalidate legacy formats is encouraged whenever functional parity is preserved.
- **Read `.agents/skills/nsh/SKILL.md`** before creating or modifying NSH Rust modules, native components, `nsh.json`, or TSX views.
- **Consider splitting a source file into sub-modules once it exceeds 2K LoC** (defer splits outside the current phase plan unless explicitly scoped).
- **Commit only on the branch in use**; push, merge, or open PRs only when asked.
- **Stay strictly within phase-plan scope** when executing `docs/superpowers/plans/`; if a real NSH API, `rusty_spine` detail, or `legacy/` behaviour contradicts the plan, stop with concrete evidence and update the spec/plan before proceeding.
- **Cite `legacy/` evidence** by file path and symbol/line (e.g. `legacy/src/lib/avatar/engine/avatar-engine.ts`) when porting behaviour or documenting an intentional deviation.
- **Update this file in the same commit** whenever a change alters workspace layout, commands, architectural invariants, or the known-failing test list.
- **Defer non-scoped refactors and optimizations:** do not mix opportunistic cleanup into a phase implementation commit; record follow-ups cleanly instead.
