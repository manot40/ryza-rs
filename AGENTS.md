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
| `Cargo.toml` | Rust workspace root (`xtask`, `ext/ryza-shared`, `ext/ryza-core`, `ext/ryza-avatar`) |
| `nsh.json` | Native Shell manifest (`id`, `entry`, `rust`, `window`, `android`, `theme`, `updater`, `watch`) |
| `xtask/` | Pure-Rust tooling: `import-legacy`, `migrate-locales`, `push-assets-android`, `package` |
| `ext/ryza-shared/` | Internal Rust path crate (not exported to TSX): `AssetStore`, `LipSyncBus`, shared domain enums |
| `ext/ryza-core/` | `#[native_module("ryza-core")]`: atomic JSON state stores, AI streaming/parsers, TTS/STT, 4-bus `cpal`+`symphonia` audio |
| `ext/ryza-avatar/` | `#[native_module("ryza-avatar")]` + `#[native_components(...)]`: `"ryza.avatarStage"`, dual `rusty_spine` 4.2, 2-pass `wgpu` + `rim.wgsl`, `FramePresenter`, `.crf` custom outfits |
| `src/` | NSH TSX UI (`App.tsx`, `state/`, `loop/`, `components/`, `views/`, `i18n/`) |
| `locales/` | Committed `rust-i18n` YAML catalogs (`en.yml`, `id.yml`, `ja.yml`, `zh.yml`) auto-loaded by `nsh/i18n` |
| `.assets/` | Git-ignored 633.5 MB raw Spine 4.2 rigs/scenes, `.m4a`/`.wav` audio, `.env.json` lip-sync, world maps, `_index/` |
| `Config.toml` | Git-ignored dev-only provider presets (read only under `#[cfg(debug_assertions)]`) |
| `.nsh/` | Auto-generated NSH types (`.nsh/types/`), runners, and build outputs (git-ignored) |
| `.agents/skills/nsh/` | Local Native Shell skill & coding guides — read before editing NSH code or `nsh.json` |
| `legacy/` | Symlink to `../ryza` (reference & one-time `xtask` import source; ignored by `nsh` watch) |
| `docs/superpowers/` | Architecture spec (`specs/`), independent review (`reviews/`), and 5 phase plans (`plans/`) (local only; never commit) |

## Commands (run at repo root)

```
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings -D clippy::perf
cargo test --workspace --no-fail-fast
nsh check
nsh dev
nsh dev --target android
```

- **One-time migration & dev asset sync:**
  - `cargo xtask import-legacy --from ./legacy` — copies `.assets/` (633.5 MB) and starter `Config.toml`.
  - `cargo xtask migrate-locales --from ./legacy` — converts `legacy/src/locales/*.po` to `locales/{en,id,ja,zh}.yml`.
  - `cargo xtask push-assets-android` — one-time `adb push --sync` of `.assets/` to Android `filesDir/assets` (keeps dev APK ~15 MB).
- **Release packaging (offline 633.5 MB assets):**
  - `cargo xtask package --target <windows|macos|linux|android>` — runs `nsh package`, then injects `.assets/**` (`ZIP Stored` 0% compression + `zipalign -p 4` + `apksigner` on Android; side-by-side `assets/` on Desktop).
- **Asset-free tests & CI:** Unit/integration tests in `ryza-shared`, `ryza-core`, and `ryza-avatar` must use small tracked fixtures rather than assuming `.assets/` is present on disk; guard tests that require `.assets/` with an explicit check or `#[ignore]`.
- **Dev provider seeding:** `Config.toml` is only read in debug builds (`#[cfg(debug_assertions)]`) to seed missing providers into `data_dir()/state/config.json`. It is never bundled in releases.
- **Without `--no-fail-fast`**, cargo stops at the first failing test binary and hides later failures.

### Known failing / pending baseline

Compare against this list before blaming a change. Update it as phases land or issues are fixed.

- **Pre-Phase 1 bootstrap:** Workspace crates (`Cargo.toml`, `xtask`, `ext/*`, `src/`, `nsh.json`) are not created yet; execute `docs/superpowers/plans/2026-12-15-phase-1-plan-workspace-core-state-i18n.md` first.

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
  - `.atlas` files omit `pma:true`, while PixiJS premultiplied straight-alpha PNGs on upload. `ext/ryza-avatar` **must premultiply RGB by A on CPU texture upload** and use premultiplied blend states, or dark edge fringes appear.
  - `.crf` is **not** the bundled asset format — it is strictly user-imported custom costume ZIPs (deflate-raw, ≤ 64 MB, single-page `.atlas`/`.png` + Spine `4.2.*` `.skel` + `_gesture.json`) stored under `data_dir()/outfits/`.
  - `nsfw` mode swaps the live atlas texture variant (`<base>.png` ↔ `<base>nsfw.png`) in-place without rebuilding the skeleton, and injects `screenFact()` into the LLM prompt.
- **Rim light (`rim.wgsl`) is a screen-space post-process:** Do not implement rim lighting as a per-mesh character shader. Use Pattern 1 2-pass Additive Overlay: Pass 1 MSAA `scene` + `avatar` → Pass 2 0.5× avatar silhouette into `rim_texture` → Pass 3 full-screen additive (`Src=One, Dst=One`) quad running standalone `rim.wgsl`.
- **633.5 MB asset delivery (`AssetStore`):** Never embed game assets with `include_bytes!` or NSH's `assets!()`, and never unpack APK assets into `cache_dir()` on first boot. Dev uses `FsAssetStore` (`./.assets/` on Desktop, `filesDir/assets` on Android); release Android reads `assets/ryza/**` directly via `AAssetManager` (`ndk_context::android_context()`).
- **Audio & `LipSyncBus`:** Custom 4-bus mixer (`BGM`, `Ambient`, `SFX`, `Voice`) on `cpal` + `symphonia` (`aac`, `isomp4`, `mp3`, `wav`, `vorbis`). Only the **Voice** bus RMS (plus `.env.json` recorded envelopes) writes to `ryza_shared::LipSyncBus` (`Arc<AtomicU32>`) so BGM/SFX never move the avatar's mouth. Request Android `RECORD_AUDIO` lazily via `nsh::permissions::request` on first voice activation.
- **State & stream protocol:** Persist state as atomic versioned JSON files under `data_dir()/state/*.json` (no SQLite, no legacy SvelteKit save-format compat). Expose state to TSX via Rust-owned `Signal<T>` / `Memo<T>` (never a manual `"state:patch"` JSON bus). LLM stream uses unified `<think>` + Line-1 `[emotion:... attitude:...]` + `<state>` JSON delta.

## Performance habits

- **Zero per-frame JS↔Native bridge crossings:** Never drive Spine bone transforms, gaze/blink interpolation, lip-sync RMS, or 60 Hz `VoiceToggle` mic meters through JS turns. Use `LipSyncBus` (`AtomicU32`) inside Rust and NSH `AnimatedRef` / `AnimatedValue` for 60 Hz UI meters.
- **Render hot path & frame pacing (`ext/ryza-avatar`):** Avoid per-frame heap allocations in vertex/index batching and draw-order submission; reuse vertex/index staging buffers across frames. Always pace to VSync (`PresentMode::Fifo` / compositor frame clock) with configurable `maxFps` (`60 | 120 | native`, default `native` on Desktop and `60` on Android via `ANativeWindow_setFrameRate` on API 30+) — never run uncapped (`PresentMode::Immediate`). Keep all controllers strictly `dt`-independent (`dt.min(0.05)`, exponential decay `1.0 - (-dt / tau).exp()`, `VecDeque` for gaze history).
- **Audio callback thread (`ext/ryza-core/src/audio/`):** Never allocate, lock a contended mutex, or do disk/network I/O inside the `cpal` output/input callback; communicate via lock-free ring buffers and atomics.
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
