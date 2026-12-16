//! Platform-independent stage plumbing: props, commands, events, frame pacing, pointer
//! gestures, offscreen readback, and (when a GPU adapter exists) the render thread.

use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;
use shared::{AtlasVariant, TimeOfDay};

use super::offscreen::{CpuFrame, FrameExchange, OffscreenPresenter, ReadbackLayout};
use super::surface::pick_surface_format;
use super::*;
use crate::engine::{EngineError, LoadedScene, RigSource};
use crate::renderer::texture::AtlasTextureUploader;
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
    assert!(props.rim_enabled && props.interactive && !props.hidden);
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
// Offscreen readback
// ---------------------------------------------------------------------------

#[test]
fn readback_rows_are_padded_to_256_bytes() {
    let cases = [(1, 256), (64, 256), (65, 512), (540, 2304)];

    for (width, padded) in cases {
        let layout = ReadbackLayout::new(width, 3);
        assert_eq!(layout.padded_bytes_per_row, padded, "width {width}");
        assert_eq!(layout.unpadded_bytes_per_row(), width * 4);
        assert_eq!(layout.buffer_size(), u64::from(padded) * 3);
        assert_eq!(layout.tight_len(), width as usize * 4 * 3);
    }
}

/// A padded buffer whose pixel bytes encode (row, byte) and whose padding is `0xEE`.
fn padded_rows(layout: ReadbackLayout) -> Vec<u8> {
    let mut bytes = vec![0xEE; usize::try_from(layout.buffer_size()).unwrap()];
    for row in 0..layout.height as usize {
        for byte in 0..layout.unpadded_bytes_per_row() as usize {
            #[expect(clippy::cast_possible_truncation, reason = "test pattern wraps")]
            let value = (row * 7 + byte) as u8 & 0x7F;
            bytes[row * layout.padded_bytes_per_row as usize + byte] = value;
        }
    }
    bytes
}

#[test]
fn unpack_rows_drops_row_padding() {
    let layout = ReadbackLayout::new(3, 4);
    let padded = padded_rows(layout);
    let mut out = vec![1, 2, 3];

    layout.unpack_rows(&padded, &mut out);

    assert_eq!(out.len(), layout.tight_len());
    assert!(!out.contains(&0xEE), "padding leaked: {out:?}");
    assert_eq!(
        &out[12..16],
        &[7, 8, 9, 10],
        "second row starts with row 1 bytes"
    );
}

#[test]
fn unpack_rows_copies_aligned_rows_straight_through() {
    let layout = ReadbackLayout::new(64, 2);
    let padded = padded_rows(layout);
    let mut out = Vec::new();

    layout.unpack_rows(&padded, &mut out);

    assert_eq!(out, padded);
}

#[test]
fn unpack_rows_keeps_only_complete_rows_of_a_short_buffer() {
    let layout = ReadbackLayout::new(3, 4);
    let padded = padded_rows(layout);
    let short = &padded[..256 + 5];
    let mut out = Vec::new();

    layout.unpack_rows(short, &mut out);

    assert_eq!(out.len(), 12);
}

fn frame(width: u32, fill: u8) -> CpuFrame {
    CpuFrame {
        width,
        height: 1,
        pixels: vec![fill; width as usize * 4],
    }
}

#[test]
fn exchange_hands_over_the_newest_frame_once() {
    let exchange = FrameExchange::new();
    exchange.publish(frame(1, 1));
    exchange.publish(frame(1, 2));

    assert_eq!(exchange.take(), Some(frame(1, 2)));
    assert_eq!(exchange.take(), None);
}

#[test]
fn exchange_recycles_buffers_for_the_producer() {
    let exchange = FrameExchange::new();
    let mut recycled = frame(8, 9);
    recycled.pixels.reserve(1024);
    let capacity = recycled.pixels.capacity();

    exchange.recycle(recycled);

    assert_eq!(exchange.take_spare().pixels.capacity(), capacity);
    assert_eq!(exchange.take_spare(), CpuFrame::default());
}

#[test]
fn a_replaced_unconsumed_frame_becomes_a_spare() {
    let exchange = FrameExchange::new();
    exchange.publish(frame(2, 1));

    exchange.publish(frame(2, 2));

    assert_eq!(exchange.take_spare(), frame(2, 1));
}

#[test]
fn wait_taken_is_immediate_when_nothing_is_pending() {
    let exchange = FrameExchange::new();

    assert!(exchange.wait_taken(Duration::from_secs(5)));
}

#[test]
fn wait_taken_times_out_while_the_ui_has_not_taken_the_frame() {
    let exchange = FrameExchange::new();
    exchange.publish(frame(1, 1));

    assert!(!exchange.wait_taken(Duration::from_millis(10)));
}

#[test]
fn taking_a_frame_wakes_a_waiting_producer() {
    let exchange = FrameExchange::new();
    exchange.publish(frame(1, 1));
    let ui = Arc::clone(&exchange);
    let ui_thread = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(20));
        ui.take()
    });

    let taken = exchange.wait_taken(Duration::from_secs(10));

    assert!(taken);
    assert_eq!(ui_thread.join().unwrap(), Some(frame(1, 1)));
}

#[test]
fn surface_format_prefers_linear_eight_bit_formats() {
    use wgpu::TextureFormat as F;

    assert_eq!(
        pick_surface_format(&[F::Bgra8UnormSrgb, F::Rgba8Unorm, F::Bgra8Unorm]),
        Some(F::Bgra8Unorm)
    );
    assert_eq!(
        pick_surface_format(&[F::Rgba16Float, F::Rgba8Unorm]),
        Some(F::Rgba8Unorm)
    );
    assert_eq!(pick_surface_format(&[F::Rgba16Float]), Some(F::Rgba16Float));
    assert_eq!(pick_surface_format(&[]), None);
}

// ---------------------------------------------------------------------------
// GPU: offscreen presenter and the render thread (skipped without an adapter)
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

fn clear_frame(
    presenter: &mut OffscreenPresenter<impl Fn() + Send>,
    gpu: &GpuContext,
    size: [u32; 2],
    color: wgpu::Color,
) {
    let target = presenter.acquire(gpu, size).unwrap();
    let mut encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: None,
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: OffscreenPresenter::<fn()>::view(&target),
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(color),
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
    });
    presenter.present(gpu, encoder, target);
}

#[test]
fn offscreen_presenter_publishes_the_previous_frame_tightly_packed() {
    let Some(gpu) = gpu() else {
        return;
    };
    let exchange = FrameExchange::new();
    let notified = Arc::new(Mutex::new(0_u32));
    let counter = Arc::clone(&notified);
    let mut presenter = OffscreenPresenter::new(Arc::clone(&exchange), move || {
        *counter.lock().unwrap() += 1;
    });
    // 65 px rows are padded to 512 bytes in the staging buffer.
    let size = [65, 3];

    clear_frame(&mut presenter, &gpu, size, wgpu::Color::RED);
    assert_eq!(
        exchange.take(),
        None,
        "frame N is published when N+1 starts"
    );
    // Delivers frame 1, then gives up waiting because the UI has not taken it.
    assert!(presenter.acquire(&gpu, size).is_none());

    let first = exchange.take().unwrap();
    assert_eq!((first.width, first.height), (65, 3));
    assert_eq!(first.pixels.len(), 65 * 3 * 4);
    assert!(
        first.pixels.chunks(4).all(|px| px == [255, 0, 0, 255]),
        "first pixels = {:?}",
        &first.pixels[..8]
    );
    assert_eq!(*notified.lock().unwrap(), 1);
}

#[test]
fn offscreen_presenter_skips_a_frame_while_the_ui_holds_the_last_one() {
    let Some(gpu) = gpu() else {
        return;
    };
    let exchange = FrameExchange::new();
    let mut presenter = OffscreenPresenter::new(Arc::clone(&exchange), || {});
    clear_frame(&mut presenter, &gpu, [4, 4], wgpu::Color::RED);

    // Frame 1 delivered and never taken: acquiring keeps timing out.
    assert!(presenter.acquire(&gpu, [4, 4]).is_none());
    assert!(presenter.acquire(&gpu, [4, 4]).is_none());

    let frame = exchange.take().unwrap();
    exchange.recycle(frame);
    assert!(presenter.acquire(&gpu, [4, 4]).is_some());
}

/// Records events from the render thread.
#[derive(Clone, Default)]
struct RecordingSink(Arc<Mutex<Vec<StageEvent>>>);

impl EventSink for RecordingSink {
    fn emit(&self, event: &StageEvent) {
        self.0.lock().unwrap().push(event.clone());
    }
}

impl RecordingSink {
    fn wait_for(&self, pred: impl Fn(&[StageEvent]) -> bool) -> Vec<StageEvent> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let events = self.0.lock().unwrap().clone();
            if pred(&events) || Instant::now() > deadline {
                return events;
            }
            std::thread::sleep(Duration::from_millis(10));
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

#[test]
fn render_thread_reports_ready_renders_frames_and_rejects_bad_commands() {
    if gpu().is_none() {
        return;
    }
    let sink = RecordingSink::default();
    let exchange = FrameExchange::new();
    let presenter_exchange = Arc::clone(&exchange);
    let (frame_tx, frame_rx) = mpsc::channel();
    let handle = StageHandle::spawn(
        crate::renderer::create_instance(),
        move || {
            let presenter = OffscreenPresenter::new(presenter_exchange, move || {
                let _ = frame_tx.send(());
            });
            (presenter, NoRigs)
        },
        sink.clone(),
    )
    .unwrap();

    handle.send(StageMsg::Prop("maxFps".into(), Some(json!("native"))));
    handle.send(StageMsg::Resize(StageSize {
        width: 32.0,
        height: 48.0,
        scale: 1.0,
    }));
    handle.send(StageMsg::Command("dance".into(), json!(null)));
    let events = sink.wait_for(|e| e.len() >= 2);
    // Each publish notifies; a frame is published when the next one starts.
    let frame = (0..40).find_map(|_| {
        frame_rx.recv_timeout(Duration::from_millis(500)).ok();
        exchange.take()
    });
    drop(handle);
    let frame = frame.unwrap();

    assert!(events.contains(&StageEvent::Ready), "events = {events:?}");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, StageEvent::Error { message } if message.contains("dance"))),
        "events = {events:?}"
    );
    assert_eq!((frame.width, frame.height), (32, 48));
    assert_eq!(
        &frame.pixels[..4],
        &[0x29, 0x1c, 0x12, 0xff],
        "scene background"
    );
}
