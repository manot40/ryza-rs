//! Audio decoding via `symphonia`.
//!
//! Decodes in-memory byte buffers (typically read from
//! [`shared::AssetStore`]) in `.m4a` (AAC/MP4), `.wav`, `.mp3`, and `.ogg`
//! into interleaved `f32` PCM resampled to a requested output-device sample
//! rate, without the silence encoders pad around the audio.

use std::io::Cursor;
use std::ops::Range;
use std::path::Path;

use shared::{AssetError, AssetStore};
use symphonia::core::audio::{AudioBufferRef, SampleBuffer};
use symphonia::core::codecs::{CODEC_TYPE_NULL, DecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, FormatReader};
use symphonia::core::io::{MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use thiserror::Error;

/// Failures while decoding audio.
#[derive(Debug, Error)]
pub enum AudioDecodeError {
    /// Reading the asset through [`AssetStore`] failed.
    #[error("asset lookup failed: {0}")]
    Asset(#[from] AssetError),
    /// The container/codec is unsupported or the bytes could not be probed.
    #[error("unsupported or malformed audio: {0}")]
    Unsupported(String),
    /// Decoding a probed stream failed.
    #[error("audio decode failed: {0}")]
    Decode(String),
    /// The container had no decodable audio track.
    #[error("audio has no decodable track")]
    NoTrack,
}

/// Result alias for decoding operations.
pub type AudioDecodeResult<T> = Result<T, AudioDecodeError>;

/// Decoded interleaved `f32` PCM at a fixed sample rate.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DecodedAudio {
    /// Sample rate in Hz.
    pub sample_rate: u32,
    /// Interleaved channel count.
    pub channels: u16,
    /// Interleaved samples (`frames * channels` long).
    pub samples: Vec<f32>,
}

impl DecodedAudio {
    /// Builds a decoded buffer from raw parts.
    #[must_use]
    pub fn new(sample_rate: u32, channels: u16, samples: Vec<f32>) -> Self {
        Self {
            sample_rate,
            channels,
            samples,
        }
    }

    /// Number of frames (samples per channel).
    #[must_use]
    pub fn frames(&self) -> usize {
        if self.channels == 0 {
            0
        } else {
            self.samples.len() / usize::from(self.channels)
        }
    }

    /// True when there is no audio data.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.channels == 0 || self.samples.is_empty()
    }

    /// Duration in milliseconds (`0` for an empty or invalid-rate buffer).
    #[must_use]
    pub fn duration_ms(&self) -> u64 {
        if self.sample_rate == 0 {
            return 0;
        }
        let frames = self.frames() as u64;
        frames.saturating_mul(1000) / u64::from(self.sample_rate)
    }

    /// Sample for output channel `channel` at `frame`.
    ///
    /// Mono sources expand to every output channel; extra output channels
    /// clamp to the last source channel.
    #[must_use]
    pub fn sample_at(&self, frame: usize, channel: usize) -> f32 {
        let channels = usize::from(self.channels);
        if channels == 0 || frame >= self.frames() {
            return 0.0;
        }
        if channels == 1 {
            return self.samples.get(frame).copied().unwrap_or(0.0);
        }
        let index = frame * channels + channel.min(channels - 1);
        self.samples.get(index).copied().unwrap_or(0.0)
    }
}

/// Decodes an in-memory audio buffer into interleaved `f32` PCM at
/// `target_rate`.
///
/// `extension` is an optional hint such as `"m4a"` or `"wav"` that helps the
/// container probe.
///
/// # Errors
///
/// Returns [`AudioDecodeError::Unsupported`] when probing/decoder setup
/// fails, [`AudioDecodeError::NoTrack`] when no audio track exists, and
/// [`AudioDecodeError::Decode`] when the stream produces no audio or a
/// fatal decode error occurs.
pub fn decode_bytes(
    bytes: impl Into<Vec<u8>>,
    extension: Option<&str>,
    target_rate: u32,
) -> AudioDecodeResult<DecodedAudio> {
    let source = MediaSourceStream::new(
        Box::new(Cursor::new(bytes.into())),
        MediaSourceStreamOptions::default(),
    );
    let mut hint = Hint::new();
    if let Some(ext) = extension {
        hint.with_extension(ext);
    }
    let options = FormatOptions {
        enable_gapless: true,
        ..FormatOptions::default()
    };
    let mut format = symphonia::default::get_probe()
        .format(&hint, source, &options, &MetadataOptions::default())
        .map_err(|error| AudioDecodeError::Unsupported(error.to_string()))?
        .format;
    decode_format(format.as_mut(), target_rate)
}

/// Reads an asset from `store` and decodes it at `target_rate`.
///
/// # Errors
///
/// Propagates [`AudioDecodeError::Asset`] when lookup fails and the same
/// errors as [`decode_bytes`] for malformed audio.
pub fn decode_asset(
    store: &dyn AssetStore,
    rel: &str,
    target_rate: u32,
) -> AudioDecodeResult<DecodedAudio> {
    let extension = Path::new(rel).extension().and_then(|ext| ext.to_str());
    decode_bytes(store.read(rel)?, extension, target_rate)
}

/// Frames that hold real audio according to an iTunes `iTunSMPB` tag
/// (` <reserved> <priming> <padding> <length> ...`, hexadecimal).
///
/// AAC encoders pad both ends with silence, and symphonia's MP4 reader does
/// not trim it: every bundled loop would drop out for 64 ms per repeat.
fn itunes_audio_frames(tag: &str) -> Option<Range<usize>> {
    let mut fields = tag.split_ascii_whitespace().skip(1);
    let mut next = || usize::from_str_radix(fields.next()?, 16).ok();
    let (start, _padding, length) = (next()?, next()?, next()?);
    (length > 0).then(|| start..start.saturating_add(length))
}

fn decode_format(
    format: &mut dyn FormatReader,
    target_rate: u32,
) -> AudioDecodeResult<DecodedAudio> {
    let (track_id, codec_params) = {
        let track = format
            .tracks()
            .iter()
            .find(|track| track.codec_params.codec != CODEC_TYPE_NULL)
            .ok_or(AudioDecodeError::NoTrack)?;
        (track.id, track.codec_params.clone())
    };
    let mut decoder = symphonia::default::get_codecs()
        .make(&codec_params, &DecoderOptions::default())
        .map_err(|error| AudioDecodeError::Unsupported(error.to_string()))?;

    let mut source_rate = 0_u32;
    let mut source_channels = 0_u16;
    let mut samples: Vec<f32> = Vec::new();

    loop {
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            Err(SymphoniaError::IoError(error))
                if error.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(SymphoniaError::ResetRequired) => break,
            Err(error) => return Err(AudioDecodeError::Decode(error.to_string())),
        };
        if packet.track_id() != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(decoded) => {
                let spec = *decoded.spec();
                if source_rate == 0 {
                    source_rate = spec.rate;
                    source_channels = spec.channels.count() as u16;
                }
                append_interleaved(&mut samples, decoded);
            }
            // Recoverable per-packet decode errors are skipped (symphonia
            // recommends continuing to the next packet).
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(SymphoniaError::IoError(error))
                if error.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(error) => return Err(AudioDecodeError::Decode(error.to_string())),
        }
    }

    let channels = usize::from(source_channels);
    let audio_frames = format.metadata().current().and_then(|revision| {
        let tag = revision
            .tags()
            .iter()
            .find(|tag| tag.key.ends_with("iTunSMPB"))?;
        itunes_audio_frames(&tag.value.to_string())
    });
    if let Some(frames) = audio_frames {
        samples.truncate(frames.end.saturating_mul(channels));
        samples.drain(..frames.start.saturating_mul(channels).min(samples.len()));
    }
    if source_rate == 0 || channels == 0 {
        return Err(AudioDecodeError::Decode(
            "stream decoded no audio frames".to_owned(),
        ));
    }
    let samples = if source_rate == target_rate {
        samples
    } else {
        resample_interleaved(&samples, channels, source_rate, target_rate)
    };
    Ok(DecodedAudio {
        sample_rate: target_rate,
        channels: source_channels,
        samples,
    })
}

fn append_interleaved(destination: &mut Vec<f32>, decoded: AudioBufferRef<'_>) {
    let spec = *decoded.spec();
    let mut buffer = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
    buffer.copy_interleaved_ref(decoded);
    destination.extend_from_slice(buffer.samples());
}

fn resample_interleaved(
    samples: &[f32],
    channels: usize,
    source_rate: u32,
    target_rate: u32,
) -> Vec<f32> {
    if channels == 0 || source_rate == 0 || target_rate == 0 {
        return Vec::new();
    }
    let source_frames = samples.len() / channels;
    if source_frames == 0 {
        return Vec::new();
    }
    let target_frames = ((source_frames as u64 * u64::from(target_rate)
        + u64::from(source_rate) / 2)
        / u64::from(source_rate)) as usize;
    let ratio = f64::from(source_rate) / f64::from(target_rate);
    let mut out = Vec::with_capacity(target_frames * channels);
    let last_frame = source_frames - 1;
    for out_frame in 0..target_frames {
        let position = out_frame as f64 * ratio;
        let floor = position.floor();
        let base = (floor.max(0.0) as usize).min(last_frame);
        let next = (base + 1).min(last_frame);
        let frac = (position - floor) as f32;
        for channel in 0..channels {
            let a = samples[base * channels + channel];
            let b = samples[next * channels + channel];
            out.push(a + (b - a) * frac);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a 16-bit PCM WAV fixture in memory.
    fn wav_bytes(sample_rate: u32, channels: u16, samples: &[i16]) -> Vec<u8> {
        let data_size = u32::try_from(samples.len() * 2).expect("fixture size fits u32");
        let block_align = channels * 2;
        let byte_rate = sample_rate * u32::from(channels) * 2;
        let mut out = Vec::with_capacity(44 + samples.len() * 2);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_size).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16_u32.to_le_bytes());
        out.extend_from_slice(&1_u16.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&byte_rate.to_le_bytes());
        out.extend_from_slice(&block_align.to_le_bytes());
        out.extend_from_slice(&16_u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_size.to_le_bytes());
        for sample in samples {
            out.extend_from_slice(&sample.to_le_bytes());
        }
        out
    }

    #[test]
    fn wav_decodes_at_native_rate_with_exact_samples() {
        let pcm = [0_i16, 16384, -16384, 32767];
        let bytes = wav_bytes(24_000, 1, &pcm);
        let decoded = decode_bytes(bytes, Some("wav"), 24_000).expect("decode wav");
        assert_eq!(decoded.sample_rate, 24_000);
        assert_eq!(decoded.channels, 1);
        assert_eq!(decoded.frames(), 4);
        let expected = [0.0_f32, 0.5, -0.5, 32767.0 / 32768.0];
        for (actual, expected) in decoded.samples.iter().zip(expected) {
            assert!(
                (actual - expected).abs() < 1.0e-4,
                "expected {expected}, got {actual}"
            );
        }
    }

    #[test]
    fn wav_resamples_to_target_rate() {
        let pcm = vec![16384_i16; 48];
        let bytes = wav_bytes(24_000, 1, &pcm);
        let decoded = decode_bytes(bytes, None, 48_000).expect("decode + resample");
        assert_eq!(decoded.sample_rate, 48_000);
        assert_eq!(decoded.channels, 1);
        assert_eq!(decoded.frames(), 96);
        assert!(
            decoded
                .samples
                .iter()
                .all(|sample| (sample - 0.5).abs() < 1.0e-3),
            "constant tone must stay constant after resampling"
        );
    }

    #[test]
    fn stereo_wav_preserves_channels() {
        let pcm = [16384_i16, -16384, 16384, -16384];
        let bytes = wav_bytes(16_000, 2, &pcm);
        let decoded = decode_bytes(bytes, Some("WAV"), 16_000).expect("decode stereo");
        assert_eq!(decoded.channels, 2);
        assert_eq!(decoded.frames(), 2);
        assert!((decoded.sample_at(0, 0) - 0.5).abs() < 1.0e-4);
        assert!((decoded.sample_at(0, 1) + 0.5).abs() < 1.0e-4);
    }

    #[test]
    fn corrupt_bytes_report_probe_error() {
        let result = decode_bytes(b"not an audio file", Some("m4a"), 48_000);
        assert!(
            matches!(result, Err(AudioDecodeError::Unsupported(_))),
            "expected Unsupported, got {result:?}"
        );
    }

    #[test]
    fn itunes_gapless_tag_selects_the_audio_between_the_encoder_padding() {
        let tag = " 00000000 00000840 000003C0 000000000057E400 00000000";
        assert_eq!(itunes_audio_frames(tag), Some(2112..2112 + 5_760_000));
        assert_eq!(itunes_audio_frames(" 00000000 00000840"), None);
        assert_eq!(itunes_audio_frames("not hex at all"), None);
    }

    #[test]
    fn decode_asset_reads_through_asset_store() {
        let dir = tempfile::tempdir().expect("tempdir");
        let audio_dir = dir.path().join("audio");
        std::fs::create_dir_all(&audio_dir).expect("mkdir");
        let bytes = wav_bytes(8_000, 1, &[4096_i16; 4]);
        std::fs::write(audio_dir.join("ping.wav"), &bytes).expect("write");
        let store = shared::FsAssetStore::new(dir.path());
        let decoded = decode_asset(&store, "audio/ping.wav", 8_000).expect("decode asset");
        assert_eq!(decoded.frames(), 4);
    }

    #[test]
    #[ignore = "requires local .assets/"]
    fn decodes_real_m4a_from_assets() {
        let discovered = shared::FsAssetStore::discover();
        let base = if discovered.join("_index").is_dir() {
            discovered
        } else {
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.assets")
        };
        let store = shared::FsAssetStore::new(base);
        let voice = decode_asset(&store, "audio/prologue/jp/prologue_01.m4a", 48_000)
            .expect("decode bundled m4a");
        assert!(voice.duration_ms() > 0);
        let ambient = decode_asset(&store, "audio/ambient/amb_001_day.m4a", 48_000)
            .expect("decode bundled loop");
        assert_eq!(ambient.duration_ms(), 120_000, "encoder padding is trimmed");
    }
}
