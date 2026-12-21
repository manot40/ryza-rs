//! Platform-independent stage plumbing: props, commands, events, frame pacing, pointer
//! gestures, snapshot mailbox, stage command registry, and (when a GPU adapter exists)
//! [`AvatarGpuRenderer`].

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use nsh_gpu::{
    GpuContext as NshGpuContext, GpuEvent, GpuFrame, GpuFrameParts, GpuRenderer, GpuWaker,
};
use serde_json::json;
use shared::{AtlasVariant, TimeOfDay};

use super::*;
use crate::engine::{EngineError, LoadedScene, RigSource};
use crate::renderer::texture::AtlasTextureUploader;
use crate::renderer::{FrameSnapshot, GpuContext};
use crate::spine_rig::SpineRig;

// ---------------------------------------------------------------------------
// StageProps
// ---------------------------------------------------------------------------

#[test]
fn props_default_to_the_documented_values() {
    let props = StageProps::default();

    assert_eq!(props.skin_id, None);
    assert_eq!(props.atlas_variant, AtlasVariant::Default);
    assert_eq!(props.emotion.as_str(), "neutral");
    assert_eq!(props.attitude.as_str(), "agree");
    assert_eq!(props.time_of_day, TimeOfDay::Aft);
    assert!(props.rim_enabled && props.interactive && !props.hidden && !props.low_ram_texture_cap);
    assert_eq!(props.max_fps, MaxFps::platform_default());
}

#[test]
fn setting_a_new_value_reports_a_change_and_repeating_it_does_not() {
    let mut props = StageProps::default();

    assert!(props.set("skinId", Some(&json!("crf_skn_002_0001_99"))));
    assert!(!props.set("skinId", Some(&json!("crf_skn_002_0001_99"))));
    assert_eq!(props.skin_id.as_deref(), Some("crf_skn_002_0001_99"));
}

#[test]
fn removing_a_prop_restores_its_default() {
    let mut props = StageProps::default();
    props.set("rimEnabled", Some(&json!(false)));
    props.set("sceneKey", Some(&json!("stage_01_001_04")));

    assert!(props.set("rimEnabled", None));
    assert!(props.set("sceneKey", None));

    assert!(props.rim_enabled);
    assert_eq!(props.scene_key, None);
}

#[test]
fn blank_strings_count_as_unset() {
    let mut props = StageProps::default();

    assert!(!props.set("skinId", Some(&json!("   "))));
    assert_eq!(props.skin_id, None);
}

#[test]
fn every_declared_prop_name_is_understood() {
    let values = [
        json!("skin"),
        json!("stage"),
        json!("nsfw"),
        json!("happy"),
        json!("deny"),
        json!("posetype_02"),
        json!("ngt"),
        json!(false),
        json!("120"),
        json!(false),
        json!(true),
        json!(true),
    ];
    let mut props = StageProps::default();

    for (name, value) in StageProps::NAMES.iter().zip(&values) {
        assert!(props.set(name, Some(value)), "{name} was not applied");
    }
}

#[test]
fn unknown_props_are_ignored() {
    let mut props = StageProps::default();

    assert!(!props.set("colour", Some(&json!("red"))));
    assert_eq!(props, StageProps::default());
}

#[test]
fn atlas_variant_accepts_nsfw_in_any_case() {
    let mut props = StageProps::default();

    props.set("atlasVariant", Some(&json!("NSFW")));
    assert_eq!(props.atlas_variant, AtlasVariant::Nsfw);
    props.set("atlasVariant", Some(&json!("other")));
    assert_eq!(props.atlas_variant, AtlasVariant::Default);
}

#[test]
fn max_fps_accepts_numbers_and_strings_and_falls_back_to_the_platform_default() {
    let mut props = StageProps::default();

    props.set("maxFps", Some(&json!(120)));
    assert_eq!(props.max_fps, MaxFps::Fps120);
    props.set("maxFps", Some(&json!("60")));
    assert_eq!(props.max_fps, MaxFps::Fps60);
    props.set("maxFps", Some(&json!("native")));
    assert_eq!(props.max_fps, MaxFps::Native);
    props.set("maxFps", Some(&json!("999")));
    assert_eq!(props.max_fps, MaxFps::platform_default());
}

#[test]
fn time_of_day_and_expressions_parse_their_strings() {
    let mut props = StageProps::default();

    props.set("timeOfDay", Some(&json!("eve")));
    props.set("emotion", Some(&json!("shy")));
    props.set("attitude", Some(&json!("question")));

    assert_eq!(props.time_of_day, TimeOfDay::Eve);
    assert_eq!(props.emotion.as_str(), "shy");
    assert_eq!(props.attitude.as_str(), "question");
}

#[test]
fn pointer_is_taken_only_when_interactive_and_visible() {
    let mut props = StageProps::default();
    assert!(props.takes_pointer());

    props.set("hidden", Some(&json!(true)));
    assert!(!props.takes_pointer());

    props.set("hidden", Some(&json!(false)));
    props.set("interactive", Some(&json!(false)));
    assert!(!props.takes_pointer());
}

// ---------------------------------------------------------------------------
// StageCommand
// ---------------------------------------------------------------------------

#[test]
fn commands_parse_bare_and_object_arguments() {
    let cases = [
        (
            "triggerMotion",
            json!("wave"),
            StageCommand::TriggerMotion("wave".into()),
        ),
        (
            "triggerMotion",
            json!({ "name": "wave" }),
            StageCommand::TriggerMotion("wave".into()),
        ),
        ("zoomBy", json!(0.25), StageCommand::ZoomBy(0.25)),
        (
            "zoomBy",
            json!({ "delta": -0.25 }),
            StageCommand::ZoomBy(-0.25),
        ),
        ("zoomReset", json!(null), StageCommand::ZoomReset),
        (
            "panBy",
            json!({ "dx": 3, "dy": -4.5 }),
            StageCommand::PanBy { dx: 3.0, dy: -4.5 },
        ),
        (
            "setGazeTarget",
            json!({ "x": 10, "y": 20 }),
            StageCommand::SetGazeTarget(Some((10.0, 20.0))),
        ),
        (
            "setGazeTarget",
            json!(null),
            StageCommand::SetGazeTarget(None),
        ),
        (
            "tapAt",
            json!({ "x": 1, "y": 2 }),
            StageCommand::TapAt { x: 1.0, y: 2.0 },
        ),
    ];

    for (name, args, expected) in cases {
        assert_eq!(
            StageCommand::parse(name, &args),
            Ok(expected),
            "{name}({args})"
        );
    }
}

#[test]
fn unknown_commands_are_rejected_by_name() {
    assert_eq!(
        StageCommand::parse("dance", &json!(null)),
        Err(CommandError::Unknown("dance".into()))
    );
}

#[test]
fn malformed_command_arguments_are_rejected() {
    for (name, args) in [
        ("triggerMotion", json!("  ")),
        ("triggerMotion", json!(3)),
        ("zoomBy", json!("much")),
        ("panBy", json!({ "dx": 1 })),
        ("setGazeTarget", json!({ "x": 1 })),
        ("tapAt", json!(null)),
    ] {
        let result = StageCommand::parse(name, &args);
        assert!(
            matches!(result, Err(CommandError::BadArgs { .. })),
            "{name}({args}) = {result:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// StageEvent
// ---------------------------------------------------------------------------

#[test]
fn events_serialize_to_their_tsx_names_and_payloads() {
    let cases = [
        (StageEvent::Ready, "ready", json!({})),
        (
            StageEvent::TapZone {
                zone: HitZone::ArmL,
                x: 12.0,
                y: 34.0,
                overlay: Some("poke_arm".into()),
            },
            "tapZone",
            json!({ "zone": "arm_l", "x": 12.0, "y": 34.0, "overlay": "poke_arm" }),
        ),
        (
            StageEvent::VariantMiss {
                skin: "crf_x".into(),
                variant: "nsfw".into(),
            },
            "variantMiss",
            json!({ "skin": "crf_x", "variant": "nsfw" }),
        ),
        (
            StageEvent::Error {
                message: "boom".into(),
            },
            "error",
            json!({ "message": "boom" }),
        ),
    ];

    for (event, name, data) in cases {
        assert_eq!(event.name(), name);
        assert_eq!(event.data(), data, "{name}");
        assert!(StageEvent::NAMES.contains(&name));
    }
}

// ---------------------------------------------------------------------------
// FramePacer
// ---------------------------------------------------------------------------

#[test]
fn native_pacing_never_waits() {
    let mut pacer = FramePacer::new(MaxFps::Native);
    let start = Instant::now();
    pacer.begin_frame(start);

    assert_eq!(pacer.interval(), None);
    assert_eq!(pacer.wait_time(start), Duration::ZERO);
}

#[test]
fn capped_pacing_waits_out_the_interval_minus_slack() {
    for (max_fps, hz) in [(MaxFps::Fps60, 60.0_f32), (MaxFps::Fps120, 120.0)] {
        let mut pacer = FramePacer::new(max_fps);
        let start = Instant::now();
        pacer.begin_frame(start);

        let expected = Duration::from_secs_f32((1.0 / hz) * (1.0 - FramePacer::SLACK));
        assert_eq!(pacer.interval(), Some(expected), "{max_fps:?}");
        assert_eq!(pacer.wait_time(start), expected, "{max_fps:?}");
        assert_eq!(
            pacer.wait_time(start + expected),
            Duration::ZERO,
            "{max_fps:?}"
        );
    }
}

#[test]
fn the_first_frame_never_waits_and_has_zero_dt() {
    let mut pacer = FramePacer::new(MaxFps::Fps60);
    let now = Instant::now();

    assert_eq!(pacer.wait_time(now), Duration::ZERO);
    assert_eq!(pacer.begin_frame(now), 0.0);
}

#[test]
fn begin_frame_reports_seconds_since_the_previous_frame() {
    let mut pacer = FramePacer::new(MaxFps::Native);
    let start = Instant::now();
    pacer.begin_frame(start);

    let dt = pacer.begin_frame(start + Duration::from_millis(25));

    assert!((dt - 0.025).abs() < 1e-6, "dt = {dt}");
}

#[test]
fn reset_forgets_the_previous_frame() {
    let mut pacer = FramePacer::new(MaxFps::Fps60);
    let start = Instant::now();
    pacer.begin_frame(start);

    pacer.reset();

    assert_eq!(pacer.wait_time(start), Duration::ZERO);
    assert_eq!(pacer.begin_frame(start + Duration::from_secs(3)), 0.0);
}

#[test]
fn changing_the_cap_applies_to_the_next_wait() {
    let mut pacer = FramePacer::new(MaxFps::Fps60);
    let start = Instant::now();
    pacer.begin_frame(start);

    pacer.set_max_fps(MaxFps::Native);

    assert_eq!(pacer.max_fps(), MaxFps::Native);
    assert_eq!(pacer.wait_time(start), Duration::ZERO);
}

// ---------------------------------------------------------------------------
// PointerTracker
// ---------------------------------------------------------------------------

fn feed(tracker: &mut PointerTracker, inputs: &[PointerInput]) -> Vec<PointerAction> {
    let mut out = Vec::new();
    for input in inputs {
        tracker.feed(*input, &mut out);
    }
    out
}

fn gaze(x: f32, y: f32) -> PointerAction {
    PointerAction::Gaze { x, y, on: true }
}

#[test]
fn press_and_release_in_place_is_a_tap() {
    let actions = feed(
        &mut PointerTracker::default(),
        &[PointerInput::Down(10.0, 10.0), PointerInput::Up(10.0, 10.0)],
    );

    assert_eq!(
        actions,
        [gaze(10.0, 10.0), PointerAction::Tap { x: 10.0, y: 10.0 }]
    );
}

#[test]
fn small_moves_below_the_threshold_still_tap() {
    let actions = feed(
        &mut PointerTracker::default(),
        &[
            PointerInput::Down(10.0, 10.0),
            PointerInput::Move(12.0, 13.0),
            PointerInput::Up(12.0, 13.0),
        ],
    );

    assert_eq!(
        actions,
        [
            gaze(10.0, 10.0),
            gaze(12.0, 13.0),
            PointerAction::Tap { x: 12.0, y: 13.0 }
        ]
    );
}

#[test]
fn a_drag_past_the_threshold_pans_incrementally_and_does_not_tap() {
    let actions = feed(
        &mut PointerTracker::default(),
        &[
            PointerInput::Down(0.0, 0.0),
            PointerInput::Move(4.0, 2.0),
            PointerInput::Move(10.0, 10.0),
            PointerInput::Up(10.0, 10.0),
        ],
    );

    assert_eq!(
        actions,
        [
            gaze(0.0, 0.0),
            gaze(4.0, 2.0),
            PointerAction::Pan { dx: 4.0, dy: 2.0 },
            gaze(10.0, 10.0),
            PointerAction::Pan { dx: 6.0, dy: 8.0 },
        ]
    );
}

#[test]
fn hovering_only_steers_the_gaze() {
    let actions = feed(
        &mut PointerTracker::default(),
        &[
            PointerInput::Move(50.0, 60.0),
            PointerInput::Move(80.0, 90.0),
        ],
    );

    assert_eq!(actions, [gaze(50.0, 60.0), gaze(80.0, 90.0)]);
}

#[test]
fn leaving_releases_the_gaze_and_cancels_the_press() {
    let actions = feed(
        &mut PointerTracker::default(),
        &[
            PointerInput::Down(1.0, 1.0),
            PointerInput::Leave,
            PointerInput::Up(1.0, 1.0),
        ],
    );

    assert_eq!(
        actions,
        [
            gaze(1.0, 1.0),
            PointerAction::Gaze {
                x: 0.0,
                y: 0.0,
                on: false
            }
        ]
    );
}

fn pointer_loop() -> gpu::EngineLoop<NoRigs> {
    gpu::EngineLoop::new(NoRigs, FrameMailbox::new())
}

fn send(stage: &mut gpu::EngineLoop<NoRigs>, msg: StageMsg) {
    assert!(stage.handle(msg), "message must not shut the loop down");
}

#[test]
fn disabling_pointer_input_releases_the_gaze_and_cancels_a_held_press() {
    let mut stage = pointer_loop();
    send(
        &mut stage,
        StageMsg::Pointer(PointerInput::Down(10.0, 10.0)),
    );

    send(
        &mut stage,
        StageMsg::Prop("interactive".to_owned(), Some(json!(false))),
    );

    assert_eq!(
        stage.last_pointer_actions(),
        [PointerAction::Gaze {
            x: 0.0,
            y: 0.0,
            on: false
        }]
    );
}

#[test]
fn a_press_held_across_hide_and_show_does_not_pan_on_the_next_move() {
    let mut stage = pointer_loop();
    send(
        &mut stage,
        StageMsg::Pointer(PointerInput::Down(10.0, 10.0)),
    );
    send(
        &mut stage,
        StageMsg::Prop("hidden".to_owned(), Some(json!(true))),
    );
    send(&mut stage, StageMsg::Pointer(PointerInput::Up(10.0, 10.0)));
    send(
        &mut stage,
        StageMsg::Prop("hidden".to_owned(), Some(json!(false))),
    );

    send(
        &mut stage,
        StageMsg::Pointer(PointerInput::Move(80.0, 80.0)),
    );

    assert_eq!(stage.last_pointer_actions(), [gaze(80.0, 80.0)]);
}

#[test]
fn prop_changes_that_keep_pointer_input_do_not_release_the_gaze() {
    let mut stage = pointer_loop();
    send(&mut stage, StageMsg::Pointer(PointerInput::Move(5.0, 5.0)));

    send(
        &mut stage,
        StageMsg::Prop("emotion".to_owned(), Some(json!("joy"))),
    );

    assert_eq!(stage.last_pointer_actions(), [gaze(5.0, 5.0)]);
}

#[test]
fn a_new_press_after_a_drag_can_tap_again() {
    let mut tracker = PointerTracker::default();
    feed(
        &mut tracker,
        &[
            PointerInput::Down(0.0, 0.0),
            PointerInput::Move(20.0, 0.0),
            PointerInput::Up(20.0, 0.0),
        ],
    );

    let actions = feed(
        &mut tracker,
        &[PointerInput::Down(5.0, 5.0), PointerInput::Up(5.0, 5.0)],
    );

    assert_eq!(actions.last(), Some(&PointerAction::Tap { x: 5.0, y: 5.0 }));
}

// ---------------------------------------------------------------------------
// StageSize
// ---------------------------------------------------------------------------

#[test]
fn physical_size_rounds_logical_size_times_scale() {
    let size = StageSize {
        width: 390.4,
        height: 844.0,
        scale: 2.625,
    };

    assert_eq!(size.physical(), [1025, 2216]);
}

#[test]
fn physical_size_clamps_negative_and_huge_values() {
    let size = StageSize {
        width: -10.0,
        height: 1.0e9,
        scale: 1.0,
    };

    assert_eq!(size.physical(), [0, 16_384]);
}

// ---------------------------------------------------------------------------
// FrameMailbox
// ---------------------------------------------------------------------------

fn snapshot(seq: u64) -> FrameSnapshot {
    FrameSnapshot {
        seq,
        ..FrameSnapshot::default()
    }
}

#[test]
fn mailbox_hands_over_the_newest_snapshot_once() {
    let mailbox = FrameMailbox::new();
    mailbox.publish(snapshot(1));
    mailbox.publish(snapshot(2));

    assert_eq!(mailbox.take_snapshot().map(|s| s.seq), Some(2));
    assert!(mailbox.take_snapshot().is_none());
}

#[test]
fn mailbox_recycles_snapshots_for_the_engine_thread() {
    let mailbox = FrameMailbox::new();
    let mut recycled = snapshot(7);
    recycled.scene_pages.push(None);
    recycled.avatar_pages.push(None);

    mailbox.recycle(recycled);

    let spare = mailbox.take_spare();
    assert_eq!(spare.seq, 7);
    assert_eq!(spare.scene_pages.len(), 0);
    assert_eq!(spare.avatar_pages.len(), 0);
    assert_eq!(mailbox.take_spare().seq, 0);
}

#[test]
fn mailbox_replaces_unconsumed_snapshot_into_spare_pool() {
    let mailbox = FrameMailbox::new();
    mailbox.publish(snapshot(1));
    mailbox.publish(snapshot(2));

    assert_eq!(mailbox.take_spare().seq, 1);
}

#[test]
fn mailbox_drains_events_in_fifo_order() {
    let mailbox = FrameMailbox::new();
    mailbox.push_events([
        StageEvent::Ready,
        StageEvent::Error {
            message: "bad".into(),
        },
    ]);

    assert_eq!(
        mailbox.drain_events(),
        vec![
            StageEvent::Ready,
            StageEvent::Error {
                message: "bad".into()
            }
        ]
    );
    assert_eq!(mailbox.drain_events(), Vec::new());
}

// ---------------------------------------------------------------------------
// GPU: AvatarGpuRenderer (skipped without an adapter)
// ---------------------------------------------------------------------------

fn gpu() -> Option<GpuContext> {
    match GpuContext::new_headless() {
        Ok(gpu) => Some(gpu),
        Err(err) => {
            eprintln!("skipping GPU test: {err}");
            None
        }
    }
}

struct NoRigs;

impl RigSource for NoRigs {
    fn load_scene(
        &mut self,
        scene_key: &str,
        _tod: TimeOfDay,
        _uploader: Option<&AtlasTextureUploader>,
    ) -> Result<LoadedScene, EngineError> {
        Err(EngineError::UnknownScene(scene_key.to_owned()))
    }

    fn load_skin(
        &mut self,
        skin_id: &str,
        _uploader: Option<&AtlasTextureUploader>,
    ) -> Result<SpineRig, EngineError> {
        Err(EngineError::UnknownSkin(skin_id.to_owned()))
    }
}

fn render_once(
    renderer: &mut AvatarGpuRenderer,
    gpu: &GpuContext,
    format: wgpu::TextureFormat,
    size: (u32, u32),
) -> (Vec<u8>, Vec<GpuEvent>) {
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("test-gpu-view-target"),
        size: wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let mut encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    let mut events = Vec::new();
    {
        let mut frame = GpuFrame::new(GpuFrameParts::new(
            &gpu.device,
            &gpu.queue,
            &view,
            format,
            size,
            1.0,
            Duration::ZERO,
            &mut encoder,
            &mut events,
        ));
        renderer.render(&mut frame);
    }

    let bytes_per_row = (size.0 * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let staging = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test-gpu-view-readback"),
        size: u64::from(bytes_per_row * size.1),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: Some(size.1),
            },
        },
        wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
    );
    gpu.queue.submit([encoder.finish()]);
    let slice = staging.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        tx.send(res).unwrap();
    });
    gpu.device
        .poll(wgpu::PollType::wait_indefinitely())
        .unwrap();
    rx.recv().unwrap().unwrap();
    let pixels = slice.get_mapped_range().unwrap().to_vec();
    staging.unmap();
    (pixels, events)
}

#[test]
fn gpu_renderer_reports_ready_handles_registry_commands_and_rebuilds_for_bgra() {
    let Some(gpu) = gpu() else {
        return;
    };
    let wake_count = Arc::new(AtomicUsize::new(0));
    let wake_count_cb = Arc::clone(&wake_count);
    let waker = GpuWaker::new(move || {
        wake_count_cb.fetch_add(1, Ordering::SeqCst);
    });

    let mut renderer = AvatarGpuRenderer::with_source(|| NoRigs);
    assert_eq!(
        renderer.animating(),
        MaxFps::platform_default() == MaxFps::Native
    );

    let stage_id = 42_424;
    renderer.set_prop("stageId", Some(&json!(stage_id)));
    renderer.set_prop("maxFps", Some(&json!("60")));
    assert!(!renderer.animating());
    renderer.set_prop("maxFps", Some(&json!("native")));
    assert!(renderer.animating());
    let cx = NshGpuContext::new(&gpu.device, &gpu.queue).with_waker(waker);
    renderer.prepare(&cx);

    assert!(send_to_stage(
        stage_id,
        StageMsg::Command("dance".into(), json!(null)),
    ));

    // First render sends Resize and clears to background; engine thread wakes us with Ready + snapshot.
    let mut all_events = Vec::new();
    let (pixels, events) = render_once(
        &mut renderer,
        &gpu,
        wgpu::TextureFormat::Rgba8Unorm,
        (64, 32),
    );
    all_events.extend(events);
    assert_eq!(&pixels[..4], &[0x29, 0x1c, 0x12, 0xff], "initial clear");

    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if wake_count.load(Ordering::SeqCst) > 0 && all_events.len() >= 2 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
        let (_, events) = render_once(
            &mut renderer,
            &gpu,
            wgpu::TextureFormat::Rgba8Unorm,
            (64, 32),
        );
        all_events.extend(events);
    }

    // Switching format to BGRA rebuilds pipelines cleanly and swaps R/B in the output target.
    let (bgra_pixels, events) = render_once(
        &mut renderer,
        &gpu,
        wgpu::TextureFormat::Bgra8Unorm,
        (64, 32),
    );
    all_events.extend(events);

    drop(renderer);
    // Dropping unregisters stage_id from the registry.
    assert!(!send_to_stage(
        stage_id,
        StageMsg::Command("zoomReset".into(), json!(null)),
    ));

    assert!(
        all_events.iter().any(|e| &*e.name == "ready"),
        "events = {all_events:?}"
    );
    assert!(
        all_events.iter().any(|e| &*e.name == "error"
            && e.data
                .get("message")
                .and_then(|m| m.as_str())
                .is_some_and(|m| m.contains("dance"))),
        "events = {all_events:?}"
    );
    // BGRA8Unorm stores [B, G, R, A] for SCENE_CLEAR_COLOR (0x29, 0x1c, 0x12, 0xff).
    assert_eq!(
        &bgra_pixels[..4],
        &[0x12, 0x1c, 0x29, 0xff],
        "BGRA scene background"
    );
}
