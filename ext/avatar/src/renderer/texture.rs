//! CPU PNG decode, alpha premultiplication, optional dimension cap, and `wgpu` upload.
//!
//! `.atlas` files omit `pma:true`, while legacy `PixiJS` premultiplied straight-alpha PNGs
//! on upload. Doing the same on the CPU here keeps premultiplied blend states free of dark
//! edge fringes. Atlas textures keep normalized Spine UVs when capped (`2x2` box filter).

use png::{ColorType, Transformations};
use thiserror::Error;

/// GPU texture format shared by every premultiplied atlas page.
///
/// Uses linear-sampling `Rgba8Unorm` (not `Rgba8UnormSrgb`) because
/// [`decode_png_premultiplied`] premultiplies sRGB bytes directly to match legacy `PixiJS`;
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

/// Errors from decoding PNG textures.
#[derive(Debug, Error)]
pub enum TextureError {
    /// PNG decoding failed.
    #[error("failed to decode PNG: {0}")]
    Decode(#[from] png::DecodingError),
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

/// Decodes a PNG of any colour type, premultiplies it on the CPU, and optionally caps its
/// size.
///
/// When `max_dim` is set (`Some(2048)` on low-RAM Android), repeated `2x2` box downsampling
/// runs on the premultiplied pixels until both edges are `<= max_dim`. Spine UVs stay
/// normalized, so atlas regions keep sampling the same area.
///
/// # Errors
///
/// Returns [`TextureError::TooLarge`] when an edge exceeds [`MAX_ATLAS_DIM`] (checked before
/// any pixel allocation) and [`TextureError::Decode`] for malformed PNG data.
pub fn decode_png_premultiplied(
    png_bytes: &[u8],
    max_dim: Option<u32>,
) -> Result<CpuTexture, TextureError> {
    let mut decoder = png::Decoder::new(png_bytes);
    // Every colour type comes out as 8-bit RGBA or gray + alpha.
    decoder.set_transformations(Transformations::normalize_to_color8() | Transformations::ALPHA);
    let mut reader = decoder.read_info()?;
    let (width, height) = reader.info().size();
    check_atlas_dims(width, height)?;
    let mut rgba = vec![0; reader.output_buffer_size()];
    let frame = reader.next_frame(&mut rgba)?;
    if frame.color_type == ColorType::GrayscaleAlpha {
        rgba = rgba
            .as_chunks()
            .0
            .iter()
            .flat_map(|&[gray, alpha]| [gray, gray, gray, alpha])
            .collect();
    }
    premultiply_rgba_in_place(&mut rgba);
    let mut image = CpuTexture {
        width,
        height,
        rgba,
    };
    while max_dim.is_some_and(|limit| image.width.max(image.height) > limit.max(1)) {
        image = downsample_2x2(&image);
    }
    Ok(image)
}

/// Premultiplies RGB by A in place with rounded integer math: `(c * a + 127) / 255`.
fn premultiply_rgba_in_place(rgba: &mut [u8]) {
    for [r, g, b, alpha] in rgba.as_chunks_mut::<4>().0 {
        for channel in [r, g, b] {
            let value = (u32::from(*channel) * u32::from(*alpha) + 127) / 255;
            *channel = u8::try_from(value).unwrap_or(u8::MAX);
        }
    }
}

/// Halves premultiplied RGBA8 with a rounded `2x2` box filter (a 1 px edge stays 1 px).
/// Averaging premultiplied channels keeps every pixel premultiplied (`rgb <= alpha`).
fn downsample_2x2(source: &CpuTexture) -> CpuTexture {
    let pixels = source.rgba.as_chunks::<4>().0;
    let (src_w, src_h) = (source.width as usize, source.height as usize);
    let (width, height) = ((source.width / 2).max(1), (source.height / 2).max(1));
    let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height as usize {
        let rows = [y * 2, (y * 2 + 1).min(src_h - 1)];
        for x in 0..width as usize {
            let columns = [x * 2, (x * 2 + 1).min(src_w - 1)];
            let block = rows.map(|y| columns.map(|x| pixels[y * src_w + x]));
            for channel in 0..4 {
                let sum: u32 = block.iter().flatten().map(|p| u32::from(p[channel])).sum();
                rgba.push(u8::try_from((sum + 2) / 4).unwrap_or(u8::MAX));
            }
        }
    }
    CpuTexture {
        width,
        height,
        rgba,
    }
}

/// Fragment-stage layout entry for a filterable 2D texture.
pub(super) const fn texture_layout_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

/// Fragment-stage layout entry for a filtering sampler.
pub(super) const fn sampler_layout_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}

/// A linear sampler (clamp-to-edge, no mipmaps).
pub(super) fn linear_sampler(device: &wgpu::Device) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("ryza-linear-sampler"),
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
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
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ryza-atlas-texture-layout"),
            entries: &[texture_layout_entry(0), sampler_layout_entry(1)],
        });
        let sampler = linear_sampler(&device);
        Self {
            device,
            queue,
            layout,
            sampler,
        }
    }

    /// The layout of every atlas bind group: `binding(0)` texture, `binding(1)` sampler.
    #[must_use]
    pub fn layout(&self) -> &wgpu::BindGroupLayout {
        &self.layout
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

    /// Uploads `image` and returns its bind group, which keeps the texture alive. Drop the
    /// outgoing page's bind group first so swapping atlases never doubles peak VRAM.
    #[must_use]
    pub fn upload(&self, label: &str, image: &CpuTexture) -> wgpu::BindGroup {
        let extent = wgpu::Extent3d {
            width: image.width,
            height: image.height,
            depth_or_array_layers: 1,
        };
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: ATLAS_TEXTURE_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        self.queue.write_texture(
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
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        })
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

#[cfg(test)]
mod tests {
    use super::*;
    use png::BitDepth;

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

    #[test]
    fn decode_png_expands_gray_and_gray_alpha_pixels() {
        let gray = encode_png(ColorType::Grayscale, 2, 1, &[10, 200]);
        let gray_alpha = encode_png(ColorType::GrayscaleAlpha, 2, 1, &[255, 128, 9, 0]);
        let decode = |png: &[u8]| decode_png_premultiplied(png, None).expect("decode").rgba;
        assert_eq!(decode(&gray), [10, 10, 10, 255, 200, 200, 200, 255]);
        assert_eq!(decode(&gray_alpha), [128, 128, 128, 128, 0, 0, 0, 0]);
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

        let err = decode_png_premultiplied(&png, None).expect_err("oversized png");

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
        let source = CpuTexture {
            width: 2,
            height: 2,
            rgba: vec![
                100, 50, 0, 100, // top-left
                20, 0, 40, 100, // top-right
                0, 80, 0, 0, // bottom-left (transparent)
                200, 100, 100, 200, // bottom-right
            ],
        };
        let out = downsample_2x2(&source);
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
    fn odd_sized_downsample_uses_only_available_pixels() {
        // 3x1 -> 1x1 (floor), averaging pixels 0 and 1 only.
        let source = CpuTexture {
            width: 3,
            height: 1,
            rgba: vec![100, 100, 100, 100, 200, 200, 200, 200, 255, 255, 255, 255],
        };
        let out = downsample_2x2(&source);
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
}
