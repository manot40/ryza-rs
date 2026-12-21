//! CPU PNG decode, alpha premultiplication, optional dimension cap, and `wgpu` upload.
//!
//! `.atlas` files omit `pma:true`, while legacy `PixiJS` premultiplied straight-alpha PNGs
//! on upload. Doing the same on the CPU here keeps premultiplied blend states free of dark
//! edge fringes. Atlas textures keep normalized Spine UVs when capped (`2x2` box filter).

use std::io::Cursor;

use png::{BitDepth, ColorType, Transformations};
use thiserror::Error;

/// GPU texture format shared by every premultiplied atlas page.
///
/// Uses linear-sampling `Rgba8Unorm` (not `Rgba8UnormSrgb`) because
/// [`premultiply_rgba_in_place`] premultiplies sRGB bytes directly to match legacy `PixiJS`;
/// hardware sRGB decode would turn `(c * a)` into `c^2.2 * a^2.2` and darken semi-transparent
/// fringes.
pub const ATLAS_TEXTURE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// Largest accepted PNG edge in pixels (bundled atlases are `4096 x 2648..3148`).
///
/// Checked against the IHDR before any pixel allocation: a tiny deflated PNG can declare
/// e.g. `30000 x 30000` and request a multi-GB RGBA buffer. `png::Limits` does not help
/// here because it only budgets the decoder's own metadata/line buffers, not the caller's
/// output buffer. `8192^2 * 4` = 256 MiB is the worst case per page.
pub const MAX_ATLAS_DIM: u32 = 8192;

/// Errors from decoding, premultiplying, downsampling, or uploading PNG textures.
#[derive(Debug, Error)]
pub enum TextureError {
    /// PNG decoding failed.
    #[error("failed to decode PNG: {0}")]
    Decode(#[from] png::DecodingError),
    /// PNG dimensions are zero or overflow the RGBA byte count.
    #[error("invalid PNG dimensions {width}x{height}")]
    InvalidDimensions {
        /// Image width in pixels.
        width: u32,
        /// Image height in pixels.
        height: u32,
    },
    /// PNG dimensions exceed [`MAX_ATLAS_DIM`] on either edge.
    #[error("PNG dimensions {width}x{height} exceed the {max}px atlas limit")]
    TooLarge {
        /// Image width in pixels.
        width: u32,
        /// Image height in pixels.
        height: u32,
        /// Maximum accepted edge length.
        max: u32,
    },
    /// Unsupported PNG color type or bit depth remained after normalization.
    #[error("unsupported PNG color format: {color_type:?} {bit_depth:?}")]
    UnsupportedFormat {
        /// Output color type reported by the decoder.
        color_type: ColorType,
        /// Output bit depth reported by the decoder.
        bit_depth: BitDepth,
    },
    /// The pixel buffer length does not match `width * height * 4`.
    #[error("RGBA buffer length {actual} does not match dimensions {width}x{height}")]
    BufferSizeMismatch {
        /// Image width in pixels.
        width: u32,
        /// Image height in pixels.
        height: u32,
        /// Actual buffer length in bytes.
        actual: usize,
    },
    /// Pixel allocation failed.
    #[error("texture allocation failed for {width}x{height}")]
    AllocationFailed {
        /// Requested width in pixels.
        width: u32,
        /// Requested height in pixels.
        height: u32,
    },
}

/// Premultiplied RGBA8 pixel data held on the CPU.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CpuTexture {
    /// Pixel width.
    pub width: u32,
    /// Pixel height.
    pub height: u32,
    /// Tightly packed RGBA8 rows with RGB premultiplied by alpha.
    pub rgba: Vec<u8>,
}

impl CpuTexture {
    /// Wraps already-premultiplied RGBA8 pixels, validating the buffer length.
    ///
    /// # Errors
    ///
    /// Returns [`TextureError::InvalidDimensions`] for zero or overflowing dimensions, and
    /// [`TextureError::BufferSizeMismatch`] when `rgba` is not `width * height * 4` bytes.
    pub fn from_premultiplied(
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    ) -> Result<Self, TextureError> {
        let expected = expected_rgba_len(width, height)?;
        if rgba.len() != expected {
            return Err(TextureError::BufferSizeMismatch {
                width,
                height,
                actual: rgba.len(),
            });
        }
        Ok(Self {
            width,
            height,
            rgba,
        })
    }
}

/// Premultiplies RGB by A in place with rounded integer math: `(c * a + 127) / 255`.
///
/// Trailing bytes that do not form a complete RGBA pixel are ignored.
pub fn premultiply_rgba_in_place(rgba: &mut [u8]) {
    for pixel in rgba.as_chunks_mut::<4>().0 {
        let alpha = u32::from(pixel[3]);
        for channel in &mut pixel[..3] {
            let value = (u32::from(*channel) * alpha + 127) / 255;
            *channel = u8::try_from(value).unwrap_or(u8::MAX);
        }
    }
}

/// Decodes a PNG into straight-alpha RGBA8 without premultiplying.
///
/// Palette, sub-8-bit grayscale, and 16-bit PNGs are normalized to 8-bit; RGB and grayscale
/// inputs gain an opaque alpha channel.
///
/// # Errors
///
/// Returns [`TextureError::Decode`] for malformed PNG data,
/// [`TextureError::UnsupportedFormat`] if normalization leaves a non-8-bit format,
/// [`TextureError::TooLarge`] when an edge exceeds [`MAX_ATLAS_DIM`] (checked before any
/// pixel allocation), and allocation/dimension errors for extreme sizes.
pub fn decode_png_straight_rgba8(png_bytes: &[u8]) -> Result<CpuTexture, TextureError> {
    let mut decoder = png::Decoder::new(Cursor::new(png_bytes));
    decoder.set_transformations(Transformations::normalize_to_color8());
    let mut reader = decoder.read_info()?;
    let (info_width, info_height) = reader.info().size();
    check_atlas_dims(info_width, info_height)?;
    let expected = expected_rgba_len(info_width, info_height)?;
    let output_size = reader.output_buffer_size();
    let mut raw = Vec::new();
    raw.try_reserve_exact(output_size)
        .map_err(|_| TextureError::AllocationFailed {
            width: info_width,
            height: info_height,
        })?;
    raw.resize(output_size, 0);
    let frame = reader.next_frame(&mut raw)?;
    let frame_bytes = raw
        .get(..frame.buffer_size())
        .ok_or(TextureError::BufferSizeMismatch {
            width: frame.width,
            height: frame.height,
            actual: raw.len(),
        })?;
    let rgba = rgba8_from_frame(frame_bytes, &frame, expected)?;
    Ok(CpuTexture {
        width: frame.width,
        height: frame.height,
        rgba,
    })
}

/// Decodes a straight-alpha PNG, premultiplies it on the CPU, and optionally caps its size.
///
/// When `max_dim` is set (`Some(2048)` on low-RAM Android), repeated `2x2` box downsampling
/// runs on premultiplied RGBA8 until both edges are `<= max_dim`. Spine UVs stay normalized,
/// so atlas regions keep sampling the same area.
///
/// # Errors
///
/// Propagates [`decode_png_straight_rgba8`] and downsampling errors.
pub fn decode_png_premultiplied(
    png_bytes: &[u8],
    max_dim: Option<u32>,
) -> Result<CpuTexture, TextureError> {
    let mut texture = decode_png_straight_rgba8(png_bytes)?;
    premultiply_rgba_in_place(&mut texture.rgba);
    apply_max_dim(texture, max_dim)
}

/// Downsamples premultiplied RGBA8 by a `2x2` box filter.
///
/// Output dimensions are `(max(w / 2, 1), max(h / 2, 1))`. Each output pixel averages the
/// available source pixels in its `2x2` block with rounded integer division; averaging
/// premultiplied channels keeps every output pixel premultiplied (`rgb <= alpha`).
///
/// # Errors
///
/// Returns [`TextureError::InvalidDimensions`] or [`TextureError::BufferSizeMismatch`] when
/// `source` is not a valid RGBA8 image, and [`TextureError::AllocationFailed`] on OOM.
pub fn downsample_2x2_premultiplied(source: &CpuTexture) -> Result<CpuTexture, TextureError> {
    let src_w = dim_usize(source.width);
    let src_h = dim_usize(source.height);
    let expected_source_len = expected_rgba_len(source.width, source.height)?;
    if source.rgba.len() != expected_source_len {
        return Err(TextureError::BufferSizeMismatch {
            width: source.width,
            height: source.height,
            actual: source.rgba.len(),
        });
    }
    let out_width = (source.width / 2).max(1);
    let out_height = (source.height / 2).max(1);
    let out_width_px = dim_usize(out_width);
    let out_height_px = dim_usize(out_height);
    let out_len = expected_rgba_len(out_width, out_height)?;
    let mut out = Vec::new();
    out.try_reserve_exact(out_len)
        .map_err(|_| TextureError::AllocationFailed {
            width: out_width,
            height: out_height,
        })?;

    for dy in 0..out_height_px {
        let y_start = dy * 2;
        let y_end = (y_start + 2).min(src_h);
        for dx in 0..out_width_px {
            let x_start = dx * 2;
            let x_end = (x_start + 2).min(src_w);
            let mut sums = [0_u32; 4];
            let mut count = 0_u32;
            for y in y_start..y_end {
                for x in x_start..x_end {
                    let index = (y * src_w + x) * 4;
                    let Some(pixel) = source.rgba.get(index..index + 4) else {
                        return Err(TextureError::BufferSizeMismatch {
                            width: source.width,
                            height: source.height,
                            actual: source.rgba.len(),
                        });
                    };
                    for (sum, value) in sums.iter_mut().zip(pixel) {
                        *sum += u32::from(*value);
                    }
                    count += 1;
                }
            }
            let divisor = count.max(1);
            for sum in sums {
                let averaged = (sum + divisor / 2) / divisor;
                out.push(u8::try_from(averaged).unwrap_or(u8::MAX));
            }
        }
    }

    Ok(CpuTexture {
        width: out_width,
        height: out_height,
        rgba: out,
    })
}

/// Applies optional repeated `2x2` downsampling until both edges are `<= max_dim`.
///
/// `Some(0)` is treated as a `1` pixel cap. `None` returns the image untouched.
///
/// # Errors
///
/// Propagates [`downsample_2x2_premultiplied`] errors.
pub fn apply_max_dim(
    mut image: CpuTexture,
    max_dim: Option<u32>,
) -> Result<CpuTexture, TextureError> {
    let Some(limit) = max_dim else {
        return Ok(image);
    };
    let limit = limit.max(1);
    while image.width.max(image.height) > limit {
        image = downsample_2x2_premultiplied(&image)?;
    }
    Ok(image)
}

/// Creates the standard atlas bind group layout:
/// `binding(0)` = `texture_2d<f32>` (filterable), `binding(1)` = filtering sampler.
#[must_use]
pub fn atlas_bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("ryza-atlas-texture-layout"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    })
}

/// Creates the linear, clamp-to-edge sampler shared by atlas pages.
#[must_use]
pub fn atlas_sampler(device: &wgpu::Device) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("ryza-atlas-sampler"),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Nearest,
        ..Default::default()
    })
}

/// Clonable `wgpu` handle bundle plus the shared atlas bind group layout and sampler.
#[derive(Debug, Clone)]
pub struct AtlasTextureUploader {
    device: wgpu::Device,
    queue: wgpu::Queue,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
}

impl AtlasTextureUploader {
    /// Creates the shared atlas layout and sampler from a device/queue pair.
    #[must_use]
    pub fn new(device: wgpu::Device, queue: wgpu::Queue) -> Self {
        let layout = atlas_bind_group_layout(&device);
        let sampler = atlas_sampler(&device);
        Self {
            device,
            queue,
            layout,
            sampler,
        }
    }

    /// The bind group layout used by every [`AtlasTextureSlot`].
    #[must_use]
    pub fn layout(&self) -> &wgpu::BindGroupLayout {
        &self.layout
    }

    /// The shared linear clamp-to-edge sampler.
    #[must_use]
    pub fn sampler(&self) -> &wgpu::Sampler {
        &self.sampler
    }

    /// Combines the caller's optional edge cap with the device's
    /// `max_texture_dimension_2d`, so an atlas larger than the GPU supports is box-downsampled
    /// on the CPU instead of failing `create_texture` validation (NSH requests the adapter's
    /// own limits, which are `4096` on some mobile GPUs).
    #[must_use]
    pub fn clamp_max_dim(&self, max_dim: Option<u32>) -> Option<u32> {
        let device_max = self.device.limits().max_texture_dimension_2d;
        Some(max_dim.map_or(device_max, |cap| cap.min(device_max)))
    }

    /// Decodes, premultiplies, optionally caps, and uploads a PNG into `slot`.
    ///
    /// `max_dim` is further limited by [`Self::clamp_max_dim`]. Returns the decoded
    /// dimensions now resident in the slot.
    ///
    /// # Errors
    ///
    /// Propagates [`decode_png_premultiplied`] errors.
    pub fn upload_png(
        &self,
        slot: &mut AtlasTextureSlot,
        label: &str,
        png_bytes: &[u8],
        max_dim: Option<u32>,
    ) -> Result<[u32; 2], TextureError> {
        let image = decode_png_premultiplied(png_bytes, self.clamp_max_dim(max_dim))?;
        slot.upload(self, label, &image);
        Ok([image.width, image.height])
    }
}

/// One atlas page's GPU texture and bind group.
///
/// [`AtlasTextureSlot::upload`] evicts the outgoing GPU resources before creating the
/// incoming texture so swapping outfits/variants never doubles peak VRAM.
#[derive(Default)]
pub struct AtlasTextureSlot {
    texture: Option<wgpu::Texture>,
    bind_group: Option<wgpu::BindGroup>,
    size: Option<[u32; 2]>,
}

impl AtlasTextureSlot {
    /// Creates an empty slot.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Drops the outgoing texture and bind group before a new upload is created.
    pub fn evict(&mut self) {
        // The bind group holds a view of the texture; drop both explicitly so the previous
        // outfit's VRAM is released before the incoming outfit allocates.
        self.bind_group = None;
        self.texture = None;
        self.size = None;
    }

    /// True when a GPU texture and bind group are resident.
    #[must_use]
    pub fn is_occupied(&self) -> bool {
        self.bind_group.is_some() && self.texture.is_some()
    }

    /// The resident texture, if any.
    #[must_use]
    pub fn texture(&self) -> Option<&wgpu::Texture> {
        self.texture.as_ref()
    }

    /// The resident bind group (`binding(0)` texture, `binding(1)` sampler), if any.
    #[must_use]
    pub fn bind_group(&self) -> Option<&wgpu::BindGroup> {
        self.bind_group.as_ref()
    }

    /// Resident pixel dimensions after any `max_dim` downsampling, if occupied.
    #[must_use]
    pub fn size(&self) -> Option<[u32; 2]> {
        self.size
    }

    /// Evicts any outgoing GPU resources, then uploads `image` and creates its bind group.
    pub fn upload(&mut self, uploader: &AtlasTextureUploader, label: &str, image: &CpuTexture) {
        self.evict();
        debug_assert_eq!(
            image.rgba.len(),
            dim_usize(image.width) * dim_usize(image.height) * 4,
            "CpuTexture buffer length must match its dimensions"
        );
        let extent = wgpu::Extent3d {
            width: image.width,
            height: image.height,
            depth_or_array_layers: 1,
        };
        let texture = uploader.device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: ATLAS_TEXTURE_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        uploader.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &image.rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(image.width.saturating_mul(4)),
                rows_per_image: Some(image.height),
            },
            extent,
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = uploader
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: &uploader.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&uploader.sampler),
                    },
                ],
            });
        self.texture = Some(texture);
        self.bind_group = Some(bind_group);
        self.size = Some([image.width, image.height]);
    }
}

/// Rejects PNG/atlas dimensions with an edge above [`MAX_ATLAS_DIM`].
///
/// # Errors
///
/// Returns [`TextureError::TooLarge`] for oversized edges.
pub fn check_atlas_dims(width: u32, height: u32) -> Result<(), TextureError> {
    if width > MAX_ATLAS_DIM || height > MAX_ATLAS_DIM {
        return Err(TextureError::TooLarge {
            width,
            height,
            max: MAX_ATLAS_DIM,
        });
    }
    Ok(())
}

fn expected_rgba_len(width: u32, height: u32) -> Result<usize, TextureError> {
    if width == 0 || height == 0 {
        return Err(TextureError::InvalidDimensions { width, height });
    }
    let invalid = || TextureError::InvalidDimensions { width, height };
    let pixels = usize::try_from(width)
        .ok()
        .and_then(|w| usize::try_from(height).ok().and_then(|h| w.checked_mul(h)))
        .ok_or_else(invalid)?;
    pixels.checked_mul(4).ok_or_else(invalid)
}

fn dim_usize(value: u32) -> usize {
    usize::try_from(value).unwrap_or(usize::MAX)
}

/// Returns `Some((width, height))` for a valid PNG signature + IHDR header.
#[must_use]
pub fn png_dimensions(png_bytes: &[u8]) -> Option<(u32, u32)> {
    const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    if png_bytes.len() < 24
        || png_bytes.get(..8) != Some(SIGNATURE.as_slice())
        || png_bytes.get(12..16) != Some(b"IHDR".as_slice())
    {
        return None;
    }
    let width = u32::from_be_bytes([png_bytes[16], png_bytes[17], png_bytes[18], png_bytes[19]]);
    let height = u32::from_be_bytes([png_bytes[20], png_bytes[21], png_bytes[22], png_bytes[23]]);
    Some((width, height))
}

fn rgba8_from_frame(
    frame_bytes: &[u8],
    info: &png::OutputInfo,
    expected: usize,
) -> Result<Vec<u8>, TextureError> {
    if info.bit_depth != BitDepth::Eight {
        return Err(TextureError::UnsupportedFormat {
            color_type: info.color_type,
            bit_depth: info.bit_depth,
        });
    }
    let width = dim_usize(info.width);
    let height = dim_usize(info.height);
    match info.color_type {
        ColorType::Rgba => {
            if info.line_size == width.saturating_mul(4)
                && let Some(rgba) = frame_bytes.get(..expected)
            {
                return Ok(rgba.to_vec());
            }
        }
        ColorType::Rgb | ColorType::GrayscaleAlpha | ColorType::Grayscale => {}
        ColorType::Indexed => {
            return Err(TextureError::UnsupportedFormat {
                color_type: ColorType::Indexed,
                bit_depth: info.bit_depth,
            });
        }
    }

    let channels = match info.color_type {
        ColorType::Rgba => 4,
        ColorType::Rgb => 3,
        ColorType::GrayscaleAlpha => 2,
        ColorType::Grayscale => 1,
        ColorType::Indexed => {
            return Err(TextureError::UnsupportedFormat {
                color_type: ColorType::Indexed,
                bit_depth: info.bit_depth,
            });
        }
    };
    let row_bytes = width.saturating_mul(channels);
    let frame_size = info.line_size.saturating_mul(height);
    if frame_bytes.len() < frame_size {
        return Err(TextureError::BufferSizeMismatch {
            width: info.width,
            height: info.height,
            actual: frame_bytes.len(),
        });
    }
    let mut out = Vec::new();
    out.try_reserve_exact(expected)
        .map_err(|_| TextureError::AllocationFailed {
            width: info.width,
            height: info.height,
        })?;
    for row_index in 0..height {
        let start = row_index * info.line_size;
        let end = start + row_bytes;
        let Some(row) = frame_bytes.get(start..end) else {
            return Err(TextureError::BufferSizeMismatch {
                width: info.width,
                height: info.height,
                actual: frame_bytes.len(),
            });
        };
        match info.color_type {
            ColorType::Rgba => out.extend_from_slice(row),
            ColorType::Rgb => {
                for pixel in row.as_chunks::<3>().0 {
                    out.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
                }
            }
            ColorType::GrayscaleAlpha => {
                for pixel in row.as_chunks::<2>().0 {
                    out.extend_from_slice(&[pixel[0], pixel[0], pixel[0], pixel[1]]);
                }
            }
            ColorType::Grayscale => {
                for &gray in row {
                    out.extend_from_slice(&[gray, gray, gray, 255]);
                }
            }
            ColorType::Indexed => {
                return Err(TextureError::UnsupportedFormat {
                    color_type: ColorType::Indexed,
                    bit_depth: info.bit_depth,
                });
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_png(color: ColorType, width: u32, height: u32, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(color);
        encoder.set_depth(BitDepth::Eight);
        let mut writer = encoder.write_header().expect("png header");
        writer.write_image_data(data).expect("png data");
        writer.finish().expect("png finish");
        out
    }

    #[test]
    fn premultiply_rgb_by_alpha_uses_rounded_integer_math() {
        let mut pixels = [255, 128, 0, 128, 200, 100, 50, 255, 99, 88, 77, 0];
        premultiply_rgba_in_place(&mut pixels);
        assert_eq!(
            pixels,
            [128, 64, 0, 128, 200, 100, 50, 255, 0, 0, 0, 0],
            "premultiplied channels should match rounded PixiJS upload math"
        );
    }

    #[test]
    fn decode_png_premultiplies_straight_alpha_pixels() {
        let png = encode_png(ColorType::Rgba, 2, 1, &[255, 128, 0, 128, 10, 20, 30, 255]);
        let image = decode_png_premultiplied(&png, None).expect("decode");
        assert_eq!((image.width, image.height), (2, 1));
        assert_eq!(image.rgba, vec![128, 64, 0, 128, 10, 20, 30, 255]);
    }

    #[test]
    fn decode_png_converts_rgb_png_to_opaque_rgba() {
        let png = encode_png(ColorType::Rgb, 2, 1, &[1, 2, 3, 200, 150, 100]);
        let image = decode_png_premultiplied(&png, None).expect("decode");
        assert_eq!(image.rgba, vec![1, 2, 3, 255, 200, 150, 100, 255]);
    }

    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = !0_u32;
        for &byte in bytes {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 == 0 {
                    crc >> 1
                } else {
                    0xEDB8_8320 ^ (crc >> 1)
                };
            }
        }
        !crc
    }

    fn push_chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
        out.extend_from_slice(&u32::try_from(data.len()).expect("chunk len").to_be_bytes());
        let start = out.len();
        out.extend_from_slice(&kind);
        out.extend_from_slice(data);
        let crc = crc32(&out[start..]);
        out.extend_from_slice(&crc.to_be_bytes());
    }

    /// A well-formed PNG prefix (signature, IHDR, start of IDAT) declaring any size, with
    /// no pixel data: a few dozen bytes that would decode to `width * height * 4`.
    fn png_bomb(width: u32, height: u32) -> Vec<u8> {
        let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        push_chunk(&mut out, *b"IHDR", &ihdr);
        push_chunk(&mut out, *b"IDAT", &[0x78, 0x9c]);
        out
    }

    #[test]
    fn decode_rejects_an_oversized_ihdr_before_allocating_pixels() {
        let png = png_bomb(30_000, 30_000);

        let err = decode_png_straight_rgba8(&png).expect_err("oversized png");

        assert!(
            matches!(
                err,
                TextureError::TooLarge {
                    width: 30_000,
                    height: 30_000,
                    max: MAX_ATLAS_DIM
                }
            ),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn atlas_dimension_check_accepts_the_limit_and_rejects_one_past_it() {
        assert!(check_atlas_dims(MAX_ATLAS_DIM, MAX_ATLAS_DIM).is_ok());
        assert!(check_atlas_dims(4096, 3148).is_ok());
        assert!(matches!(
            check_atlas_dims(MAX_ATLAS_DIM + 1, 1),
            Err(TextureError::TooLarge { .. })
        ));
        assert!(matches!(
            check_atlas_dims(1, MAX_ATLAS_DIM + 1),
            Err(TextureError::TooLarge { .. })
        ));
    }

    #[test]
    fn decode_png_rejects_invalid_bytes() {
        let err = decode_png_premultiplied(b"not a png", None).expect_err("invalid png");
        assert!(
            matches!(err, TextureError::Decode(_)),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn downsample_2x2_averages_premultiplied_pixels_exactly() {
        let source = CpuTexture::from_premultiplied(
            2,
            2,
            vec![
                100, 50, 0, 100, // top-left
                20, 0, 40, 100, // top-right
                0, 80, 0, 0, // bottom-left (transparent)
                200, 100, 100, 200, // bottom-right
            ],
        )
        .expect("source");
        let out = downsample_2x2_premultiplied(&source).expect("downsample");
        assert_eq!((out.width, out.height), (1, 1));
        assert_eq!(out.rgba, vec![80, 58, 35, 100]);
        assert!(out.rgba[0] <= out.rgba[3]);
        assert!(out.rgba[1] <= out.rgba[3]);
        assert!(out.rgba[2] <= out.rgba[3]);
    }

    #[test]
    fn max_dim_cap_repeats_2x2_downsampling_and_preserves_premultiplication() {
        // 20x12 semi-transparent gradient; capping at 4 needs 20->10->5->2 and 12->6->3->1.
        let width = 20;
        let height = 12;
        let mut straight = Vec::with_capacity(20 * 12 * 4);
        for y in 0..height {
            for x in 0..width {
                let alpha = u8::try_from(40 + ((x * 7 + y * 11) % 200)).expect("alpha");
                let channel = |value: u32| u8::try_from(value % 256).expect("channel");
                straight.extend_from_slice(&[
                    channel(x * 13 + y),
                    channel(y * 19 + x * 3),
                    channel(x * y + 17),
                    alpha,
                ]);
            }
        }
        let png = encode_png(ColorType::Rgba, width, height, &straight);
        let capped = decode_png_premultiplied(&png, Some(4)).expect("decode capped");
        assert_eq!((capped.width, capped.height), (2, 1));
        assert!(
            capped
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| pixel[0] <= pixel[3] && pixel[1] <= pixel[3] && pixel[2] <= pixel[3]),
            "every averaged pixel must stay premultiplied"
        );
    }

    #[test]
    fn max_dim_cap_leaves_small_images_untouched() {
        let image = CpuTexture::from_premultiplied(
            2,
            2,
            vec![
                10, 20, 30, 255, 10, 20, 30, 255, 10, 20, 30, 255, 10, 20, 30, 255,
            ],
        )
        .expect("img");
        let same = apply_max_dim(image.clone(), Some(2048)).expect("cap");
        assert_eq!(same, image);
    }

    #[test]
    fn odd_sized_downsample_uses_only_available_pixels() {
        // 3x1 -> 1x1 (floor), averaging pixels 0 and 1 only.
        let source = CpuTexture::from_premultiplied(
            3,
            1,
            vec![100, 100, 100, 100, 200, 200, 200, 200, 255, 255, 255, 255],
        )
        .expect("source");
        let out = downsample_2x2_premultiplied(&source).expect("downsample");
        assert_eq!((out.width, out.height), (1, 1));
        assert_eq!(out.rgba, vec![150, 150, 150, 150]);
    }

    #[test]
    fn png_dimensions_reads_ihdr_and_rejects_bad_headers() {
        let png = encode_png(ColorType::Rgba, 7, 5, &[0; 7 * 5 * 4]);
        assert_eq!(png_dimensions(&png), Some((7, 5)));
        assert_eq!(png_dimensions(b"short"), None);
        let mut wrong_chunk = png;
        wrong_chunk[12..16].copy_from_slice(b"IDAT");
        assert_eq!(png_dimensions(&wrong_chunk), None);
    }

    #[test]
    fn empty_atlas_slot_eviction_is_idempotent() {
        let mut slot = AtlasTextureSlot::new();
        assert!(!slot.is_occupied());
        slot.evict();
        assert!(!slot.is_occupied());
        assert!(slot.bind_group().is_none());
        assert!(slot.texture().is_none());
        assert!(slot.size().is_none());
    }
}
