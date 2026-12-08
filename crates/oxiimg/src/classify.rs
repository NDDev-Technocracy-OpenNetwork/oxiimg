use serde::{Deserialize, Serialize};

use crate::pixels::{ImageView, PixelFormat, rgb_to_luma};

/// Maximum per-channel RGB difference still treated as neutral grayscale (absorbs minor scan tint).
const GRAYSCALE_CHROMA_TOLERANCE: u8 = 4;

/// Upper bound of dark-ink pixels considered near-black.
const NEAR_BLACK_MAX: u8 = 40;

/// Lower bound of paper/background pixels considered near-white.
const NEAR_WHITE_MIN: u8 = 215;

/// Minimum fraction of near-black/near-white pixels required for [`ContentClass::NearBilevel`].
const NEAR_BILEVEL_RATIO_THRESHOLD: f64 = 0.90;

/// High-level image content class used for adaptive format and codec selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentClass {
    /// Scanned text, monochrome documents, diagrams, or line art dominated by dark/light pixels.
    NearBilevel,
    /// Continuous-tone grayscale photography or shaded monochrome graphics.
    Grayscale,
    /// Full-color imagery or illustrations.
    Color,
}

/// Pixel-level content statistics produced by [`classify_image`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ContentStats {
    /// Selected content class.
    pub class: ContentClass,
    /// True when all pixels have neutral or near-neutral chroma.
    pub is_grayscale: bool,
    /// True when any pixel has alpha `< 255`.
    pub has_alpha: bool,
    /// Fraction of pixels (`0.0..=1.0`) whose luma lies in the near-black or near-white bands.
    pub near_bw_ratio: f64,
    /// Number of distinct 8-bit luma values observed (`1..=256`).
    pub unique_luma_levels: u16,
}

/// Classifies an [`ImageView`] into [`ContentClass::NearBilevel`], [`ContentClass::Grayscale`],
/// or [`ContentClass::Color`] in a single allocation-free pass.
#[must_use]
pub fn classify_image(view: ImageView<'_>) -> ContentStats {
    let mut is_grayscale = true;
    let mut has_alpha = false;
    let mut near_bw_count: u64 = 0;
    let mut seen_luma = [false; 256];
    let total_pixels = u64::from(view.width()) * u64::from(view.height());

    match view.format() {
        PixelFormat::Gray8 => {
            for y in 0..view.height() {
                for &luma in view.row(y) {
                    seen_luma[usize::from(luma)] = true;
                    if luma <= NEAR_BLACK_MAX || luma >= NEAR_WHITE_MIN {
                        near_bw_count += 1;
                    }
                }
            }
        }
        PixelFormat::Rgb8 => {
            for y in 0..view.height() {
                for px in view.row(y).as_chunks::<3>().0 {
                    let (r, g, b) = (px[0], px[1], px[2]);
                    if is_grayscale && !is_neutral_rgb(r, g, b) {
                        is_grayscale = false;
                    }
                    let luma = rgb_to_luma(r, g, b);
                    seen_luma[usize::from(luma)] = true;
                    if luma <= NEAR_BLACK_MAX || luma >= NEAR_WHITE_MIN {
                        near_bw_count += 1;
                    }
                }
            }
        }
        PixelFormat::Rgba8 => {
            for y in 0..view.height() {
                for px in view.row(y).as_chunks::<4>().0 {
                    let (r, g, b, a) = (px[0], px[1], px[2], px[3]);
                    if a < 255 {
                        has_alpha = true;
                    }
                    if is_grayscale && a > 0 && !is_neutral_rgb(r, g, b) {
                        is_grayscale = false;
                    }
                    let luma = rgb_to_luma(r, g, b);
                    seen_luma[usize::from(luma)] = true;
                    if luma <= NEAR_BLACK_MAX || luma >= NEAR_WHITE_MIN {
                        near_bw_count += 1;
                    }
                }
            }
        }
    }

    let near_bw_ratio = if total_pixels == 0 {
        0.0
    } else {
        (near_bw_count as f64) / (total_pixels as f64)
    };
    let unique_luma_levels = u16::try_from(seen_luma.iter().filter(|&&v| v).count()).unwrap_or(256);

    let class = if !is_grayscale {
        ContentClass::Color
    } else if !has_alpha && near_bw_ratio >= NEAR_BILEVEL_RATIO_THRESHOLD {
        ContentClass::NearBilevel
    } else {
        ContentClass::Grayscale
    };

    ContentStats {
        class,
        is_grayscale,
        has_alpha,
        near_bw_ratio,
        unique_luma_levels,
    }
}

#[inline]
const fn is_neutral_rgb(r: u8, g: u8, b: u8) -> bool {
    r.abs_diff(g) <= GRAYSCALE_CHROMA_TOLERANCE
        && g.abs_diff(b) <= GRAYSCALE_CHROMA_TOLERANCE
        && r.abs_diff(b) <= GRAYSCALE_CHROMA_TOLERANCE
}
