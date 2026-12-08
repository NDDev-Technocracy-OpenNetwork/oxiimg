use ssimulacra2::{ColorPrimaries, Rgb, TransferCharacteristic, compute_frame_ssimulacra2};

use crate::error::OxiimgError;
use crate::pixels::{ImageView, PixelFormat, check_image_limits};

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
}

/// Pure-Rust SSIMULACRA2 perceptual scorer backed by the `ssimulacra2` crate.
#[derive(Debug, Clone, Copy, Default)]
pub struct Ssimulacra2Scorer;

impl PerceptualScorer for Ssimulacra2Scorer {
    fn score(
        &self,
        reference: ImageView<'_>,
        distorted: ImageView<'_>,
    ) -> Result<f64, OxiimgError> {
        if reference.width() != distorted.width() || reference.height() != distorted.height() {
            return Err(OxiimgError::Metric(format!(
                "dimension mismatch: reference {}x{} vs distorted {}x{}",
                reference.width(),
                reference.height(),
                distorted.width(),
                distorted.height()
            )));
        }
        if reference.width() < 8 || reference.height() < 8 {
            return Err(OxiimgError::Metric(format!(
                "SSIMULACRA2 requires at least 8x8 pixels, got {}x{}",
                reference.width(),
                reference.height()
            )));
        }
        let ref_rgb = view_to_srgb_f32(reference)?;
        let dist_rgb = view_to_srgb_f32(distorted)?;
        compute_frame_ssimulacra2(ref_rgb, dist_rgb)
            .map_err(|err| OxiimgError::Metric(err.to_string()))
    }
}

/// Converts any supported [`ImageView`] to normalized sRGB `[f32; 3]` pixels for SSIMULACRA2.
///
/// Transparent RGBA pixels are deterministically alpha-composited over white (`1.0`) so both
/// RGB and alpha distortions are measured consistently.
fn view_to_srgb_f32(view: ImageView<'_>) -> Result<Rgb, OxiimgError> {
    const INV_255: f32 = 1.0 / 255.0;
    check_image_limits(view.width(), view.height())?;
    let width = view.width() as usize;
    let height = view.height() as usize;
    let pixel_count = width
        .checked_mul(height)
        .ok_or_else(|| OxiimgError::ResourceLimit("pixel count overflow".to_owned()))?;
    let mut data = Vec::with_capacity(pixel_count);

    match view.format() {
        PixelFormat::Gray8 => {
            for y in 0..view.height() {
                for &g in view.row(y) {
                    let v = f32::from(g) * INV_255;
                    data.push([v, v, v]);
                }
            }
        }
        PixelFormat::Rgb8 => {
            for y in 0..view.height() {
                for px in view.row(y).as_chunks::<3>().0 {
                    data.push([
                        f32::from(px[0]) * INV_255,
                        f32::from(px[1]) * INV_255,
                        f32::from(px[2]) * INV_255,
                    ]);
                }
            }
        }
        PixelFormat::Rgba8 => {
            for y in 0..view.height() {
                for px in view.row(y).as_chunks::<4>().0 {
                    let a = f32::from(px[3]) * INV_255;
                    let inv_a = 1.0 - a;
                    let r = (f32::from(px[0]) * INV_255) * a + inv_a;
                    let g = (f32::from(px[1]) * INV_255) * a + inv_a;
                    let b = (f32::from(px[2]) * INV_255) * a + inv_a;
                    data.push([r, g, b]);
                }
            }
        }
    }

    Rgb::new(
        data,
        width,
        height,
        TransferCharacteristic::SRGB,
        ColorPrimaries::BT709,
    )
    .map_err(|err| OxiimgError::Metric(err.to_string()))
}
