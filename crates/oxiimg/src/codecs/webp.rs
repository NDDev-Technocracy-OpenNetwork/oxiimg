use std::borrow::Cow;

use webp::{Decoder, Encoder, PixelLayout, WebPConfig};

use crate::codecs::WebpCodec;
use crate::codecs::webp_mux::{WebpMetadata, inspect_webp_canvas, mux_webp_metadata};
use crate::error::OxiimgError;
use crate::pixels::{ImageView, PixelBuffer, PixelFormat, check_image_limits, rgb_to_luma};

/// Parameters for lossy WebP encoding (`sharp_yuv`, never palette-quantized).
#[derive(Debug, Clone)]
pub struct WebpLossyParams {
    /// Quality (`0.0..=100.0`).
    pub quality: f32,
    /// Alpha plane quality (`0..=100`).
    pub alpha_quality: u8,
    /// Compression effort method (`0..=6`; `4` for balanced/archive, `2` for fast-wire).
    pub method: u8,
    /// Enable high-precision sharp RGB-to-YUV conversion (default `true`).
    pub sharp_yuv: bool,
    /// Optional metadata muxed into the resulting WebP container.
    pub metadata: WebpMetadata,
}

impl Default for WebpLossyParams {
    fn default() -> Self {
        Self {
            quality: 80.0,
            alpha_quality: 85,
            method: 4,
            sharp_yuv: true,
            metadata: WebpMetadata::default(),
        }
    }
}

/// Parameters for lossless WebP encoding (VP8L, ideal for palette-quantized documents).
#[derive(Debug, Clone)]
pub struct WebpLosslessParams {
    /// Lossless effort quality (`0.0..=100.0`, default `75.0`).
    pub effort_quality: f32,
    /// Compression effort method (`0..=6`, default `4`).
    pub method: u8,
    /// Preserve exact RGB under transparent pixels (`false` allows better compression).
    pub exact: bool,
    /// Optional metadata muxed into the resulting WebP container.
    pub metadata: WebpMetadata,
}

impl Default for WebpLosslessParams {
    fn default() -> Self {
        Self {
            effort_quality: 75.0,
            method: 4,
            exact: false,
            metadata: WebpMetadata::default(),
        }
    }
}

/// Default WebP backend powered by `webp` (`libwebp`) plus pure-safe RIFF/VP8X metadata muxing.
#[derive(Debug, Clone, Copy, Default)]
pub struct WebpBackend;

impl WebpCodec for WebpBackend {
    fn encode_lossy(
        &self,
        view: ImageView<'_>,
        params: &WebpLossyParams,
    ) -> Result<Vec<u8>, OxiimgError> {
        if !(0.0..=100.0).contains(&params.quality) || !params.quality.is_finite() {
            return Err(OxiimgError::InvalidParameter {
                name: "quality",
                detail: format!("{} must be finite and within 0..=100", params.quality),
            });
        }
        if params.alpha_quality > 100 {
            return Err(OxiimgError::InvalidParameter {
                name: "alpha_quality",
                detail: format!("{} must be within 0..=100", params.alpha_quality),
            });
        }
        if params.method > 6 {
            return Err(OxiimgError::InvalidParameter {
                name: "method",
                detail: format!("{} must be within 0..=6", params.method),
            });
        }

        let mut config = WebPConfig::new()
            .map_err(|()| OxiimgError::Webp("failed to initialize WebPConfig".to_owned()))?;
        config.lossless = 0;
        config.quality = params.quality;
        config.method = i32::from(params.method);
        config.use_sharp_yuv = i32::from(params.sharp_yuv);
        config.alpha_compression = 1;
        config.alpha_quality = i32::from(params.alpha_quality);
        config.thread_level = 1;

        let encoded = encode_with_config(view, &config)?;
        mux_webp_metadata(&encoded, &params.metadata)
    }

    fn encode_lossless(
        &self,
        view: ImageView<'_>,
        params: &WebpLosslessParams,
    ) -> Result<Vec<u8>, OxiimgError> {
        if !(0.0..=100.0).contains(&params.effort_quality) || !params.effort_quality.is_finite() {
            return Err(OxiimgError::InvalidParameter {
                name: "effort_quality",
                detail: format!(
                    "{} must be finite and within 0..=100",
                    params.effort_quality
                ),
            });
        }
        if params.method > 6 {
            return Err(OxiimgError::InvalidParameter {
                name: "method",
                detail: format!("{} must be within 0..=6", params.method),
            });
        }

        let mut config = WebPConfig::new()
            .map_err(|()| OxiimgError::Webp("failed to initialize WebPConfig".to_owned()))?;
        config.lossless = 1;
        config.quality = params.effort_quality;
        config.method = i32::from(params.method);
        config.exact = i32::from(params.exact);
        config.alpha_compression = 0;
        config.thread_level = 1;

        let encoded = encode_with_config(view, &config)?;
        mux_webp_metadata(&encoded, &params.metadata)
    }

    fn decode(&self, bytes: &[u8]) -> Result<PixelBuffer, OxiimgError> {
        let (canvas_w, canvas_h, _) = inspect_webp_canvas(bytes)?;
        check_image_limits(canvas_w, canvas_h)?;
        let decoded = Decoder::new(bytes)
            .decode()
            .ok_or_else(|| OxiimgError::Webp("failed to decode WebP image".to_owned()))?;
        let width = decoded.width();
        let height = decoded.height();
        let format = match decoded.layout() {
            PixelLayout::Rgb => PixelFormat::Rgb8,
            PixelLayout::Rgba => PixelFormat::Rgba8,
        };
        PixelBuffer::new(decoded.to_vec(), width, height, format)
    }
}

fn encode_with_config(view: ImageView<'_>, config: &WebPConfig) -> Result<Vec<u8>, OxiimgError> {
    let (packed, layout): (Cow<'_, [u8]>, PixelLayout) = match view.format() {
        PixelFormat::Rgb8 => (view.to_packed_bytes(), PixelLayout::Rgb),
        PixelFormat::Rgba8 => (view.to_packed_bytes(), PixelLayout::Rgba),
        PixelFormat::Gray8 => (
            Cow::Owned(view.to_rgb8_buffer().into_bytes()),
            PixelLayout::Rgb,
        ),
    };
    let encoder = Encoder::new(&packed, layout, view.width(), view.height());
    let mem = encoder
        .encode_advanced(config)
        .map_err(|err| OxiimgError::Webp(format!("libwebp encode failed: {err:?}")))?;
    Ok(mem.to_vec())
}

/// Quantizes an image's luma to `2^bits` evenly spaced adaptive levels (`bits` in `1..=3`,
/// giving 2, 4, or 8 palette levels) anchored to the observed dark/light endpoints.
///
/// The resulting tightly packed [`PixelFormat::Rgb8`] buffer triggers `libwebp` VP8L
/// color-indexing and 1/2/4-bit pixel bundling when encoded losslessly.
///
/// # Errors
///
/// Returns [`OxiimgError::InvalidParameter`] if `bits` is outside `1..=3`.
pub fn quantize_luma_palette(view: ImageView<'_>, bits: u8) -> Result<PixelBuffer, OxiimgError> {
    if !(1..=3).contains(&bits) {
        return Err(OxiimgError::InvalidParameter {
            name: "palette_bits",
            detail: format!("{bits} must be within 1..=3"),
        });
    }

    let width = view.width();
    let height = view.height();
    check_image_limits(width, height)?;
    let pixel_count = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| OxiimgError::ResourceLimit("pixel count overflow".to_owned()))?;
    let rgb_len = pixel_count
        .checked_mul(3)
        .ok_or_else(|| OxiimgError::ResourceLimit("RGB buffer size overflow".to_owned()))?;
    let mut hist = [0u64; 256];
    let mut lumas = Vec::with_capacity(pixel_count);

    match view.format() {
        PixelFormat::Gray8 => {
            for y in 0..height {
                for &g in view.row(y) {
                    hist[usize::from(g)] += 1;
                    lumas.push(g);
                }
            }
        }
        PixelFormat::Rgb8 => {
            for y in 0..height {
                for px in view.row(y).as_chunks::<3>().0 {
                    let g = rgb_to_luma(px[0], px[1], px[2]);
                    hist[usize::from(g)] += 1;
                    lumas.push(g);
                }
            }
        }
        PixelFormat::Rgba8 => {
            for y in 0..height {
                for px in view.row(y).as_chunks::<4>().0 {
                    let g = rgb_to_luma(px[0], px[1], px[2]);
                    hist[usize::from(g)] += 1;
                    lumas.push(g);
                }
            }
        }
    }

    // Anchor endpoints to the 0.5% and 99.5% percentiles so off-white paper and dark ink retain
    // accurate luminance rather than snapping harshly to 0 and 255.
    let total = pixel_count as u64;
    let lo = percentile_luma(&hist, total / 200);
    let hi = percentile_luma(&hist, total.saturating_sub(total / 200).saturating_sub(1));

    let levels = 1usize << bits;
    let mut palette = [0u8; 8];
    if hi <= lo {
        for slot in palette.iter_mut().take(levels) {
            *slot = lo;
        }
    } else {
        let span = f64::from(hi - lo);
        let denom = (levels - 1) as f64;
        for (i, slot) in palette.iter_mut().take(levels).enumerate() {
            let v = f64::from(lo) + (span * (i as f64) / denom);
            *slot = v.round().clamp(0.0, 255.0) as u8;
        }
    }

    let mut lut = [0u8; 256];
    for (v, out) in lut.iter_mut().enumerate() {
        let v_u8 = v as u8;
        let mut best = palette[0];
        let mut best_dist = v_u8.abs_diff(best);
        for &candidate in palette.iter().take(levels).skip(1) {
            let dist = v_u8.abs_diff(candidate);
            if dist < best_dist {
                best_dist = dist;
                best = candidate;
            }
        }
        *out = best;
    }

    let mut rgb = Vec::with_capacity(rgb_len);
    for luma in lumas {
        let q = lut[usize::from(luma)];
        rgb.extend_from_slice(&[q, q, q]);
    }
    PixelBuffer::new(rgb, width, height, PixelFormat::Rgb8)
}

fn percentile_luma(hist: &[u64; 256], rank: u64) -> u8 {
    let mut acc = 0u64;
    for (idx, &count) in hist.iter().enumerate() {
        acc += count;
        if acc > rank {
            return idx as u8;
        }
    }
    255
}
