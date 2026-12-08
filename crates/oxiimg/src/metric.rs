use fast_ssim2::{PixelDescriptor, PixelSlice, Ssimulacra2Reference, compute_ssimulacra2};

use crate::error::OxiimgError;
use crate::pixels::{ImageView, PixelFormat, check_image_limits};

/// Precomputed reference state for repeated perceptual comparisons against one source image.
///
/// Implementations are `Send + Sync`, allowing one prepared reference to be shared across
/// concurrent encoding lanes such as [`crate::encode_dual`].
pub trait PreparedReference: Send + Sync {
    /// Scores `distorted` against the precomputed reference image.
    ///
    /// # Errors
    ///
    /// Returns [`OxiimgError::Metric`] if dimensions do not match, are smaller than `8x8`, or
    /// scoring fails, or [`OxiimgError::ResourceLimit`] if image dimensions exceed safety limits.
    fn score_distorted(&self, distorted: ImageView<'_>) -> Result<f64, OxiimgError>;
}

/// Trait abstracting perceptual image quality scoring.
///
/// Implementing this trait allows swapping the underlying SSIMULACRA2 backend without changing
/// the rate-control search or public optimization pipeline.
pub trait PerceptualScorer: Send + Sync {
    /// Computes the perceptual similarity score between `reference` and `distorted`.
    ///
    /// Higher scores indicate better fidelity (for SSIMULACRA2, `100.0` is lossless,
    /// `>= 80.0` is high visual quality, and `>= 90.0` is near-transparent).
    ///
    /// # Errors
    ///
    /// Returns [`OxiimgError::Metric`] if dimensions do not match or are smaller than `8x8`.
    fn score(&self, reference: ImageView<'_>, distorted: ImageView<'_>)
    -> Result<f64, OxiimgError>;

    /// Precomputes reference-side state for repeated comparisons against `reference`.
    ///
    /// Custom scorers inherit a zero-copy fallback that delegates each
    /// [`PreparedReference::score_distorted`] call to [`Self::score`].
    /// [`Ssimulacra2Scorer`] overrides this to precompute a reusable
    /// `fast_ssim2::Ssimulacra2Reference` once per image.
    ///
    /// # Errors
    ///
    /// Returns [`OxiimgError::Metric`] if `reference` is smaller than `8x8` or
    /// [`OxiimgError::ResourceLimit`] if dimensions exceed safety limits.
    fn prepare_reference<'a>(
        &'a self,
        reference: ImageView<'a>,
    ) -> Result<Box<dyn PreparedReference + 'a>, OxiimgError> {
        validate_min_dimensions(reference.width(), reference.height())?;
        Ok(Box::new(FallbackPreparedReference {
            scorer: self,
            reference,
        }))
    }
}

struct FallbackPreparedReference<'a, S: PerceptualScorer + ?Sized> {
    scorer: &'a S,
    reference: ImageView<'a>,
}

impl<S: PerceptualScorer + ?Sized> PreparedReference for FallbackPreparedReference<'_, S> {
    fn score_distorted(&self, distorted: ImageView<'_>) -> Result<f64, OxiimgError> {
        self.scorer.score(self.reference, distorted)
    }
}

/// Precomputed `fast-ssim2` reference pyramid for fast repeated SSIMULACRA2 comparisons.
///
/// Built once per source image via [`Ssimulacra2Scorer::prepare`] or
/// [`PerceptualScorer::prepare_reference`] and reused across every probe of a quality search.
#[derive(Debug, Clone)]
pub struct PreparedSsimulacra2Reference {
    inner: Ssimulacra2Reference,
    width: u32,
    height: u32,
}

impl PreparedSsimulacra2Reference {
    /// Returns the source image width in pixels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Returns the source image height in pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }
}

impl PreparedReference for PreparedSsimulacra2Reference {
    fn score_distorted(&self, distorted: ImageView<'_>) -> Result<f64, OxiimgError> {
        validate_pair_dimensions(
            self.width,
            self.height,
            distorted.width(),
            distorted.height(),
        )?;
        with_pixel_slice(distorted, |slice| {
            self.inner
                .compare(&slice)
                .map_err(|err| OxiimgError::Metric(err.to_string()))
        })
    }
}

/// Pure-Rust SIMD SSIMULACRA2 perceptual scorer backed by the `fast-ssim2` crate.
///
/// Accepts `Gray8` and `Rgb8` views zero-copy (preserving explicit row stride) and
/// deterministically composites straight-alpha `Rgba8` over opaque white (`255`) so RGB and
/// alpha distortions are scored consistently against a white canvas.
#[derive(Debug, Clone, Copy, Default)]
pub struct Ssimulacra2Scorer;

impl Ssimulacra2Scorer {
    /// Precomputes the SSIMULACRA2 reference pyramid once for repeated comparisons.
    ///
    /// # Errors
    ///
    /// Returns [`OxiimgError::Metric`] if `reference` is smaller than `8x8` or
    /// [`OxiimgError::ResourceLimit`] if dimensions exceed safety limits.
    pub fn prepare(reference: ImageView<'_>) -> Result<PreparedSsimulacra2Reference, OxiimgError> {
        validate_min_dimensions(reference.width(), reference.height())?;
        let inner = with_pixel_slice(reference, |slice| {
            Ssimulacra2Reference::new(&slice).map_err(|err| OxiimgError::Metric(err.to_string()))
        })?;
        Ok(PreparedSsimulacra2Reference {
            inner,
            width: reference.width(),
            height: reference.height(),
        })
    }
}

impl PerceptualScorer for Ssimulacra2Scorer {
    fn score(
        &self,
        reference: ImageView<'_>,
        distorted: ImageView<'_>,
    ) -> Result<f64, OxiimgError> {
        validate_pair_dimensions(
            reference.width(),
            reference.height(),
            distorted.width(),
            distorted.height(),
        )?;
        with_pixel_slice(reference, |ref_slice| {
            with_pixel_slice(distorted, |dist_slice| {
                compute_ssimulacra2(&ref_slice, &dist_slice)
                    .map_err(|err| OxiimgError::Metric(err.to_string()))
            })
        })
    }

    fn prepare_reference<'a>(
        &'a self,
        reference: ImageView<'a>,
    ) -> Result<Box<dyn PreparedReference + 'a>, OxiimgError> {
        Ok(Box::new(Self::prepare(reference)?))
    }
}

fn validate_min_dimensions(width: u32, height: u32) -> Result<(), OxiimgError> {
    check_image_limits(width, height)?;
    if width < 8 || height < 8 {
        return Err(OxiimgError::Metric(format!(
            "SSIMULACRA2 requires at least 8x8 pixels, got {width}x{height}"
        )));
    }
    Ok(())
}

fn validate_pair_dimensions(
    ref_width: u32,
    ref_height: u32,
    dist_width: u32,
    dist_height: u32,
) -> Result<(), OxiimgError> {
    if ref_width != dist_width || ref_height != dist_height {
        return Err(OxiimgError::Metric(format!(
            "dimension mismatch: reference {ref_width}x{ref_height} vs distorted {dist_width}x{dist_height}"
        )));
    }
    validate_min_dimensions(ref_width, ref_height)
}

fn required_strided_bytes(view: ImageView<'_>) -> Result<usize, OxiimgError> {
    let row_bytes = (view.width() as usize)
        .checked_mul(view.format().bytes_per_pixel())
        .ok_or_else(|| OxiimgError::ResourceLimit("row byte count overflow".to_owned()))?;
    if view.height() == 1 {
        return Ok(row_bytes);
    }
    view.stride()
        .checked_mul((view.height() as usize) - 1)
        .and_then(|leading| leading.checked_add(row_bytes))
        .ok_or_else(|| OxiimgError::ResourceLimit("strided byte count overflow".to_owned()))
}

fn with_pixel_slice<R>(
    view: ImageView<'_>,
    f: impl FnOnce(PixelSlice<'_>) -> Result<R, OxiimgError>,
) -> Result<R, OxiimgError> {
    check_image_limits(view.width(), view.height())?;
    match view.format() {
        PixelFormat::Gray8 => {
            let len = required_strided_bytes(view)?;
            let slice = PixelSlice::new(
                &view.bytes()[..len],
                view.width(),
                view.height(),
                view.stride(),
                PixelDescriptor::GRAY8_SRGB,
            )
            .map_err(|err| OxiimgError::Metric(err.to_string()))?;
            f(slice)
        }
        PixelFormat::Rgb8 => {
            if view.stride().is_multiple_of(3) {
                let len = required_strided_bytes(view)?;
                let slice = PixelSlice::new(
                    &view.bytes()[..len],
                    view.width(),
                    view.height(),
                    view.stride(),
                    PixelDescriptor::RGB8_SRGB,
                )
                .map_err(|err| OxiimgError::Metric(err.to_string()))?;
                f(slice)
            } else {
                // `zenpixels::PixelSlice` requires stride to be a multiple of `bytes_per_pixel`.
                // Pack rows only for callers supplying non-3-byte-aligned RGB8 row strides.
                let packed = view.to_packed_bytes();
                let stride = (view.width() as usize)
                    .checked_mul(3)
                    .ok_or_else(|| OxiimgError::ResourceLimit("row stride overflow".to_owned()))?;
                let slice = PixelSlice::new(
                    &packed,
                    view.width(),
                    view.height(),
                    stride,
                    PixelDescriptor::RGB8_SRGB,
                )
                .map_err(|err| OxiimgError::Metric(err.to_string()))?;
                f(slice)
            }
        }
        PixelFormat::Rgba8 => {
            let composited = composite_rgba8_over_white(view)?;
            let stride = (view.width() as usize)
                .checked_mul(3)
                .ok_or_else(|| OxiimgError::ResourceLimit("row stride overflow".to_owned()))?;
            let slice = PixelSlice::new(
                &composited,
                view.width(),
                view.height(),
                stride,
                PixelDescriptor::RGB8_SRGB,
            )
            .map_err(|err| OxiimgError::Metric(err.to_string()))?;
            f(slice)
        }
    }
}

/// Deterministically composites straight-alpha RGBA8 pixels over opaque white (`255`) into
/// tightly packed sRGB `Rgb8` bytes so both RGB and alpha distortions are measured consistently.
fn composite_rgba8_over_white(view: ImageView<'_>) -> Result<Vec<u8>, OxiimgError> {
    let width = view.width() as usize;
    let height = view.height() as usize;
    let rgb_len = width
        .checked_mul(height)
        .and_then(|px| px.checked_mul(3))
        .ok_or_else(|| OxiimgError::ResourceLimit("pixel count overflow".to_owned()))?;
    let mut out = Vec::with_capacity(rgb_len);

    for y in 0..view.height() {
        for px in view.row(y).as_chunks::<4>().0 {
            let a = u16::from(px[3]);
            if a == 255 {
                out.extend_from_slice(&[px[0], px[1], px[2]]);
            } else if a == 0 {
                out.extend_from_slice(&[255, 255, 255]);
            } else {
                let white_term = 255u16 * (255u16 - a);
                let r = ((u16::from(px[0]) * a + white_term + 127) / 255) as u8;
                let g = ((u16::from(px[1]) * a + white_term + 127) / 255) as u8;
                let b = ((u16::from(px[2]) * a + white_term + 127) / 255) as u8;
                out.extend_from_slice(&[r, g, b]);
            }
        }
    }

    Ok(out)
}
