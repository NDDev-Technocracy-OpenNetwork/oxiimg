//! Safe, isolated FFI bindings over `libavif-sys` and `libaom-sys` for `oxiimg`.
//!
//! This crate is the sole workspace crate permitted to invoke `unsafe` code. Every native
//! allocation is managed by an RAII drop guard, every input slice and parameter is validated
//! before crossing the FFI boundary, and every `unsafe` block is covered by unit tests.

// Keep direct linkage to the workspace-pinned `libaom-sys` explicit.
extern crate libaom_sys;

mod error;
mod native;
mod types;

pub use crate::error::AvifFfiError;
pub use crate::types::{
    AvifEncodeConfig, AvifTune, BitDepth, Cicp, ColorRange, DecodeLimits, DecodedAvif,
    ImageMetadata, MAX_IMAGE_DIMENSION, MAX_IMAGE_PIXELS, PixelLayout, RawImageView, YuvFormat,
};

/// Encodes an 8-bit [`RawImageView`] to AVIF using `libavif` and `libaom`.
///
/// # Errors
///
/// Returns [`AvifFfiError`] if configuration validation fails, an option contains an interior
/// NUL byte, or `libavif` / `libaom` reports an encoding error.
pub fn encode_avif(
    view: RawImageView<'_>,
    config: &AvifEncodeConfig,
) -> Result<Vec<u8>, AvifFfiError> {
    native::encode_avif(view, config)
}

/// Decodes an AVIF bitstream into tightly packed 8-bit `Rgb8` or `Rgba8` pixels using
/// [`DecodeLimits::default`].
///
/// # Errors
///
/// Returns [`AvifFfiError`] if the input is empty, corrupt, unsupported, or exceeds the default
/// dimension or pixel safety limits.
pub fn decode_avif(bytes: &[u8]) -> Result<DecodedAvif, AvifFfiError> {
    native::decode_avif_with_limits(bytes, DecodeLimits::default())
}

/// Decodes an AVIF bitstream while enforcing caller-supplied dimension and pixel caps.
///
/// # Errors
///
/// Returns [`AvifFfiError`] if the input is empty, invalid, or exceeds `limits`.
pub fn decode_avif_with_limits(
    bytes: &[u8],
    limits: DecodeLimits,
) -> Result<DecodedAvif, AvifFfiError> {
    native::decode_avif_with_limits(bytes, limits)
}

/// Returns `true` if `bytes` starts with an AVIF-compatible ISO BMFF `ftyp` header.
#[must_use]
pub fn is_avif_header(bytes: &[u8]) -> bool {
    native::is_avif_header(bytes)
}

/// Returns the version string reported by the linked `libavif` library.
#[must_use]
pub fn libavif_version() -> String {
    native::libavif_version()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_rgb_gradient(width: u32, height: u32) -> Vec<u8> {
        let mut buf = Vec::with_capacity((width * height * 3) as usize);
        for y in 0..height {
            for x in 0..width {
                let r = ((x * 255) / width.max(1)) as u8;
                let g = ((y * 255) / height.max(1)) as u8;
                let b = (((x + y) * 127) / (width + height).max(1)) as u8;
                buf.extend_from_slice(&[r, g, b]);
            }
        }
        buf
    }

    fn sample_rgba_pattern(width: u32, height: u32) -> Vec<u8> {
        let mut buf = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                let r = ((x * 255) / width.max(1)) as u8;
                let g = ((y * 255) / height.max(1)) as u8;
                let b = 180;
                let a = if x < width / 2 { 255 } else { 128 };
                buf.extend_from_slice(&[r, g, b, a]);
            }
        }
        buf
    }

    fn sample_gray_pattern(width: u32, height: u32) -> Vec<u8> {
        let mut buf = Vec::with_capacity((width * height) as usize);
        for y in 0..height {
            for x in 0..width {
                let v = if ((x / 8) + (y / 8)) % 2 == 0 {
                    240
                } else {
                    32
                };
                buf.push(v);
            }
        }
        buf
    }

    #[test]
    fn rejects_zero_dimensions_and_bad_stride_and_short_buffer() {
        let data = [0u8; 16];
        assert!(matches!(
            RawImageView::from_packed(&data, 0, 4, PixelLayout::Rgb8),
            Err(AvifFfiError::InvalidDimensions {
                width: 0,
                height: 4
            })
        ));
        assert!(matches!(
            RawImageView::from_packed(&data, 4, 0, PixelLayout::Rgb8),
            Err(AvifFfiError::InvalidDimensions {
                width: 4,
                height: 0
            })
        ));
        assert!(matches!(
            RawImageView::new(&data, 4, 4, 4, PixelLayout::Rgb8),
            Err(AvifFfiError::InvalidStride {
                stride: 4,
                min_stride: 12
            })
        ));
        assert!(matches!(
            RawImageView::from_packed(&data[..10], 4, 4, PixelLayout::Rgb8),
            Err(AvifFfiError::BufferTooSmall {
                expected: 48,
                actual: 10
            })
        ));
        assert!(matches!(
            RawImageView::new(&data, MAX_IMAGE_DIMENSION + 1, 1, 1, PixelLayout::Gray8),
            Err(AvifFfiError::DimensionsExceedLimit { .. })
        ));
    }

    #[test]
    fn rejects_invalid_config_and_nul_codec_options() {
        let pixels = sample_rgb_gradient(32, 32);
        let view = RawImageView::from_packed(&pixels, 32, 32, PixelLayout::Rgb8).unwrap();

        let bad_q = AvifEncodeConfig {
            quality: 101,
            ..Default::default()
        };
        assert!(matches!(
            encode_avif(view, &bad_q),
            Err(AvifFfiError::InvalidParameter {
                name: "quality",
                ..
            })
        ));

        let bad_speed = AvifEncodeConfig {
            speed: 11,
            ..Default::default()
        };
        assert!(matches!(
            encode_avif(view, &bad_speed),
            Err(AvifFfiError::InvalidParameter { name: "speed", .. })
        ));

        let bad_tile = AvifEncodeConfig {
            tile_rows_log2: 7,
            ..Default::default()
        };
        assert!(matches!(
            encode_avif(view, &bad_tile),
            Err(AvifFfiError::InvalidParameter {
                name: "tile_rows_log2",
                ..
            })
        ));

        let bad_sharpness = AvifEncodeConfig {
            sharpness: Some(8),
            ..Default::default()
        };
        assert!(matches!(
            encode_avif(view, &bad_sharpness),
            Err(AvifFfiError::InvalidParameter {
                name: "sharpness",
                ..
            })
        ));

        let nul_key = AvifEncodeConfig {
            codec_options: vec![("tune\0bad".to_owned(), "iq".to_owned())],
            ..Default::default()
        };
        assert!(matches!(
            encode_avif(view, &nul_key),
            Err(AvifFfiError::InteriorNul { .. })
        ));

        let nul_val = AvifEncodeConfig {
            codec_options: vec![("tune".to_owned(), "iq\0bad".to_owned())],
            ..Default::default()
        };
        assert!(matches!(
            encode_avif(view, &nul_val),
            Err(AvifFfiError::InteriorNul { .. })
        ));
    }

    #[test]
    fn encodes_and_decodes_2x2_tiled_yuv420_tune_iq_and_ssimulacra2() {
        let pixels = sample_rgb_gradient(160, 160);
        let view = RawImageView::from_packed(&pixels, 160, 160, PixelLayout::Rgb8).unwrap();

        let cfg_iq = AvifEncodeConfig {
            quality: 75,
            speed: 8,
            tile_rows_log2: 1,
            tile_cols_log2: 1,
            auto_tiling: false,
            chroma: YuvFormat::Yuv420,
            bit_depth: BitDepth::Bits8,
            tune: Some(AvifTune::Iq),
            sharpness: Some(2),
            enable_qm: Some(true),
            threads: 2,
            ..Default::default()
        };
        let encoded_iq = encode_avif(view, &cfg_iq).unwrap();
        assert!(is_avif_header(&encoded_iq));

        let decoded_iq = decode_avif(&encoded_iq).unwrap();
        assert_eq!(decoded_iq.width, 160);
        assert_eq!(decoded_iq.height, 160);
        assert!(!decoded_iq.has_alpha);
        assert_eq!(decoded_iq.bit_depth, 8);
        assert_eq!(decoded_iq.yuv_format, YuvFormat::Yuv420);
        assert_eq!(decoded_iq.pixel_layout(), PixelLayout::Rgb8);
        assert_eq!(decoded_iq.bytes.len(), 160 * 160 * 3);

        let cfg_ssim2 = AvifEncodeConfig {
            tune: Some(AvifTune::Ssimulacra2),
            tile_rows_log2: 0,
            tile_cols_log2: 0,
            ..cfg_iq
        };
        let encoded_ssim2 = encode_avif(view, &cfg_ssim2).unwrap();
        assert!(is_avif_header(&encoded_ssim2));
        assert_ne!(encoded_iq, encoded_ssim2);

        let decoded_ssim2 = decode_avif(&encoded_ssim2).unwrap();
        assert_eq!(decoded_ssim2.width, 160);
        assert_eq!(decoded_ssim2.height, 160);
    }

    #[test]
    fn encodes_and_decodes_yuv400_gray8_and_yuv444_10bit() {
        let gray = sample_gray_pattern(64, 64);
        let gray_view = RawImageView::from_packed(&gray, 64, 64, PixelLayout::Gray8).unwrap();
        let gray_cfg = AvifEncodeConfig {
            quality: 80,
            speed: 8,
            chroma: YuvFormat::Yuv400,
            bit_depth: BitDepth::Bits8,
            tune: Some(AvifTune::Iq),
            ..Default::default()
        };
        let gray_avif = encode_avif(gray_view, &gray_cfg).unwrap();
        let gray_dec = decode_avif(&gray_avif).unwrap();
        assert_eq!(gray_dec.width, 64);
        assert_eq!(gray_dec.height, 64);
        assert_eq!(gray_dec.yuv_format, YuvFormat::Yuv400);
        assert!(!gray_dec.has_alpha);

        let rgb = sample_rgb_gradient(64, 64);
        let rgb_view = RawImageView::from_packed(&rgb, 64, 64, PixelLayout::Rgb8).unwrap();
        let ten_bit_cfg = AvifEncodeConfig {
            quality: 80,
            speed: 8,
            chroma: YuvFormat::Yuv444,
            bit_depth: BitDepth::Bits10,
            tune: Some(AvifTune::Ssim),
            ..Default::default()
        };
        let ten_bit_avif = encode_avif(rgb_view, &ten_bit_cfg).unwrap();
        let ten_bit_dec = decode_avif(&ten_bit_avif).unwrap();
        assert_eq!(ten_bit_dec.width, 64);
        assert_eq!(ten_bit_dec.height, 64);
        assert_eq!(ten_bit_dec.bit_depth, 10);
        assert_eq!(ten_bit_dec.yuv_format, YuvFormat::Yuv444);
    }

    #[test]
    fn round_trips_alpha_and_icc_exif_xmp_metadata() {
        let rgba = sample_rgba_pattern(64, 64);
        let view = RawImageView::from_packed(&rgba, 64, 64, PixelLayout::Rgba8).unwrap();

        // Minimal little-endian TIFF header for valid EXIF payload.
        let exif = b"II*\0\x08\0\0\0\0\0\0\0".to_vec();
        let icc = b"fake-icc-profile-payload-for-roundtrip".to_vec();
        let xmp = b"<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"/>".to_vec();

        let cfg = AvifEncodeConfig {
            quality: 75,
            quality_alpha: 90,
            speed: 8,
            chroma: YuvFormat::Yuv420,
            metadata: ImageMetadata {
                icc: Some(icc.clone()),
                exif: Some(exif.clone()),
                xmp: Some(xmp.clone()),
                cicp: Some(Cicp::srgb()),
            },
            ..Default::default()
        };

        let encoded = encode_avif(view, &cfg).unwrap();
        let decoded = decode_avif(&encoded).unwrap();
        assert!(decoded.has_alpha);
        assert_eq!(decoded.pixel_layout(), PixelLayout::Rgba8);
        assert_eq!(decoded.bytes.len(), 64 * 64 * 4);
        assert_eq!(decoded.metadata.icc.as_deref(), Some(icc.as_slice()));
        assert_eq!(decoded.metadata.exif.as_deref(), Some(exif.as_slice()));
        assert_eq!(decoded.metadata.xmp.as_deref(), Some(xmp.as_slice()));
        // Verify alpha values survived near 255 on the left and near 128 on the right.
        let left_alpha = decoded.bytes[3];
        let right_alpha = decoded.bytes[(48 * 4) + 3];
        assert!(
            left_alpha > 240,
            "expected opaque left alpha, got {left_alpha}"
        );
        assert!(
            (115..=140).contains(&right_alpha),
            "expected translucent right alpha near 128, got {right_alpha}"
        );
    }

    #[test]
    fn rejects_empty_corrupt_invalid_option_and_oversized_decode() {
        assert!(matches!(decode_avif(&[]), Err(AvifFfiError::EmptyInput)));
        assert!(!is_avif_header(b"not-an-avif"));
        assert!(matches!(
            decode_avif(b"not-a-valid-avif-stream-at-all"),
            Err(AvifFfiError::LibAvif {
                operation: "avifDecoderParse",
                ..
            })
        ));

        let rgb = sample_rgb_gradient(64, 64);
        let view = RawImageView::from_packed(&rgb, 64, 64, PixelLayout::Rgb8).unwrap();

        let bad_aom_opt = AvifEncodeConfig {
            speed: 8,
            codec_options: vec![("nonexistent-aom-option-xyz".to_owned(), "1".to_owned())],
            ..Default::default()
        };
        assert!(matches!(
            encode_avif(view, &bad_aom_opt),
            Err(AvifFfiError::LibAvif {
                operation: "avifEncoderWrite",
                ..
            })
        ));

        let encoded = encode_avif(
            view,
            &AvifEncodeConfig {
                speed: 8,
                ..Default::default()
            },
        )
        .unwrap();
        let tight_limits = DecodeLimits {
            max_dimension: 32,
            max_pixels: 32 * 32,
        };
        assert!(matches!(
            decode_avif_with_limits(&encoded, tight_limits),
            Err(AvifFfiError::DimensionsExceedLimit { .. } | AvifFfiError::LibAvif { .. })
        ));

        assert!(!libavif_version().is_empty());
    }
}
