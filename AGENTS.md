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
| `Cargo.toml` | Rust workspace root (`xtask`, `ext/shared`, `ext/state`, `ext/core`, `ext/avatar`) |
| `nsh.json` | Native Shell manifest (`id`, `entry`, `rust`, `window`, `android`, `theme`, `updater`, `watch`) |
| `xtask/` | Pure-Rust tooling: `import-legacy`, `migrate-locales`, `push-assets-android`, `package`, `check-nsh` |
| `ext/shared/` | Internal Rust path crate (not exported to TSX): `AssetStore`, `LipSyncBus`, shared domain enums, `diag` (error/HTTP trace logging) |
| `ext/state/` | Internal Rust path crate (lib `ryza_state`, not exported to TSX): pure domain state stores + `storage` (atomic JSON `JsonStore`); no NSH. `core` re-exports it as `crate::state` / `crate::storage` |
| `ext/core/` | `#[native_module("core")]`: store wiring/snapshots over `ext/state`, AI streaming/parsers, TTS/STT, 4-bus `cpal`+`symphonia` audio, `RyzaTalk` turn bridge, `RyzaRpg` (world/quests/daily/welcome/customization) and `RyzaJournal` (history/memory/alarm edits) |
| `ext/avatar/` | `#[native_module("avatar")]` + `nsh-gpu` `gpu_renderer`: `"ryza.avatarStage"`, dual `rusty_spine` 4.2, 2-pass `wgpu` 30 + `rim.wgsl`, `AvatarGpuRenderer` + engine thread, `.crf` custom outfits |
| `src/` | NSH TSX UI (`App.tsx`, `ui/` styled controls over `nsh/base` incl. `Popover`, plus `motion.ts` motion tokens (durations, easings, press/field class recipes, reveal motions), `state/` (`game-loop.ts` Rust-bound snapshots, `views.ts` ephemeral UI state, `live-query.ts`, `alarm-clock.ts`), `components/` (`AvatarStage`, `talk/`: `DialogueBox`, `ChatLog`, `ModePopover`, `chat-rows`, `dialogue-turns`, `replay`; `shell/`: `AppShell`, `TopBar`, `RailMenu`, `Sidebar`, `ViewSheetHost`, `QuickSheetHost`, `StudioDock` (character adjust and costumes in the dialogue box's place), `CostumePicker`, `PhotoControls`, `TopLayer` (toasts + FX on the topmost native layer), `hud.ts`, `layout.ts`; `fx/`, `sheets/`, `overlays/`), `loop/` (`TalkLoop`, typewriter), `views/` (7 routes + registry, sheet-hosted), `testing/` headless harnesses + tests, `i18n/`) |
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
cargo xtask check-nsh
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
- **NSH version preflight:** `cargo xtask check-nsh` fails when `nsh --version` differs from any crates.io `nsh-*` crate in `Cargo.lock` or `.nsh/rust-describe/Cargo.lock` (nshm listed in `nsh.lock` and path crates are exempt). Run it before `nsh check` and in CI.
- **When an NSH release lands:** run `nsh upgrade` first, then set `nsh-core = "=<ver>"` (root `Cargo.toml`) and `nsh-gpu = "=<ver>"` (`ext/avatar/Cargo.toml`), `cargo update -p nsh-core`, delete `.nsh/rust-describe/Cargo.lock` if it still lists the old version, and re-run `cargo xtask check-nsh`. Third-party nshm (`nsh-icon` 0.2.5: `nsh-core >=0.7`) have open-ended requirements, so a CLI older than the newest crates.io release resolves a second `nsh-core` and breaks the build even with no change here — upgrade the CLI promptly, on every machine and CI.
- **Release packaging (offline 633.5 MB assets):**
  - `cargo xtask package --target <windows|macos|linux|android>` — runs `nsh package`, then injects `.assets/**` (`ZIP Stored` 0% compression + `zipalign -p 4` + `apksigner` on Android; side-by-side `assets/` on Desktop).
- **Asset-free tests & CI:** Unit/integration tests in `shared`, `state`, `core`, and `avatar` must use small tracked fixtures rather than assuming `.assets/` is present on disk; guard tests that require `.assets/` with an explicit check or `#[ignore]`.
- **Dev provider seeding:** `Config.toml` is only read in debug builds (`#[cfg(debug_assertions)]`) to seed missing providers into `data_dir()/state/config.json`. It is never bundled in releases.
- **Without `--no-fail-fast`**, cargo stops at the first failing test binary and hides later failures.

### Current baseline & pending work

Compare against this list before blaming a change. Update it in place (replace superseded counts/status rather than appending phase logs).

- **Verified baseline (Phases 1–4.4b + B-001/B-002 landed):**
  - `cargo test --workspace --no-fail-fast`: **684 passed** (+13 `#[ignore]` real-`.assets/` tests; 10 `avatar` `.assets/` tests also verified passing).
  - `nsh test`: **671 tests — 658 passed, 0 failed, 13 skipped** (TSX suites: `dialogue`, `overlays-sheets`, `settings`, `shell`, `talk-loop`, `turn-events`, `views-state`, `views`).
  - `cargo clippy --workspace --all-targets --all-features --locked`: **0 errors**, ~160 advisory `pedantic` warnings (casts, `missing_errors_doc`, style; `avatar`: 0).
  - `nsh check` / `nsh build`: clean on NSH `0.10.1`.
  - **Known noise / flakiness:** `nsh-base 0.10.1` fixed `Tab` (`Segmented`) `roving.rs`; `Toast` (`toast/root.rs::announce_once`) still writes `global::<Moves>()` in its component body when `accessibilityLabel` is set, so `ToastHost` omits `accessibilityLabel` and `toast.show` announces via `RyzaCore.announce` (`announce_for_accessibility`) for zero warnings.
- **Landed scope:**
  - `ext/shared` + `ext/core`: workspace (`edition = 2024`, MSRV `1.100`), `xtask`, `AssetStore`, `LipSyncBus::global()`, 11 atomic JSON stores + `RyzaCore` (`Signal<T>` snapshots for every store; secrets never enter `ConfigSnapshot`), `RyzaAi` (streaming/parsers/LRU translator), `RyzaAudio` (4-bus mixer, VAD/STT, `bind_mic_level`), TTS queue/cache/6-locale voicebank, speech line preparation (`tts/prepare.rs` + `tts/cues.rs`) + exact replay (`RyzaTalk.replayEntry`), `RyzaTalk`, `RyzaRpg`, `RyzaJournal`, `RyzaSettings`.
  - `ext/avatar`: dual `rusty_spine` 4.2 loader, CPU PMA + `wgpu` 30 2-pass + `rim.wgsl` renderer, `.crf` store, trait-abstracted `dt`-independent controllers + `BB_*` hit-testing, `AvatarEngine` (`!Send` Spine engine thread producing recycled `Send` `FrameSnapshot`s via `FrameMailbox` + waker-driven `FramePacer`) + `AvatarGpuRenderer` (`nsh_gpu::GpuRenderer` registered as `"ryza.avatarStage"`), `RyzaAvatar` (`.crf` store + `sendCommand`/`sendPointer`/`sendWheel` via `StageRegistry`).
  - `src/`: `AppShell` (single `<AvatarStage/>` over `gpuView`, VN `DialogueBox` over a bottom vignette (reply area up to 3 lines, growing/shrinking via `LayoutAnimation`), modal view sheets bottom/right by width, overlay `Sidebar`, right `RailMenu`, hide-HUD photo mode via `AnimatedValue`s (avatar stays tappable; top-right icon buttons toggle the studio and restore the HUD), bottom `StudioDock` (expression/motion/costume/display tabs — the costume tab is a horizontal grid of portrait cards with lazily loaded `RyzaRpg.skinPreview` data-URI previews, import and delete — plus stand/sit and camera reset; swaps with the dialogue box in either mode; pan/zoom live on the stage), Back/Next paging the whole session with a ≤5-dot window, `ChatLog` overlay, `ModePopover`), `ui/` (`Icon` via `nsh-icon`/`nsh-icon-lucide`, `Button`, `Sheet`, `Dialog`, `Popover`, `Switch`, `Segmented`, `Slider`, `TextField`, `Select`, `Disclosure`, `Markdown`, `Progress`), pull-based `TalkLoop` (`TurnEvents`; turns outlive unmounted views) + `VoiceToggle`, 7 sheet-hosted routes (`world`, `quest`, `daily`, `welcome`, `memory`, `alarm`, `settings` — `SettingsView` has 7 tabs; `LlmConnectionFields` serves both the main LLM and the translator, `ModelField` swaps typing for a picker once models are fetched, `ApiKeyField` holds every key draft), 4 quick sheets (`QuickSheetHost`: status, inv, npc, lang), 6 overlays (`OverlayHost` + `ConfirmOverlay`), `<Canvas>` FX (`ConfettiCanvas`/`FireCanvas`).
- **Pending / intentional stubs & non-ported legacy features:**
  - **Phase 5 / stubs:** `AndroidApkAssetStore` is behind `shared`'s `android-apk` feature (JNI wiring pending); `audio::capture::android_permission` isolates Android `RECORD_AUDIO` JNI hooks; `cargo xtask package` errors with a Phase 5 message; `aarch64-linux-android` rustup target is not installed on this host yet; startup overlay boot helper (`title`/`prologue`/`onboarding` currently only open via explicit `showOverlay(...)`); `getGameContent` is the Phase 1 msgid lookup.
  - **Follow-ups:** the renderer binds one atlas per rig (all bundled & `.crf` atlases are single-page).
  - **Intentionally not ported:** legacy 9-question onboarding (replaced by 3-step wizard), voiced prologue audio, bag upgrades, bag/ship-part counters, `openai-speech` TTS provider / manual `provider_style` (unified OpenAI-compatible TTS with `/models` probe).
- **Critical implementation gotchas:**
  - **Pins & NSH exports:** `rusty_spine` is pinned to the `manot40/rusty_spine` fork (`main` `00eb55f`, carrying upstream PR #44's heap-buffer-overflow fix plus the allocation-free `CombinedDrawBuffer` / `combined_renderables_into` API); `core` uses `cpal 0.18` (shares `windows 0.62` cleanly with `wgpu 30`); NSH CLI, `nsh-core`, and `nsh-gpu` are pinned to `=0.10.1`. Keep NSH exports unconditional (not `#[cfg(feature = "nsh")]`) because `nsh check`/describe compiles default features only.
  - **GPU / `ext/avatar`:** Production `<AvatarStage/>` uses NSH's shared GPU device via `nsh-gpu` (`AvatarGpuRenderer`); headless GPU unit tests use `renderer::test_gpu::gpu()` (one `LazyLock<wgpu::Instance>`) so parallel debug tests never trip `libvulkan.so`'s `vkSetDebugUtilsObjectNameEXT` race. Four `#[expect(unsafe_code)]` blocks (with `// SAFETY:`) wrap `rusty_spine` world-vertex/`set_attachment(None)`/`mixBlend`; `platform/gpu.rs` has zero `unsafe`. `_gesture.json` uses lenient-number serde (bundled `MotionGroups` store numbers as strings). The rigs' `control_roll_*` bones tilt when moved along X (rotating them does nothing), positive look pitch is up, and the eyes counter-turn by themselves when the head aims (`lookAtUser` needs no eye offset). `.env.json` envelopes are plain RMS, so they go through the same dB map as live voice. `MixDurationPoses` list only keyed bones (the rest sit at `setupPose`), and `boundsHeight` is the rig's full height, which `mixDurationSaturationRatio` scales. Scene `light.color` is `0xAARRGGBB` and must stay `u32` (`f32` rounds the blue away); `rimOpacity` is the glow at the lit edge, falling off as `(1 - d / rimGlowWidth) ^ rimGlowPower` (legacy averaged the taps, which made the rim nearly invisible). Scene `constraintOverrides` equal the skeletons' own setup mixes, so they are not applied. `state::config::outfit_id` strips `_01`/`_99` posture suffixes only from bundled `crf_skn_*` ids (imported `.crf` ids stay verbatim).
  - **Headless `gpuView` testing:** `nsh-testing 0.10.1`'s `app.nativeEvent(...)` only accepts `nativeComponent`, not `gpuView`; headless tests simulate `variantMiss` via `views-harness.tsx`'s `probe-variant-miss` host event.
  - **Core state & locales:** `ensure_initialized` is per-runtime (`StoresLoaded` global), not a process `Once`, because `global::<T>()` signals belong to one engine. Route all store mutations through `nsh_exports::transact` (clone → persist changed → commit & republish snapshots, live mixer volumes and `publish_derived`). An unreadable state file is moved to `<name>.json.bad` before defaults replace it. Exported bundles carry no API keys; an import keeps a stored key only while its endpoint URL is unchanged (`Settings::keep_api_keys`). `locales/*.yml` contain hand-added `shell.*`, `talk.*`, `rpg.*`, and `settings.*` keys — re-running `migrate-locales` would drop them. Stage, quest and item names localize via the `gamecontent` section of `locales/*.yml` (compiled into `core`; Japanese canonical names map back through `ja` entries, 93/120 stages keep Japanese). `TRAVEL_COST = 1` stamina (waived under cheat; legacy was free); cheat mode opens all areas (`sailed || cheat`, leaving `game.sailed` untouched).
  - **Headless testing (`nsh test`):** `audio::HeadlessAudio` (`ryza-audio` fake) avoids opening a real `cpal` device (real streams in engine TLS abort teardown); query counts with `app.fake("ryza-audio", "counts")`. Headless engines lack `data_dir()`, falling back to `./.ryza-data/state` (`core`) and `./.ryza-data` (`avatar` `.crf`, parent of `$RYZA_DATA_DIR`). Because test files run in parallel, tests persisting state must isolate via `RyzaCore.useTestDataDir(dir)` (`host.params.dataDir`; rejects if real `data_dir()` exists) and call `RyzaSettings.resetAllState()` when debug `Config.toml` seeding would interfere. Drive sliders by dragging the thumb's accessibility label (track presses don't move them); close modal `Sheet`s with `app.drag("id:quick-sheet", { y: 500 })` (or `id:view-sheet`); tests that exercise hardware back via `app.back()` open the harness with `platform: "android"`. Harness probes rendered under a modal `Sheet` are unreachable — drive state probes via `host.on(...)` + `app.host.send(...)`. View/quick sheets, the sidebar and overlays (`OverlayFrame` is a `nsh/base` `Dialog`) each sit on a native layer above the root view, so anything that must show over them renders on the topmost layer: toasts and the FX canvases go through `TopLayerFx` (one per layer, only the topmost renders). Headless `app.press` checks only whether another view covers the target, not the target's own `pointerEvents`. An `AnimatedValue` or signal written every frame while idle keeps the engine from going quiet and makes every `nsh test` step wait out a 2 s settle cap — bind meters only while active. The shell idle guard asserts zero `commits`/`ops` deltas over a 500 ms window after a 300 ms settle (visible HUD in `shell.test.tsx`, plus the hidden-HUD motions in the hide-HUD test).

## Architecture & domain facts that are easy to get wrong

- **No Web target:** `--target web` (`wasm32`) is intentionally dropped. Do not add `wasm32`, `web-sys`, WebAudio, IndexedDB, or `web.host` code.
- **NSH Rust macro & doc-comment rules:**
  - GPU views implement `nsh_gpu::GpuRenderer`, registered via `registry.gpu_renderer("ryza.avatarStage", ...)` inside `#[native_module("avatar")]` and consumed in TSX via `gpuView("ryza.avatarStage", ...)`.
  - Every exported `#[module]`, `#[class]`, `#[component]`, prop, event, and `pub fn` **must** have a doc comment (used to generate `.nsh/types/`).
  - **Never** put doc comments on `#[module]` or `#[class]` `impl` blocks — NSH's proc macro rejects them as a compile error.
- **NSH manifest (`nsh.json`) & i18n rules:**
  - NSH builds Android APKs without Gradle and has **no** `noCompress`, `extensions`, `targets`, `ota.publicKey`, `packageName`, or `minSdk` keys. Keep `nsh.json` strictly schema-valid (`nsh check` must emit zero unknown-key warnings).
  - Omit `capabilities` and set `"android": { "usesCleartextTraffic": true }` so standalone builds can reach LAN `http://` Ollama/Whisper/TTS endpoints without a proxy.
  - `nsh/i18n` auto-loads `locales/*.yml` (`rust-i18n` dot keys + `%{name}` placeholders) and generates `.nsh/types/nsh/translations.d.ts`; there is no `createI18n`.
- **Cross-platform `<AvatarStage/>` via `nsh-gpu` (`AvatarGpuRenderer`):**
  - `<AvatarStage/>` is hosted by `nsh-gpu` (`gpuView("ryza.avatarStage")`), which gives zero-copy D3D12→D3D11 shared textures on **Windows** (drawn as Direct2D bitmaps under NSH UI — solving Direct2D airspace and maximized-window readback bottlenecks), `IOSurface` sublayers on **macOS**, `TextureView` on **Android**, and `GdkMemoryTexture` on **Linux**, with automatic pausing when hidden/minimized.
  - Because `rusty_spine` is `!Send` while `nsh_gpu::GpuRenderer` is `Send + 'static`, `AvatarEngine` runs on a dedicated engine thread (`ext/avatar/src/platform/gpu.rs`) that uploads atlases through the shared `AtlasTextureUploader` (`wgpu::Device`/`Queue`/`BindGroup` are `Clone + Send + Sync`) and publishes recycled `FrameSnapshot`s into `FrameMailbox`, waking NSH via `GpuWaker::wake()`.
  - `AvatarGpuRenderer` builds `AvatarRenderer` pipelines for `frame.format()` (`Rgba8Unorm` or `Bgra8Unorm`) and rebuilds if the format changes. Commands and pointer/wheel events from TSX route synchronously through `RyzaAvatar` (`sendCommand`, `sendPointer`, `sendWheel`) to `StageRegistry` keyed by `stageId`.
- **Spine 4.2 & `.assets/` semantics:**
  - Legacy renders **two** Spine 4.2 skeletons: `scene` (background stage providing `sceneCharaRootBone` & `sceneMidBone`) and `avatar` (character rig), both with `Skeleton.yDown = false` (Y-up).
  - `.atlas` files omit `pma:true`, while PixiJS premultiplied straight-alpha PNGs on upload. `ext/avatar` **must premultiply RGB by A on CPU texture upload** and use premultiplied blend states, or dark edge fringes appear.
  - `.crf` is **not** the bundled asset format — it is strictly user-imported custom costume ZIPs (deflate-raw, ≤ 64 MB, single-page `.atlas`/`.png` + Spine `4.2.*` `.skel` + `_gesture.json`) stored under `data_dir()/outfits/`.
  - `nsfw` mode swaps the live atlas texture variant (`<base>.png` ↔ `<base>nsfw.png`) in-place without rebuilding the skeleton, and injects `screenFact()` into the LLM prompt.
- **Rim light (`rim.wgsl`) is a screen-space post-process:** Do not implement rim lighting as a per-mesh character shader. Use Pattern 1 2-pass Additive Overlay: Pass 1 MSAA `scene` + `avatar` → Pass 2 0.5× avatar silhouette into `rim_texture` → Pass 3 full-screen additive (`Src=One, Dst=One`) quad running standalone `rim.wgsl`.
- **633.5 MB asset delivery (`AssetStore`):** Never embed game assets with `include_bytes!` or NSH's `assets!()`, and never unpack APK assets into `cache_dir()` on first boot. Dev uses `FsAssetStore` (`./.assets/` on Desktop, `filesDir/assets` on Android); release Android reads `assets/ryza/**` directly via `AAssetManager` (`ndk_context::android_context()`).
- **Audio & `LipSyncBus`:** Custom 4-bus mixer (`BGM`, `Ambient`, `SFX`, `Voice`) on `cpal` + `symphonia` (`aac`, `isomp4`, `mp3`, `wav`, `vorbis`). Only the **Voice** bus RMS (plus `.env.json` recorded envelopes) writes to `shared::LipSyncBus` (`Arc<AtomicU32>`) so BGM/SFX never move the avatar's mouth. Request Android `RECORD_AUDIO` lazily on first voice activation when `audio::capture::open_mic` runs (the `android_permission` JNI hooks; `nsh-core 0.10.1` has no `nsh::permissions::request`). The bundled `.m4a` files carry AAC priming/padding, so `decoder.rs` trims by their `iTunSMPB` tag; without it every loop has a 64 ms gap. Ambience clips follow the background scene's index in the sorted scene list (`audio/scene.rs`), not the stage id's digits; places without a night recording use the day one. Recorded clips carry their `.env.json` envelope on the `Clip`; live speech uses the measured RMS. `mixer_control()` reopens a lost output device, and the callback never frees a clip (`CommandQueue` keeps them). The STT language is `app.lang`. Barge-in is not implemented (the mic is muted while the Voice bus speaks), so `app.barge_in` is stored but has no switch.
- **Speech line preparation:** the whole reply passes `tts/prepare.rs` once (translator LLM: translate when reply ≠ `tts.lang`, enrich when equal and the engine reads inline cues from `tts/cues.rs`; falls back to the plain line) before synthesis. The model gets the turn (`<player>` message + `<line>` with its `*actions*`) and answers `feeling|line`; that feeling replaces the avatar's emotion tag for cues and the engine's style parameters, because the tag is coarse and may be stale. `translatorLLM.reasoning` (default `low`) sets how much the translator thinks: OpenRouter `effort`, Gemini token budget, Ollama off up to `low` and model default above; other providers ignore it. The token limit includes room for it. The main chat sends no reasoning setting. `run_reply_speech` is prepare → synth → play and returns the played clip's digest, stored on the reply's `HistoryEntry.voiceClips`; `RyzaTalk.replayEntry` replays it exactly. Speech language = `tts.lang` (auto → reply language), not `voice.lang`.
- **State & stream protocol:** Persist state as atomic versioned JSON files under `data_dir()/state/*.json` (no SQLite, no legacy SvelteKit save-format compat). Expose state to TSX via Rust-owned `Signal<T>` / `Memo<T>` (never a manual `"state:patch"` JSON bus). Tags the reply's Line-1 omits (or misnames beyond the known aliases) keep the avatar's current ones, including one the player picked in the studio. LLM stream uses unified `<think>` + Line-1 `[emotion:... attitude:...]` + `<state>` JSON delta.

## Rust conventions (best practices, tailored)

Source: Apollo GraphQL Rust Best Practices Handbook. Non-negotiables for this repo:

- **Borrow, don't clone:** parameters take `&str`/`&[T]`/`&T`; small `Copy` domain types (≤24 bytes, e.g. `TimeOfDay`, `AtlasVariant`, `BagSize`) pass by value. Clone only for ownership transfer, `Arc` sharing, or snapshots. No clones in loops — prefer `.iter()`/`.cloned()`/`.copied()` at the iterator end, and lazy `_else` combinators (`ok_or_else`, `unwrap_or_else`) over eager allocation.
- **Errors:** libraries (`shared`, `state`, `core`, `avatar`) use `thiserror` enums per module (`AssetError`, `StorageError`, `BundleError`) and propagate with `?`; `anyhow` is **binaries only** (`xtask`). No `unwrap()`/`expect()` outside tests (enforced warn-level by clippy; tests may unwrap freely per `clippy.toml`). Public `Result` functions should carry a `# Errors` doc section.
- **Dispatch:** static (generics) by default — the hot paths (render, audio callback, lip-sync) must stay monomorphized. `dyn Trait` trait objects only at asset/audio boundaries where heterogeneous impls genuinely coexist (`AssetStore` today); box at API boundaries, not internally.
- **Tests:** descriptive sentence names (`roll_pending_keeps_one_turn_overlap`), one behavior per test, shared setup but inline action/assertion (DAMP over DRY). Tests must not require `.assets/` — use `tempfile` dirs and small inline fixtures; guard any future asset-dependent test with `#[ignore]` + reason. Prefer `assert_eq!` with the actual value in the message over bare `assert!`.
- **Docs/comments:** `//` explains *why* (safety, legacy quirks with `legacy/` citations), `///` explains *what* for public API — and on NSH exports it literally becomes the TS type, so keep the first paragraph TS-facing and Rust-only notes under `# Rust`. No doc comments on `#[module]`/`#[class]` impl blocks (NSH rejects them). TODOs need a phase/issue reference, not bare `// TODO`.
- **Pointers/threading:** `unsafe` is warn-level in workspace lints — Phase 3 `wgpu`/platform code that needs it must carry `// SAFETY:` comments and keep `unsafe` out of `core`/`shared` entirely. Types crossing threads (`LipSyncBus`, asset stores) must be `Send + Sync` by construction, not by `unsafe impl`.

## Performance habits

- **Zero per-frame JS↔Native bridge crossings:** Never drive Spine bone transforms, gaze/blink interpolation, lip-sync RMS, or 60 Hz `VoiceToggle` mic meters through JS turns. Use `LipSyncBus` (`AtomicU32`) inside Rust and NSH `AnimatedRef` / `AnimatedValue` for 60 Hz UI meters.
- **Render hot path & frame pacing (`ext/avatar`):** Avoid per-frame heap allocations in vertex/index batching and draw-order submission; reuse `SpineBatcher`/`FrameSnapshot` staging buffers across frames. `AvatarGpuRenderer::animating()` returns `false` and the engine thread paces frames via `FramePacer` + `GpuWaker::wake()` gated on `StageMsg::Consumed(seq)` (`60 | 120 | native`, default `native` on Desktop and `60` on Android), automatically idling at 0% CPU/GPU while hidden or minimized. Keep all controllers strictly `dt`-independent (`dt.min(0.05)`, exponential decay `1.0 - (-dt / tau).exp()`, `VecDeque` for gaze history).
- **Audio callback thread (`ext/core/src/audio/`):** Never allocate, lock a contended mutex, or do disk/network I/O inside the `cpal` output/input callback; communicate via lock-free ring buffers and atomics.
- **Android VRAM & RSS budget (`< 250 MB`):** Character atlases are `4096 × 2648..3148` (~44–52 MB RGBA8 each). On Android, enforce strict **single-outfit VRAM eviction** (unload outgoing atlas before uploading the next) and apply the optional **2048px cap** (in-pass 2×2 box downsample during CPU alpha-premultiply) on < 6 GB RAM devices. Every PNG edge is hard-capped at `MAX_ATLAS_DIM` (8192, checked on the IHDR before allocating and at `.crf` import), and uploads are further capped to the device's `max_texture_dimension_2d` (`AtlasTextureUploader::clamp_max_dim`). Android renders Pass 1 at `SAMPLE_COUNT = 1` (no MSAA; TBDR resolve cost). While `hidden`, `AvatarEngine::step` parks the avatar: placement and the animation state keep advancing, but gaze, lip-sync, pose and physics are skipped; the first visible step runs `Physics::Reset` so revealing never whips hair/cloth.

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
