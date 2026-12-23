//! `nsh_gpu::GpuRenderer` for `"ryza.worldMap"`.
//!
//! Decodes `world_map/areas/{area_id}.jpg` straight from [`shared::AssetStore`]
//! into mipmapped `wgpu` textures, renders the cover-fit plate, `FieldSpotlight`,
//! and dive blackout in one WGSL pass, and wakes NSH only when props or camera
//! state change (zero idle frames).

use std::collections::{HashMap, HashSet};
use std::num::NonZeroU64;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use nsh_gpu::{GpuContext, GpuFrame, GpuRenderer, GpuWaker};
use serde_json::Value;
use shared::AssetStore;

use super::camera::{ZOOM_MIN, cover_size};
use super::decode::{build_mipmaps, decode_jpeg_rgba, downscale_max_dim};
use super::{MAP_CLEAR_COLOR, MapUniforms, WORLD_MAP_WGSL};

/// Registered GPU view name (`"ryza.worldMap"`).
pub const WORLD_MAP_NAME: &str = "ryza.worldMap";

/// Maximum plate edge length (pixels) when `lowRamTextureCap` is active.
pub const LOW_RAM_MAP_DIM: u32 = 1024;

/// Synchronized camera, spotlight, and blackout parameters shared with TSX.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MapCameraState {
    /// Horizontal pan offset (CSS pt).
    pub pan_x: f32,
    /// Vertical pan offset (CSS pt).
    pub pan_y: f32,
    /// Zoom factor (`1.0..=3.2`, or higher transiently during dive).
    pub zoom: f32,
    /// Spotlight center U (`0.0..=1.0`).
    pub spot_u: f32,
    /// Spotlight center V (`0.0..=1.0`).
    pub spot_v: f32,
    /// Spotlight radius in aspect-corrected UV units.
    pub spot_radius: f32,
    /// Spotlight dim/desaturate strength (`0.0..=1.0`).
    pub spot_strength: f32,
    /// Dive-to-stage fade-to-black (`0.0..=1.0`).
    pub blackout: f32,
}

impl Default for MapCameraState {
    fn default() -> Self {
        Self {
            pan_x: 0.0,
            pan_y: 0.0,
            zoom: ZOOM_MIN,
            spot_u: 0.5,
            spot_v: 0.5,
            spot_radius: 0.22,
            spot_strength: 0.0,
            blackout: 0.0,
        }
    }
}

fn sanitize_keep(next: f32, prev: f32) -> f32 {
    if next.is_finite() { next } else { prev }
}

fn sanitize_clamped(next: f32, prev: f32, min: f32, max: f32) -> f32 {
    if next.is_finite() {
        next.clamp(min, max)
    } else {
        prev.clamp(min, max)
    }
}

impl MapCameraState {
    /// Applies `next` (sanitizing non-finite fields) and returns `true` iff any value changed.
    pub fn apply(&mut self, next: Self) -> bool {
        let sanitized = Self {
            pan_x: sanitize_keep(next.pan_x, self.pan_x),
            pan_y: sanitize_keep(next.pan_y, self.pan_y),
            zoom: sanitize_clamped(next.zoom, self.zoom, 0.1, 16.0),
            spot_u: sanitize_keep(next.spot_u, self.spot_u),
            spot_v: sanitize_keep(next.spot_v, self.spot_v),
            spot_radius: sanitize_clamped(next.spot_radius, self.spot_radius, 0.001, 10.0),
            spot_strength: sanitize_clamped(next.spot_strength, self.spot_strength, 0.0, 1.0),
            blackout: sanitize_clamped(next.blackout, self.blackout, 0.0, 1.0),
        };
        let changed = (sanitized.pan_x - self.pan_x).abs() > 1e-5
            || (sanitized.pan_y - self.pan_y).abs() > 1e-5
            || (sanitized.zoom - self.zoom).abs() > 1e-5
            || (sanitized.spot_u - self.spot_u).abs() > 1e-5
            || (sanitized.spot_v - self.spot_v).abs() > 1e-5
            || (sanitized.spot_radius - self.spot_radius).abs() > 1e-5
            || (sanitized.spot_strength - self.spot_strength).abs() > 1e-5
            || (sanitized.blackout - self.blackout).abs() > 1e-5;
        if changed {
            *self = sanitized;
        }
        changed
    }
}

fn is_safe_area_id(area_id: &str) -> bool {
    !area_id.is_empty()
        && !area_id.contains("..")
        && !area_id.contains('/')
        && !area_id.contains('\\')
        && area_id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
}

/// Reads `world_map/areas/{area_id}.jpg` from `store`, returning `None` on invalid ids or missing files.
#[must_use]
pub fn load_area_plate(store: &dyn AssetStore, area_id: &str) -> Option<Vec<u8>> {
    let trimmed = area_id.trim();
    if !is_safe_area_id(trimmed) {
        return None;
    }
    let rel = format!("world_map/areas/{trimmed}.jpg");
    store.read(&rel).ok()
}

/// Updates the camera state for the mounted (or soon-to-mount) map view `map_id`
/// and wakes its GPU clock only when a value changed.
///
/// Storing the state even before `set_prop("mapId")` registers the renderer prevents
/// dropping the initial camera write sent during TSX mount.
pub fn set_map_camera(map_id: u32, next: MapCameraState) -> bool {
    let (state, waker) = {
        let mut map = MAP_REGISTRY.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = map.entry(map_id).or_insert_with(|| MapHandle {
            token: 0,
            state: Arc::new(Mutex::new(MapCameraState::default())),
            waker: None,
        });
        (Arc::clone(&entry.state), entry.waker.clone())
    };
    let changed = state
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .apply(next);
    if changed && let Some(waker) = waker {
        waker.wake();
    }
    changed
}

struct MapHandle {
    token: u64,
    state: Arc<Mutex<MapCameraState>>,
    waker: Option<GpuWaker>,
}

static NEXT_MAP_TOKEN: AtomicU64 = AtomicU64::new(1);
static MAP_REGISTRY: LazyLock<Mutex<HashMap<u32, MapHandle>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Registers `token` and `waker` under `map_id`, adopting any camera state that TSX
/// already pushed before the renderer mounted.
fn register_map(
    map_id: u32,
    token: u64,
    fallback: &Arc<Mutex<MapCameraState>>,
    waker: Option<GpuWaker>,
) -> Arc<Mutex<MapCameraState>> {
    let mut map = MAP_REGISTRY.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(entry) = map.get_mut(&map_id) {
        entry.token = token;
        if waker.is_some() {
            entry.waker = waker;
        }
        Arc::clone(&entry.state)
    } else {
        let state = Arc::clone(fallback);
        map.insert(
            map_id,
            MapHandle {
                token,
                state: Arc::clone(&state),
                waker,
            },
        );
        state
    }
}

fn unregister_map(map_id: u32, token: u64) {
    let mut map = MAP_REGISTRY.lock().unwrap_or_else(PoisonError::into_inner);
    if map.get(&map_id).is_some_and(|entry| entry.token == token) {
        map.remove(&map_id);
    }
}

/// [`nsh_gpu::GpuRenderer`] for `"ryza.worldMap"`.
pub struct WorldMapGpuRenderer {
    token: u64,
    map_id: Option<u32>,
    area_id: String,
    low_ram_cap: bool,
    camera: Arc<Mutex<MapCameraState>>,
    waker: Option<GpuWaker>,
    pipeline_format: Option<wgpu::TextureFormat>,
    pipeline: Option<wgpu::RenderPipeline>,
    bind_group_layout: Option<wgpu::BindGroupLayout>,
    uniform_buffer: Option<wgpu::Buffer>,
    sampler: Option<wgpu::Sampler>,
    textures: HashMap<String, wgpu::BindGroup>,
    missing_areas: HashSet<String>,
    /// `plateReady` was emitted (once per mounted view).
    ready_sent: bool,
}

impl std::fmt::Debug for WorldMapGpuRenderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorldMapGpuRenderer")
            .field("map_id", &self.map_id)
            .field("area_id", &self.area_id)
            .field("low_ram_cap", &self.low_ram_cap)
            .finish_non_exhaustive()
    }
}

impl WorldMapGpuRenderer {
    /// Creates a new world map GPU renderer.
    #[must_use]
    pub fn new() -> Self {
        Self {
            token: NEXT_MAP_TOKEN.fetch_add(1, Ordering::Relaxed),
            map_id: None,
            area_id: String::new(),
            low_ram_cap: false,
            camera: Arc::new(Mutex::new(MapCameraState::default())),
            waker: None,
            pipeline_format: None,
            pipeline: None,
            bind_group_layout: None,
            uniform_buffer: None,
            sampler: None,
            textures: HashMap::new(),
            missing_areas: HashSet::new(),
            ready_sent: false,
        }
    }

    fn set_map_id(&mut self, next: Option<u32>) {
        if self.map_id == next {
            return;
        }
        if let Some(old) = self.map_id.take() {
            unregister_map(old, self.token);
        }
        if let Some(id) = next {
            self.camera = register_map(id, self.token, &self.camera, self.waker.clone());
            self.map_id = Some(id);
            self.wake();
        }
    }

    fn wake(&self) {
        if let Some(waker) = &self.waker {
            waker.wake();
        }
    }

    fn ensure_pipeline(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat) {
        if self.pipeline_format == Some(format) && self.pipeline.is_some() {
            return;
        }
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ryza-world-map-shader"),
            source: wgpu::ShaderSource::Wgsl(WORLD_MAP_WGSL.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ryza-world-map-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(size_of::<MapUniforms>() as u64),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ryza-world-map-pipeline-layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ryza-world-map-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ryza-world-map-uniforms"),
            size: size_of::<MapUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("ryza-world-map-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        self.pipeline_format = Some(format);
        self.pipeline = Some(pipeline);
        self.bind_group_layout = Some(layout);
        self.uniform_buffer = Some(uniform_buffer);
        self.sampler = Some(sampler);
        // Bind groups reference the old uniform buffer / layout / sampler.
        self.textures.clear();
        self.missing_areas.clear();
    }

    /// `true` exactly once: when the first area's plate is uploaded, or known to be missing.
    fn take_ready(&mut self) -> bool {
        let ready = !self.ready_sent
            && (self.textures.contains_key(&self.area_id)
                || self.missing_areas.contains(&self.area_id));
        self.ready_sent |= ready;
        ready
    }

    fn ensure_plate(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        if self.area_id.is_empty()
            || self.textures.contains_key(&self.area_id)
            || self.missing_areas.contains(&self.area_id)
        {
            return;
        }
        let (Some(layout), Some(uniform_buffer), Some(sampler)) = (
            self.bind_group_layout.as_ref(),
            self.uniform_buffer.as_ref(),
            self.sampler.as_ref(),
        ) else {
            return;
        };
        let store = shared::default_asset_store();
        let Some(bytes) = load_area_plate(store.as_ref(), &self.area_id) else {
            self.missing_areas.insert(self.area_id.clone());
            return;
        };
        let decoded = match decode_jpeg_rgba(&bytes) {
            Ok(plate) => plate,
            Err(error) => {
                tracing::warn!(%error, area_id = %self.area_id, "world map JPEG decode failed");
                self.missing_areas.insert(self.area_id.clone());
                return;
            }
        };
        let capped = if self.low_ram_cap {
            downscale_max_dim(decoded, LOW_RAM_MAP_DIM)
        } else {
            decoded
        };
        let mips = build_mipmaps(&capped);
        let mip_count = u32::try_from(mips.len()).unwrap_or(1).max(1);
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ryza-world-map-plate"),
            size: wgpu::Extent3d {
                width: capped.width,
                height: capped.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: mip_count,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        for (level_idx, mip) in mips.iter().enumerate() {
            let level = u32::try_from(level_idx).unwrap_or(0);
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: level,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &mip.rgba,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(mip.width * 4),
                    rows_per_image: Some(mip.height),
                },
                wgpu::Extent3d {
                    width: mip.width,
                    height: mip.height,
                    depth_or_array_layers: 1,
                },
            );
        }
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ryza-world-map-bind-group"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        });
        self.textures.insert(self.area_id.clone(), bind_group);
    }
}

impl Default for WorldMapGpuRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for WorldMapGpuRenderer {
    fn drop(&mut self) {
        if let Some(id) = self.map_id.take() {
            unregister_map(id, self.token);
        }
    }
}

impl GpuRenderer for WorldMapGpuRenderer {
    fn prepare(&mut self, cx: &GpuContext<'_>) {
        let waker = cx.waker();
        self.waker = Some(waker.clone());
        if let Some(id) = self.map_id {
            self.camera = register_map(id, self.token, &self.camera, Some(waker));
        }
    }

    fn set_prop(&mut self, name: &str, value: Option<&Value>) {
        match name {
            "mapId" => {
                let id = value
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok());
                self.set_map_id(id);
            }
            "areaId" => {
                let next = value
                    .and_then(Value::as_str)
                    .map_or("", str::trim)
                    .to_owned();
                if self.area_id != next {
                    self.area_id = next;
                    self.wake();
                }
            }
            "lowRamTextureCap" => {
                let next = value.and_then(Value::as_bool).unwrap_or(false);
                if self.low_ram_cap != next {
                    self.low_ram_cap = next;
                    self.textures.clear();
                    self.missing_areas.clear();
                    self.wake();
                }
            }
            _ => {}
        }
    }

    fn render(&mut self, frame: &mut GpuFrame<'_>) {
        let width_px = frame.width();
        let height_px = frame.height();
        if width_px == 0 || height_px == 0 {
            return;
        }
        let device = frame.device().clone();
        let queue = frame.queue().clone();
        let format = frame.format();
        self.ensure_pipeline(&device, format);
        self.ensure_plate(&device, &queue);
        if self.take_ready() {
            frame.emit("plateReady", Value::Null);
        }

        let scale = frame.scale().max(0.25);
        #[expect(
            clippy::cast_precision_loss,
            reason = "viewport dimensions fit comfortably within f32 exact integers"
        )]
        let (vw, vh) = (width_px as f32 / scale, height_px as f32 / scale);
        let (layer_w, layer_h) = cover_size(vw, vh);
        let cam = *self.camera.lock().unwrap_or_else(PoisonError::into_inner);
        let uniforms = MapUniforms {
            viewport: [vw, vh],
            plate_size: [layer_w, layer_h],
            camera: [cam.pan_x, cam.pan_y, cam.zoom, cam.blackout],
            spotlight: [cam.spot_u, cam.spot_v, cam.spot_radius, cam.spot_strength],
        };
        if let Some(buffer) = self.uniform_buffer.as_ref() {
            queue.write_buffer(buffer, 0, bytemuck::bytes_of(&uniforms));
        }

        let target = frame.target().clone();
        let mut pass = frame
            .encoder()
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ryza-world-map-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(MAP_CLEAR_COLOR),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
        if let (Some(pipeline), Some(bind_group)) =
            (self.pipeline.as_ref(), self.textures.get(&self.area_id))
        {
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_state_update_reports_changed_only_on_delta() {
        let mut state = MapCameraState::default();
        assert!(!state.apply(MapCameraState::default()));

        let mut moved = state;
        moved.pan_x = 12.5;
        assert!(state.apply(moved));
        assert!(!state.apply(moved));

        let mut spot = state;
        spot.spot_strength = 0.75;
        assert!(state.apply(spot));

        let mut black = state;
        black.blackout = 1.0;
        assert!(state.apply(black));
    }

    #[test]
    fn camera_state_sanitizes_non_finite_inputs() {
        let mut state = MapCameraState {
            pan_x: 10.0,
            pan_y: -5.0,
            zoom: 2.0,
            spot_u: 0.4,
            spot_v: 0.6,
            spot_radius: 0.2,
            spot_strength: 0.5,
            blackout: 0.25,
        };
        let bad = MapCameraState {
            pan_x: f32::NAN,
            pan_y: f32::INFINITY,
            zoom: f32::NEG_INFINITY,
            spot_u: f32::NAN,
            spot_v: f32::INFINITY,
            spot_radius: 0.0,
            spot_strength: 3.0,
            blackout: -2.0,
        };
        assert!(state.apply(bad));
        assert_eq!(state.pan_x, 10.0);
        assert_eq!(state.pan_y, -5.0);
        assert_eq!(state.zoom, 2.0);
        assert_eq!(state.spot_u, 0.4);
        assert_eq!(state.spot_v, 0.6);
        assert!(state.spot_radius >= 0.001);
        assert_eq!(state.spot_strength, 1.0);
        assert_eq!(state.blackout, 0.0);
    }

    #[test]
    fn plate_ready_is_reported_once_and_only_after_an_area_resolves() {
        let mut renderer = WorldMapGpuRenderer::new();
        assert!(!renderer.take_ready(), "no area yet");
        renderer.area_id = "area_01".to_owned();
        assert!(!renderer.take_ready(), "plate not loaded yet");
        renderer.missing_areas.insert("area_01".to_owned());
        assert!(renderer.take_ready(), "a missing plate still opens the map");
        assert!(!renderer.take_ready(), "reported once");
    }

    #[test]
    fn missing_area_asset_returns_none_without_panic() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = shared::FsAssetStore::new(dir.path());
        assert!(load_area_plate(&store, "area_99").is_none());
        assert!(load_area_plate(&store, "../secret").is_none());
        assert!(load_area_plate(&store, "").is_none());
    }

    #[test]
    fn set_map_camera_before_mount_is_preserved_on_register() {
        let map_id = 999_001;
        let expected = MapCameraState {
            pan_x: -210.0,
            pan_y: 42.0,
            zoom: 1.25,
            ..MapCameraState::default()
        };
        assert!(set_map_camera(map_id, expected));

        let mut renderer = WorldMapGpuRenderer::new();
        renderer.set_map_id(Some(map_id));
        let adopted = *renderer
            .camera
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        assert_eq!(adopted, expected);

        drop(renderer);
        let removed = MAP_REGISTRY
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains_key(&map_id);
        assert!(!removed);
    }
}
