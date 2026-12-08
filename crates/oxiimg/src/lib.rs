//! Perceptual AVIF and WebP optimizer for images and PDF pages, built by [NDDev](https://nddev.ai).
//!
//! `oxiimg` combines:
//! - Automatic content classification (`NearBilevel`, `Grayscale`, `Color`).
//! - Adaptive `1/2/3-bit` palette lossless WebP (`VP8L`) for monochrome scans and line art, paired
//!   with `2x2` tiled AVIF (`libaom` `tune=iq`) for continuous-tone grayscale and color imagery.
//! - Bounded interpolated SSIMULACRA2 perceptual rate-control search.
//! - Zero-copy borrowed pixel views (`ImageView`, `Rgb8View`, `Rgba8View`, `Gray8View`) and
//!   concurrent dual-format AVIF + WebP encoding from one lossless buffer.
//! - Pure-safe WebP `RIFF`/`VP8X` metadata muxing (`ICCP`, `EXIF`, `XMP `).
//! - Optional pure-Rust PDF page rendering and optimization (`pdf` Cargo feature, powered by `hayro`).
//!
//! All code in `oxiimg` forbids `unsafe` (`#![forbid(unsafe_code)]`); native AVIF FFI is isolated
//! inside `oxiimg-avif-ffi`.

#![forbid(unsafe_code)]

pub mod classify;
pub mod codecs;
pub mod error;
pub mod metric;
#[cfg(feature = "pdf")]
pub mod pdf;
pub mod pipeline;
pub mod pixels;
pub mod search;

pub use crate::classify::{ContentClass, ContentStats, classify_image};
pub use crate::codecs::{
    AvifBackend, AvifCodec, AvifParams, WebpBackend, WebpCodec, WebpLosslessParams,
    WebpLossyParams, WebpMetadata, decode_image, decode_to_rgb8, decode_to_rgba8,
    extract_webp_metadata, inspect_webp_canvas, mux_webp_metadata, quantize_luma_palette,
};
pub use crate::error::OxiimgError;
pub use crate::metric::{
    PerceptualScorer, PreparedReference, PreparedSsimulacra2Reference, Ssimulacra2Scorer,
};
#[cfg(feature = "pdf")]
pub use crate::pdf::{PdfPageResult, PdfRenderOptions, optimize_pdf, render_pdf_page};
pub use crate::pipeline::{
    DualEncodeOptions, DualEncodeResult, EncodeMode, MetadataPolicy, OptimizeOptions,
    OptimizeResult, OutputFormat, PreviewOptions, PreviewResult, SpeedPreset, encode_dual,
    generate_preview, optimize_bytes, optimize_pixels, optimize_pixels_with_backends,
};
pub use crate::pixels::{
    Gray8View, ImageView, MAX_IMAGE_DIMENSION, MAX_IMAGE_PIXELS, PixelBuffer, PixelFormat,
    Rgb8View, Rgba8View,
};
pub use crate::search::{
    ProbeOutcome, SearchConfig, SearchResult, initial_quality_guess, search_quality,
};
pub use oxiimg_avif_ffi::{AvifTune, BitDepth, Cicp, ColorRange, ImageMetadata, YuvFormat};
