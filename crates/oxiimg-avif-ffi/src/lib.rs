//! Safe, isolated FFI bindings over `libavif-sys` and `libaom-sys` for `oxiimg`.
//!
//! This crate is the sole workspace crate permitted to invoke `unsafe` code. Every native
//! allocation is managed by an RAII drop guard, every input slice and parameter is validated
//! before crossing the FFI boundary, and every reachable `unsafe` block and error path is
//! covered by dedicated unit tests.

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

    fn pad_rows(
        packed: &[u8],
        width: u32,
        height: u32,
        bpp: usize,
        pad: usize,
    ) -> (Vec<u8>, usize) {
        let row_bytes = (width as usize) * bpp;
        let stride = row_bytes + pad;
        let mut out = Vec::with_capacity(stride * (height as usize));
        for y in 0..(height as usize) {
            out.extend_from_slice(&packed[y * row_bytes..(y + 1) * row_bytes]);
            // Fill padding with sentinel bytes that would corrupt output if stride were ignored.
            out.extend(std::iter::repeat_n(0xAAu8, pad));
        }
        (out, stride)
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

        let bad_qa = AvifEncodeConfig {
            quality_alpha: 101,
            ..Default::default()
        };
        assert!(matches!(
            encode_avif(view, &bad_qa),
            Err(AvifFfiError::InvalidParameter {
                name: "quality_alpha",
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

        let bad_tile_r = AvifEncodeConfig {
            tile_rows_log2: 7,
            ..Default::default()
        };
        assert!(matches!(
            encode_avif(view, &bad_tile_r),
            Err(AvifFfiError::InvalidParameter {
                name: "tile_rows_log2",
                ..
            })
        ));

        let bad_tile_c = AvifEncodeConfig {
            tile_cols_log2: 7,
            ..Default::default()
        };
        assert!(matches!(
            encode_avif(view, &bad_tile_c),
            Err(AvifFfiError::InvalidParameter {
                name: "tile_cols_log2",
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

        let empty_key = AvifEncodeConfig {
            codec_options: vec![(String::new(), "iq".to_owned())],
            ..Default::default()
        };
        assert!(matches!(
            encode_avif(view, &empty_key),
            Err(AvifFfiError::InvalidParameter {
                name: "codec_options",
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
    fn encodes_and_decodes_yuv400_yuv422_yuv444_10bit_and_rgb8_to_yuv400() {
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

        // RGB8 encoded directly into monochrome Yuv400.
        let rgb_to_mono = encode_avif(
            rgb_view,
            &AvifEncodeConfig {
                quality: 80,
                speed: 8,
                chroma: YuvFormat::Yuv400,
                tune: Some(AvifTune::Psnr),
                ..Default::default()
            },
        )
        .unwrap();
        let rgb_to_mono_dec = decode_avif(&rgb_to_mono).unwrap();
        assert_eq!(rgb_to_mono_dec.yuv_format, YuvFormat::Yuv400);
        assert_eq!((rgb_to_mono_dec.width, rgb_to_mono_dec.height), (64, 64));

        // Yuv422 with AvifTune::Psnr.
        let yuv422_avif = encode_avif(
            rgb_view,
            &AvifEncodeConfig {
                quality: 80,
                speed: 8,
                chroma: YuvFormat::Yuv422,
                tune: Some(AvifTune::Psnr),
                ..Default::default()
            },
        )
        .unwrap();
        let yuv422_dec = decode_avif(&yuv422_avif).unwrap();
        assert_eq!(yuv422_dec.yuv_format, YuvFormat::Yuv422);
        assert_eq!((yuv422_dec.width, yuv422_dec.height), (64, 64));

        // Yuv444 10-bit with AvifTune::Ssim.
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
    fn encodes_padded_stride_views_across_gray8_rgb8_and_rgba8() {
        let gray = sample_gray_pattern(48, 32);
        let (gray_pad, gray_stride) = pad_rows(&gray, 48, 32, 1, 7);
        let gray_view =
            RawImageView::new(&gray_pad, 48, 32, gray_stride, PixelLayout::Gray8).unwrap();
        let gray_enc = encode_avif(
            gray_view,
            &AvifEncodeConfig {
                quality: 90,
                speed: 8,
                chroma: YuvFormat::Yuv400,
                ..Default::default()
            },
        )
        .unwrap();
        let gray_dec = decode_avif(&gray_enc).unwrap();
        assert_eq!((gray_dec.width, gray_dec.height), (48, 32));
        // Top-left block in sample_gray_pattern is 240, not 0xAA padding.
        assert!(gray_dec.bytes[0] > 220);

        let rgb = sample_rgb_gradient(48, 32);
        let (rgb_pad, rgb_stride) = pad_rows(&rgb, 48, 32, 3, 11);
        let rgb_view = RawImageView::new(&rgb_pad, 48, 32, rgb_stride, PixelLayout::Rgb8).unwrap();
        let rgb_enc = encode_avif(
            rgb_view,
            &AvifEncodeConfig {
                quality: 85,
                speed: 8,
                ..Default::default()
            },
        )
        .unwrap();
        let rgb_dec = decode_avif(&rgb_enc).unwrap();
        assert_eq!((rgb_dec.width, rgb_dec.height), (48, 32));
        assert!(!rgb_dec.has_alpha);

        let rgba = sample_rgba_pattern(48, 32);
        let (rgba_pad, rgba_stride) = pad_rows(&rgba, 48, 32, 4, 16);
        let rgba_view =
            RawImageView::new(&rgba_pad, 48, 32, rgba_stride, PixelLayout::Rgba8).unwrap();
        let rgba_enc = encode_avif(
            rgba_view,
            &AvifEncodeConfig {
                quality: 85,
                quality_alpha: 90,
                speed: 8,
                ..Default::default()
            },
        )
        .unwrap();
        let rgba_dec = decode_avif(&rgba_enc).unwrap();
        assert_eq!((rgba_dec.width, rgba_dec.height), (48, 32));
        assert!(rgba_dec.has_alpha);
        assert!(rgba_dec.bytes[3] > 240);
    }

    #[test]
    fn round_trips_auto_tiling_limited_range_cicp_threads_and_empty_metadata() {
        let rgb = sample_rgb_gradient(64, 64);
        let view = RawImageView::from_packed(&rgb, 64, 64, PixelLayout::Rgb8).unwrap();

        let explicit_cicp = Cicp {
            color_primaries: 1,
            transfer_characteristics: 1,
            matrix_coefficients: 6,
            range: ColorRange::Limited,
        };

        for threads in [0usize, 1, 100] {
            let cfg = AvifEncodeConfig {
                quality: 75,
                speed: 8,
                auto_tiling: true,
                tile_rows_log2: 0,
                tile_cols_log2: 0,
                enable_qm: Some(false),
                threads,
                metadata: ImageMetadata {
                    icc: Some(Vec::new()),
                    exif: Some(Vec::new()),
                    xmp: Some(Vec::new()),
                    cicp: Some(explicit_cicp),
                },
                ..Default::default()
            };
            let encoded = encode_avif(view, &cfg).unwrap();
            let decoded = decode_avif(&encoded).unwrap();
            assert_eq!(decoded.metadata.icc, None);
            assert_eq!(decoded.metadata.exif, None);
            assert_eq!(decoded.metadata.xmp, None);
            assert_eq!(decoded.metadata.cicp, Some(explicit_cicp));
        }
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
    fn enforces_decode_limits_deterministically_and_covers_early_error_exits() {
        // `is_avif_header` edge cases.
        assert!(!is_avif_header(&[]));
        assert!(!is_avif_header(b"0123456789a"));
        assert!(!is_avif_header(b"\0\0\0\x14ftypisom\0\0\0\0isom"));

        // Empty and corrupt decode rejection (post-allocation AvifDecoderGuard drop path).
        assert!(matches!(decode_avif(&[]), Err(AvifFfiError::EmptyInput)));
        assert!(matches!(
            decode_avif(b"not-a-valid-avif-stream-at-all"),
            Err(AvifFfiError::LibAvif {
                operation: "avifDecoderParse",
                ..
            })
        ));

        let rgb = sample_rgb_gradient(64, 64);
        let view = RawImageView::from_packed(&rgb, 64, 64, PixelLayout::Rgb8).unwrap();

        // Post-allocation `avifImageRGBToYUV` failure (IDENTITY matrix requires YUV444 or YUV400).
        let bad_matrix = AvifEncodeConfig {
            speed: 8,
            chroma: YuvFormat::Yuv420,
            metadata: ImageMetadata {
                cicp: Some(Cicp {
                    color_primaries: 1,
                    transfer_characteristics: 13,
                    matrix_coefficients: 0,
                    range: ColorRange::Full,
                }),
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(matches!(
            encode_avif(view, &bad_matrix),
            Err(AvifFfiError::LibAvif {
                operation: "avifImageRGBToYUV",
                ..
            })
        ));

        // Post-allocation `avifEncoderWrite` failure (invalid libaom codec option).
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
        assert!(is_avif_header(&encoded));

        // Zero decode limits rejected before allocating native decoder.
        assert!(matches!(
            decode_avif_with_limits(
                &encoded,
                DecodeLimits {
                    max_dimension: 0,
                    max_pixels: 1000,
                }
            ),
            Err(AvifFfiError::InvalidParameter { name: "limits", .. })
        ));
        assert!(matches!(
            decode_avif_with_limits(
                &encoded,
                DecodeLimits {
                    max_dimension: 1000,
                    max_pixels: 0,
                }
            ),
            Err(AvifFfiError::InvalidParameter { name: "limits", .. })
        ));

        // Deterministic `DimensionsExceedLimit` when max_dimension < width.
        assert!(matches!(
            decode_avif_with_limits(
                &encoded,
                DecodeLimits {
                    max_dimension: 32,
                    max_pixels: 1_000_000,
                }
            ),
            Err(AvifFfiError::DimensionsExceedLimit {
                width: 64,
                height: 64,
                max_dimension: 32,
                max_pixels: 1_000_000,
            })
        ));

        // Deterministic `DimensionsExceedLimit` when max_dimension >= 64 but max_pixels < 64*64.
        assert!(matches!(
            decode_avif_with_limits(
                &encoded,
                DecodeLimits {
                    max_dimension: 128,
                    max_pixels: 2048,
                }
            ),
            Err(AvifFfiError::DimensionsExceedLimit {
                width: 64,
                height: 64,
                max_dimension: 128,
                max_pixels: 2048,
            })
        ));

        assert!(!libavif_version().is_empty());
    }
}
